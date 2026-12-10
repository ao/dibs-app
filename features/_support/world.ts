/**
 * The per-scenario world: the page, the wire recorder, and the three readers
 * that keep a step honest about the source it cites.
 *
 * Determinism (`40-validation/strategy.md` §7.1) comes from three properties
 * here, and only the first is the obvious one:
 *
 *   1. **One page per scenario.** `__resetMock()` exists
 *      (`src/ipc/mock.ts:152`) but it is a module export, not a global —
 *      `rg -n 'window\.__|globalThis\.__' src/` → no matches — so the honest
 *      reset is a fresh document, which re-imports the module and therefore
 *      restores fixture-fresh clips, settings and an empty call log for free.
 *      It also clears React state and every pending timer, which is the
 *      cross-talk the comment at `src/ipc/mock.ts:167-169` warns about.
 *   2. **A fixed clock.** A clipboard row's timestamp is *relative*:
 *      `formatRelative` returns `3m ago` / `2h ago` / `2d ago` for anything
 *      under seven days and an absolute `Sep 14` beyond it
 *      (`src/surfaces/clipboard/format.ts:147-150`). The fixtures are generated
 *      at a fixed `NOW = 2026-09-14T12:00:00Z`
 *      (`scripts/generate-fixtures.mjs:28`), so with the real clock every row
 *      rendered `Nd ago` — and a different string each day — for the first week
 *      after generation. Any baseline taken in that week rots silently. This
 *      harness therefore pins the page's clock, and `captures.ts` asserts the
 *      gap is wide enough that no row can render a relative time.
 *   3. **A quiet wire, never a sleep.** See `settle()`.
 */
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { expect, type Locator, type Page, type TestInfo } from '@playwright/test';

// `import.meta.dirname`, not `__dirname`: package.json declares "type": "module", so
// Playwright loads these files as ES modules and `__dirname` is not defined in one.
export const REPO_ROOT = path.resolve(import.meta.dirname, '..', '..');

/**
 * The instant the page believes it is.
 *
 * Thirty days after the fixture clock, so every fixture row is past
 * `format.ts:149`'s seven-day boundary and renders an absolute date. The value
 * is arbitrary beyond that one requirement, which `captures.ts` asserts rather
 * than trusts.
 */
export const HARNESS_CLOCK = '2026-10-14T12:00:00.000Z';

/** `scripts/generate-fixtures.mjs:28`, re-read from source by `fixtureClock()`. */
export const FIXTURE_CLOCK_SOURCE = 'scripts/generate-fixtures.mjs';

/**
 * How long the wire must stay quiet before a fetch counts as settled.
 *
 * Not a debounce and not a substitute for one: the debounce is 60 ms
 * (`src/surfaces/clipboard/useClips.ts:62`) and this is the window *after* the
 * last recorded call in which no further call appears. A step that slept 60 ms
 * instead would be asserting on whatever the timer happened to have done —
 * which is exactly how one test in this repo came to assert the opposite of the
 * shipped design while passing (strategy.md §7.4).
 */
const QUIET_MS = 120;

/**
 * How long after the last keystroke into a field the quiet window may *start*.
 *
 * The quiet window alone has a hole, and macOS CI found it (DIBS-M42 #3, 1 run in ~3): it
 * counts calls already made, so if the 60 ms debounce timer has not fired yet when the window
 * opens — a loaded runner delays timers — the window sees no calls, reports "settled", and the
 * next step's keys land before the fetch. The answer then arrives, resets the selection to the
 * top, and the scenario reads the wrong row. Starting the window four debounces after the last
 * input gives the timer that long to fire; once it has, its call is what the window watches.
 */
const AFTER_INPUT_DEBOUNCES = 4;

/** Emitted after a settled fetch before a capture — strategy.md §7.12. */
export const CAPTURE_SETTLE_MS = 150;

export interface MockCall {
  readonly cmd: string;
  readonly args: Record<string, unknown>;
}

export class World {
  /** Calls before this index are invisible to the wire steps — see `watermark()`. */
  private mark = 0;

  /** The row, option or button a `that …` step refers back to. */
  last: Locator | null = null;

  /** Observations accumulated by the mode-cycling steps of `[DIBS-066 #5]`. */
  readonly observations: { modeInLabel: string; modeOnWire: unknown }[] = [];

  /** Characters typed, so `no character was typed …` can be more than a promise. */
  typed = 0;

  /** The field's value and the keystroke count at the first `I type …` step. */
  typedSnapshot: { value: string; typed: number } | null = null;

  constructor(
    readonly page: Page,
    readonly testInfo: TestInfo,
  ) {}

  // ── the page ────────────────────────────────────────────────────────────

  /** The URL the app's own `import('./mock')` fetched. See `bridge()`. */
  private mockUrl: string | null = null;

  async open(query: string): Promise<void> {
    // Watched from this side of the wire rather than from inside the page, and
    // that is not a preference. `page.clock.setFixedTime` replaces the page's
    // `performance` object, and the replacement answers
    // `getEntriesByType('resource')` with an empty array — measured: a page with
    // the clock installed reports 0 resource entries while the network log shows
    // the module being fetched. Reading the URL off the request means the bridge
    // and the fixed clock can both exist.
    this.page.on('request', (request) => {
      if (this.mockUrl === null && /\/src\/ipc\/mock\.ts(\?|$)/.test(request.url())) {
        this.mockUrl = request.url();
      }
    });
    // `setFixedTime` fixes `Date.now()` and leaves timers running, which is the
    // combination this suite needs: the 60 ms debounce must still fire.
    await this.page.clock.setFixedTime(new Date(HARNESS_CLOCK));
    // When a field last took input, for `settle()`. `performance.now()`, which the fixed clock
    // leaves alone, and the capture phase, so no handler in the app can hide the event.
    await this.page.addInitScript(() => {
      document.addEventListener(
        'input',
        () => {
          (window as unknown as { __tier1LastInput: number }).__tier1LastInput = performance.now();
        },
        true,
      );
    });
    await this.page.goto(`/${query}`, { waitUntil: 'load' });
  }

  /**
   * The app's own mock module, reached without changing it.
   *
   * `mockCalls`, `__resetMock` and `__setAccessibilityGranted` are module
   * exports and nothing publishes them on `window`, so the draft feature file
   * tagged every wire scenario `@pending-harness` and asked for a ring buffer
   * to be added to `src/ipc/mock.ts`. That change is unnecessary: in dev Vite
   * serves each module at a URL, ES module identity is that URL, and
   * `performance.getEntriesByType('resource')` reports the exact URL — query
   * string and all — that the app's own `import()` used
   * (`src/ipc/client.ts:32`). Importing that URL returns *the same module
   * instance*, so `mockCalls()` here is the recorder the app is writing to.
   *
   * Importing the bare path instead would return a **second** instance whenever
   * Vite has appended an HMR `?t=` stamp, and a second instance records
   * nothing — a recorder that answers "no calls" to every question. Hence the
   * identity assertion below: the app makes ten calls before the first paint,
   * so an empty log means we are holding the wrong copy. §7.14 is satisfied
   * because the bridge asked for nothing in `src/ipc/mock.ts`: the mock has
   * since grown a notes fixture and `__seedNotes` (`:561`), and that change is
   * declared in `40-validation/fixture-contract.md` §6.1-6.6, which is the
   * route §7.14 names — not a mock extended to make a scenario pass.
   */
  async bridge(): Promise<void> {
    if (this.bridged) return;
    // Polled, because `src/ipc/client.ts:32` imports the mock **lazily** — the
    // module appears only once the first command is invoked, which is after the
    // load event. Reaching for it too early reported "the app has not loaded
    // src/ipc/mock.ts", which reads like a broken bridge and was a race.
    await expect
      .poll(async () => (await this.mockState()).url !== null, {
        message: 'the app never imported src/ipc/mock.ts — is this dev:web rather than Tauri?',
        timeout: 30_000,
      })
      .toBe(true);
    const state = await this.mockState();
    expect(state.exports, 'src/ipc/mock.ts no longer exports mockCalls').toContain('mockCalls');
    await expect
      .poll(async () => (await this.mockState()).calls, {
        message:
          `the recorder reached through ${state.url} stayed empty, so it is a second instance of the ` +
          'module rather than the one the app is using (features/_support/world.ts, bridge())',
        timeout: 10_000,
      })
      .toBeGreaterThan(0);
    this.bridged = true;
  }

  private bridged = false;

  private async mockState(): Promise<{ url: string | null; calls: number; exports: string[] }> {
    if (this.mockUrl === null) return { url: null, calls: 0, exports: [] };
    return this.page.evaluate(async (url) => {
      const w = window as unknown as { __tier1Mock?: Record<string, unknown> };
      if (w.__tier1Mock === undefined) {
        w.__tier1Mock = (await import(/* @vite-ignore */ url)) as Record<string, unknown>;
      }
      const mod = w.__tier1Mock as { mockCalls: () => readonly unknown[] };
      return { url, calls: mod.mockCalls().length, exports: Object.keys(w.__tier1Mock) };
    }, this.mockUrl);
  }

  async calls(cmd?: string): Promise<MockCall[]> {
    await this.bridge();
    const all = await this.page.evaluate((name) => {
      const mod = (window as unknown as { __tier1Mock: { mockCalls: (c?: string) => readonly MockCall[] } })
        .__tier1Mock;
      return mod.mockCalls(name) as unknown as MockCall[];
    }, cmd);
    return all;
  }

  /**
   * "The recorded IPC calls have been cleared."
   *
   * Implemented as a watermark rather than as a call to `__resetMock()`, and the
   * difference matters: `__resetMock` also restores clips, settings, notes and
   * the latch table (`src/ipc/mock.ts:152-174`), which the React tree above it
   * would not know about — the panel would go on rendering state the backend no
   * longer has. A watermark makes the assertion "no call *after this point*
   * carries …", which is what every scenario using the step actually means.
   */
  async watermark(): Promise<void> {
    this.mark = (await this.calls()).length;
  }

  async callsSinceMark(cmd?: string): Promise<MockCall[]> {
    const all = await this.calls();
    return all.slice(this.mark).filter((call) => cmd === undefined || call.cmd === cmd);
  }

  /**
   * Wait until the wire has been quiet for `QUIET_MS`.
   *
   * strategy.md §7.4: the step definition for "N ms of debounce has elapsed and
   * the fetch has settled" must wait for a quiet wire, not sleep. Quiet is
   * measured on the recorder, which records *before* the mock's 8 ms delay
   * (`src/ipc/mock.ts:1418-1420`), so a call that has been sent but not answered
   * still keeps the wire busy.
   */
  async settle(): Promise<void> {
    await this.bridge();
    // See `AFTER_INPUT_DEBOUNCES`: the window must not open before the debounce has had its
    // chance. The debounce is read from source, as every step that names one does; the notes
    // hook declares the same 60 ms separately, and the larger of the two is the one to wait out.
    const debounce = Math.max(
      World.sourceConstant('src/surfaces/clipboard/useClips.ts', 'DEBOUNCE_MS'),
      World.sourceConstant('src/surfaces/clipboard/useNotes.ts', 'DEBOUNCE_MS'),
    );
    const afterInput = AFTER_INPUT_DEBOUNCES * debounce;
    const sinceInput = await this.page.evaluate(() => {
      const last = (window as unknown as { __tier1LastInput?: number }).__tier1LastInput;
      return last === undefined ? Infinity : performance.now() - last;
    });
    if (sinceInput < afterInput) await this.page.waitForTimeout(afterInput - sinceInput);
    await expect
      .poll(
        async () => {
          const before = await this.page.evaluate(() =>
            (
              window as unknown as { __tier1Mock: { mockCalls: () => readonly unknown[] } }
            ).__tier1Mock.mockCalls().length,
          );
          await this.page.waitForTimeout(QUIET_MS);
          const after = await this.page.evaluate(() =>
            (
              window as unknown as { __tier1Mock: { mockCalls: () => readonly unknown[] } }
            ).__tier1Mock.mockCalls().length,
          );
          return before === after;
        },
        { message: 'the wire never went quiet', timeout: 10_000 },
      )
      .toBe(true);
  }

  // ── the readers ─────────────────────────────────────────────────────────

  /**
   * A setting's shipped default, read from the generated schema.
   *
   * `src/fixtures/settings-schema.json` is Rust's answer serialised
   * (`cargo test export_settings_schema_fixture`), and the mock derives every
   * default from it (`src/ipc/mock.ts:118-120`). So a `Given "<key>" is <value>`
   * step that reads this file is asserting against the same source of truth the
   * panel is using, and it fails when someone changes the default without
   * revisiting the scenarios that counted on it — which is what `AGENTS.md` §1.7
   * is about.
   */
  static schemaDefault(key: string): unknown {
    const file = path.join(REPO_ROOT, 'src/fixtures/settings-schema.json');
    const schema = JSON.parse(readFileSync(file, 'utf8')) as { key: string; default: unknown }[];
    const found = schema.find((entry) => entry.key === key);
    if (found === undefined) {
      throw new Error(`no setting "${key}" in src/fixtures/settings-schema.json (${schema.length} keys)`);
    }
    return found.default;
  }

  /** How many clips the fixture file holds, for the `serving the N clips` step. */
  static fixtureRows(relative: string): number {
    const rows = JSON.parse(readFileSync(path.join(REPO_ROOT, relative), 'utf8')) as unknown[];
    return rows.length;
  }

  /**
   * A numeric `const` read out of a source file.
   *
   * Used by the debounce step so that naming the number in the scenario is a
   * *check* rather than a comment: if `DEBOUNCE_MS` moves to 90, every scenario
   * that says 60 fails and says where the constant now lives. strategy.md §7.4
   * asks for the debounce to be named; naming it without checking it is how the
   * name goes stale.
   */
  static sourceConstant(relative: string, name: string): number {
    const text = readFileSync(path.join(REPO_ROOT, relative), 'utf8');
    const found = new RegExp(`const\\s+${name}\\s*=\\s*(\\d+)`).exec(text);
    if (found === null) throw new Error(`no const ${name} in ${relative}`);
    return Number(found[1]);
  }

  /** The fixture generator's frozen clock, for the capture-clock assertion. */
  static fixtureClock(): number {
    const text = readFileSync(path.join(REPO_ROOT, FIXTURE_CLOCK_SOURCE), 'utf8');
    // `const NOW = Date.parse('2026-09-14T12:00:00Z')` — the one clock in that
    // file, and the reason every timestamp in clips.json is reproducible.
    const found = /NOW\s*=\s*(?:Date\.parse\(|new Date\()?\s*['"]([0-9T:.+\-Z]+)['"]/.exec(text);
    if (found === null) throw new Error(`no NOW = "<iso>" in ${FIXTURE_CLOCK_SOURCE}`);
    return Date.parse(found[1]!);
  }

  // ── small page helpers shared by several steps ──────────────────────────

  listbox(label: string): Locator {
    return this.page.locator(`[role="listbox"][aria-label="${label}"]`);
  }

  options(label: string): Locator {
    return this.listbox(label).locator('[role="option"]');
  }

  field(label: string): Locator {
    return this.page.locator(`input[aria-label="${label}"]`);
  }

  buttonStarting(prefix: string): Locator {
    return this.page.locator(`button[aria-label^="${prefix}"]`);
  }
}
