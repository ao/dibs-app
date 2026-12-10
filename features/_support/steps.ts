/**
 * The step vocabulary. It is finite, it is shared, and adding to it is a harness
 * change — `40-validation/strategy.md` §7.13. A feature file that invents a
 * phrasing does not run: `runner.ts` fails the file at collection time with the
 * line number, rather than printing a snippet and passing, which is Cucumber's
 * default and the reason this runner is not Cucumber.
 *
 * Three rules from `40-validation/proof/clipboard-search.feature:45-54` are
 * enforced here rather than left to the author, because all three describe tests
 * that *passed while asserting the wrong thing*:
 *
 *   1. A row is named by a string unique to it (§7.5). The steps that read a row
 *      take a substring; there is deliberately no step that asserts on a class
 *      name, a height or `dir="auto"`, because those are true of every row and
 *      two tests in this repo held while the row under test was the wrong one.
 *   2. A step that reads the wire waits for a quiet wire and *names* the
 *      debounce — and `60 ms of debounce has elapsed` re-reads `DEBOUNCE_MS`
 *      from `src/surfaces/clipboard/useClips.ts` and fails if the number in the
 *      scenario is no longer the number in the source (§7.4).
 *   3. Where a constant would be unfalsifiable, assert a relationship (§7.6) —
 *      which is why the mode-cycling steps compare the wire against the chip's
 *      own label instead of against the string "fuzzy".
 */
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { expect, type CDPSession, type ElementHandle, type Locator } from '@playwright/test';
import { takeCapture } from './captures';
import type { CaptureDecl, Step } from './gherkin';
import { REPO_ROOT, World } from './world';

export interface StepContext {
  readonly world: World;
  readonly captures: ReadonlyMap<string, CaptureDecl>;
  readonly domain: string;
}

type Handler = (ctx: StepContext, ...args: string[]) => Promise<void>;

/**
 * A handler that also reads the step's `|` table.
 *
 * Added because `the dev:web harness is serving these note fixtures` carries the four
 * declared rows *as a table* and the runner was dropping it — `runStep` passed only
 * the captured `{string}`s, so the table read as documentation and nothing checked it
 * against `src/fixtures/notes.json`. A Background that lists four rows and asserts
 * none of them is exactly the "looks covered" failure `40-validation/strategy.md`
 * §7.5 is about.
 */
type TableHandler = (
  ctx: StepContext,
  table: readonly (readonly string[])[],
  ...args: string[]
) => Promise<void>;

interface Definition {
  readonly source: string;
  readonly pattern: RegExp;
  readonly run: Handler | TableHandler | null;
  /** Non-null when the phrasing is known and deliberately not implemented. */
  readonly blocked: string | null;
  /** True when `run` is a `TableHandler` and takes the step's table first. */
  readonly wantsTable: boolean;
}

const definitions: Definition[] = [];

function compile(source: string): RegExp {
  const body = source
    .replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
    .replace(/\\\{int\\\}/g, '(\\d+)')
    .replace(/\\\{string\\\}/g, '"([^"]*)"')
    .replace(/\\\{rest\\\}/g, '(.+)')
    .replace(/\\\{s\\\}/g, 's?');
  return new RegExp(`^${body}$`);
}

function step(source: string, run: Handler): void {
  definitions.push({ source, pattern: compile(source), run, blocked: null, wantsTable: false });
}

/** A step whose `|` table is an argument. See `TableHandler`. */
function tableStep(source: string, run: TableHandler): void {
  definitions.push({ source, pattern: compile(source), run, blocked: null, wantsTable: true });
}

/**
 * A phrasing this harness knows and cannot run yet, with the declaration that
 * would unblock it. A scenario containing one must carry a `@pending-*` tag;
 * `runner.ts` refuses the file otherwise, so a blocked step can never be
 * mistaken for a passing one.
 */
function blocked(source: string, reason: string): void {
  definitions.push({ source, pattern: compile(source), run: null, blocked: reason, wantsTable: false });
}

export function findStep(text: string): { definition: Definition; args: string[] } | null {
  for (const definition of definitions) {
    const found = definition.pattern.exec(text);
    if (found !== null) return { definition, args: found.slice(1) };
  }
  return null;
}

export async function runStep(ctx: StepContext, step: Step): Promise<void> {
  const found = findStep(step.text);
  if (found === null) throw new Error(`undefined step: ${step.keyword} ${step.text}`);
  if (found.definition.run === null) throw new Error(`blocked step: ${found.definition.blocked}`);
  if (found.definition.wantsTable) {
    // The one cast in this file: `wantsTable` is what distinguishes the two handler
    // shapes and TypeScript cannot narrow a function union on a sibling boolean.
    // `tableStep` is the only writer of the flag, so the two always agree.
    const run = found.definition.run as TableHandler;
    if (step.table === undefined) {
      throw new Error(`"${found.definition.source}" takes a | table and this step has none`);
    }
    await run(ctx, step.table, ...found.args);
    return;
  }
  await (found.definition.run as Handler)(ctx, ...found.args);
}

// ─────────────────────────────────────────────────────────────────────────────
// Given — the fixture set, the settings, the window, the mode
// ─────────────────────────────────────────────────────────────────────────────

step('the dev:web harness is serving the {int} clips from {string}', async (_ctx, count, file) => {
  // Reads the file rather than trusting the number. Every count in these
  // scenarios is coupled to the generator's seed, its hostile list and its
  // position arithmetic (`40-validation/fixture-contract.md` §5.4), so a
  // regenerated fixture set with a different length has to fail here — at the
  // Background, naming the file — and not eight assertions later as "20 items"
  // versus "21 items".
  expect(World.fixtureRows(file!), `${file} no longer holds ${count} rows`).toBe(Number(count));
});

step('{string} is {int}', async (_ctx, key, value) => {
  expect(World.schemaDefault(key!), `${key}'s default in src/fixtures/settings-schema.json`).toBe(Number(value));
});

step('{string} is true', async (_ctx, key) => {
  expect(World.schemaDefault(key!), `${key}'s default in src/fixtures/settings-schema.json`).toBe(true);
});

step('{string} is false', async (_ctx, key) => {
  expect(World.schemaDefault(key!), `${key}'s default in src/fixtures/settings-schema.json`).toBe(false);
});

step('the window is {int} by {int} pixels in the {rest} theme', async (ctx, width, height, theme) => {
  // screenshot-policy §3.2: 450 × 800 is the list column, not the panel, and it
  // sits below the 760px breakpoint at `clipboard.css:648`. The refusal is here
  // rather than in the capture code so that a scenario asserting a *count* at a
  // width the app cannot reach also fails.
  const shipped = 420; // `src-tauri/tauri.conf.json` minWidth
  expect(
    Number(width),
    `${width}px is below the shipped window's minWidth ${shipped} (src-tauri/tauri.conf.json), so the ` +
      'app cannot render this layout. screenshot-policy.md §3.2',
  ).toBeGreaterThanOrEqual(shipped);
  await ctx.world.page.setViewportSize({ width: Number(width), height: Number(height) });
  await ctx.world.page.emulateMedia({ colorScheme: theme === 'dark' ? 'dark' : 'light', reducedMotion: 'reduce' });
});

step('the panel is in {string} mode', async (ctx, mode) => {
  // `?mode=` is the only route dev:web has, and it is validated by the hub
  // rather than by `main.tsx` (`src/main.tsx:65`), so an unknown value falls
  // back exactly as an unknown value from Rust does — which is why the step
  // asserts the mode it asked for actually took.
  await ctx.world.open(`?surface=clipboard&mode=${mode}`);
  await ctx.world.bridge();
  await expect(ctx.world.page.locator('.dibs-root')).toBeVisible();
});

step('{string} is {int} so {string} is {string}', async (ctx, key, value, property, expected) => {
  expect(World.schemaDefault(key!), `${key}'s default`).toBe(Number(value));
  const resolved = await ctx.world.page.evaluate(
    (name) => getComputedStyle(document.querySelector('.dibs-root')!).getPropertyValue(name).trim(),
    property!,
  );
  expect(resolved, `${property} at ${key} ${value}`).toBe(expected);
  // The derivation, not the value: `textMetrics.ts:69` is
  // `Math.max(36, Math.round(text * 2.4))` and `ClipboardSurface.tsx:2386` is the
  // only place it is applied. If that inline style goes away the property still
  // resolves — to the 44px token-file fallback (`src/ui/tokens.css:77`) — so the
  // assertion above alone would not notice. This one does.
  const inline = await ctx.world.page.evaluate(
    (name) => (document.querySelector('.dibs-root') as HTMLElement).style.getPropertyValue(name).trim(),
    property!,
  );
  expect(
    inline,
    `${property} is resolving from the token file rather than from the route's own textSizeStyle ` +
      '(ClipboardSurface.tsx:2386)',
  ).toBe(expected);
});

step('the first unfiltered page has settled', async (ctx) => {
  await ctx.world.settle();
  // Polled, as Playwright's own assertions wait: one count taken as `settle()` returned saw 0 rows
  // under the container release gate's load (DIBS-M42 #3, 2026-12-08), before the page had drawn.
  await expect.poll(() => ctx.world.options('Clipboard history').count(), { timeout: 10_000 }).toBeGreaterThan(0);
});

step('the search mode is {string}', async (ctx, mode) => {
  const chip = ctx.world.buttonStarting('Search mode: ');
  await expect(chip).toHaveCount(1);
  for (let attempt = 0; attempt < 5; attempt += 1) {
    if ((await chip.getAttribute('aria-label')) === `Search mode: ${mode}`) break;
    await chip.click();
    await ctx.world.settle();
  }
  await expect(chip, `the chip never reached "${mode}" in four clicks`).toHaveAttribute(
    'aria-label',
    `Search mode: ${mode}`,
  );
});

step('the recorded IPC calls have been cleared', async (ctx) => {
  await ctx.world.watermark();
});

// ─────────────────────────────────────────────────────────────────────────────
// When
// ─────────────────────────────────────────────────────────────────────────────

step('I type {string} into the field labelled {string}', async (ctx, text, label) => {
  const field = ctx.world.field(label!);
  await expect(field, `no input labelled "${label}"`).toHaveCount(1);
  await field.fill(text!);
  ctx.world.typed += text!.length;
  ctx.world.typedSnapshot = { value: text!, typed: ctx.world.typed };
});

/**
 * The burst step, and why it is `blocked` rather than implemented.
 *
 * Three measurements, all taken on this machine against `dev:web` at 999 clips,
 * and the third is the one that settles it:
 *
 *   1. `pressSequentially(delay: 5)` — real key events over CDP — produced
 *      inter-keystroke gaps of **15, 16, 12, 50, 49, 68, 44, 31 ms** unloaded.
 *      At `workers: 2` a gap exceeded 60 ms and the panel correctly sent the
 *      prefix `"e30"`, so the scenario failed while the app was right.
 *   2. `keyboard.insertText` per character is no better: **15–88 ms**.
 *   3. Driving the burst from *inside* the page removes CDP latency entirely and
 *      still cannot hold 20 ms: dispatching the eight value changes one task
 *      apart measured **47, 51, 31, 22, 17, 16, 19 ms**, because what fills the
 *      gap is the panel's own re-render of a 999-row list, not the transport.
 *
 * So no input driver available here can put two consecutive value changes 20 ms
 * apart, and a scenario whose premise is that gap is asserting the harness's
 * render cost rather than the app's debounce. Loosening the premise to ~55 ms
 * would make the assertion and the thing asserted the same number.
 *
 * The control experiment is the reason this is a harness limit and not a claim
 * that the app has no debounce: at 100 ms gaps the same in-page driver produced
 * **all eight** prefixes — `"e", "e3", "e30", "e308", "e3085", "e3085f",
 * "e3085f6", "e3085f63"` — so every intermediate value does reach the hook and
 * React is not batching them away. The debounce is there; Tier 1 cannot time it.
 *
 * What unblocks it: `page.clock.install()` rather than `setFixedTime`, so the
 * 60 ms timer is *driven* — dispatch a character, `clock.runFor(5)`, repeat,
 * then `clock.runFor(60)` once at the end. That is hermetic and wall-clock
 * independent, which is what strategy.md §7.1 asks for in the first place. It
 * needs a Given that installs the clock before navigation and a `settle()` that
 * advances it, and it needs checking against React 19's scheduler and the
 * virtual list, both of which use rAF that `install()` also fakes.
 */
blocked(
  'I type the {int} characters {string} with no pause longer than {int} ms between them',
  'needs page.clock.install() and a clock-driven settle() — measured: no input driver here can keep ' +
    'two value changes 20 ms apart (CDP keystrokes 15-88 ms; in-page dispatch 16-51 ms, filled by the ' +
    "panel's own 999-row re-render). Control at 100 ms gaps emits all eight prefixes, so the debounce " +
    'exists and Tier 1 cannot time it. See features/_support/steps.ts for the three measurements.',
);

step('{int} ms of debounce has elapsed and the fetch has settled', async (ctx, ms) => {
  // The hook the scenario's own domain debounces through, not always `useClips`.
  // `[DIBS-130 #1]` types into the notes field, so the 60 ms it names is `useNotes`'
  // constant; checking the clip hook's for it would satisfy §7.4 in the letter while
  // leaving the notes debounce unnamed by anything — and the two are separate
  // declarations that happen to agree today.
  const hook =
    ctx.domain === 'notes' ? 'src/surfaces/clipboard/useNotes.ts' : 'src/surfaces/clipboard/useClips.ts';
  const source = World.sourceConstant(hook, 'DEBOUNCE_MS');
  expect(Number(ms), `the scenario names a ${ms} ms debounce; ${hook} says ${source}`).toBe(source);
  await ctx.world.settle();
});

step('I read the footer with the search field empty', async (ctx) => {
  await expect(ctx.world.field('Search clipboard history')).toHaveValue('');
  await ctx.world.settle();
});

step('I click the button whose accessible name starts {string}', async (ctx, prefix) => {
  const button = ctx.world.buttonStarting(prefix!);
  await expect(button).toHaveCount(1);
  await button.click();
  ctx.world.last = button;
});

step(
  'I click the button whose accessible name starts {string} {int} times, waiting {int} ms of debounce and a settled fetch after each click',
  async (ctx, prefix, times, ms) => {
    const source = World.sourceConstant('src/surfaces/clipboard/useClips.ts', 'DEBOUNCE_MS');
    expect(Number(ms), 'the scenario names a debounce the source does not').toBe(source);
    const button = ctx.world.buttonStarting(prefix!);
    for (let i = 0; i < Number(times); i += 1) {
      await button.click();
      await ctx.world.settle();
      const label = await button.getAttribute('aria-label');
      const calls = await ctx.world.calls('list_clips');
      const latest = calls[calls.length - 1];
      expect(latest, 'no list_clips call was recorded after the click').toBeDefined();
      ctx.world.observations.push({
        modeInLabel: (label ?? '').replace('Search mode: ', ''),
        modeOnWire: latest!.args['mode'],
      });
    }
    ctx.world.last = button;
  },
);

// ─────────────────────────────────────────────────────────────────────────────
// Then — the DOM
// ─────────────────────────────────────────────────────────────────────────────

step('the listbox labelled {string} contains exactly {int} option{s}', async (ctx, label, n) => {
  const options = ctx.world.options(label!);
  await expect(options, `options in the "${label}" listbox`).toHaveCount(Number(n));
  ctx.world.last = options.first();
});

/**
 * A floor, for the scenarios whose premise is "there are enough rows below the
 * selected one to move onto".
 *
 * The exact-count sibling above is the right step when the number *is* the claim —
 * `[DIBS-066 #1]`'s one hit, and `fixture-contract.md` §5.4 is what makes that
 * number committed. It is the wrong step when the number is only scaffolding: a
 * scenario that needs three ArrowDowns to land on three different rows needs four
 * rows and does not care whether there are eleven or twelve, and writing `11` there
 * makes every future clip added to `src/fixtures/clips.json` break a test about
 * `aria-activedescendant`. So: a floor, which is the form a premise takes when a
 * sibling can legitimately change the total.
 *
 * It is still a real assertion — `toHaveCount` on a virtualised list would be
 * satisfied by the mounted window rather than the total, and this is deliberately a
 * claim about what is *mounted*, because an id can only be named by
 * `aria-activedescendant` if the option carrying it is in the document.
 */
step('the listbox labelled {string} contains at least {int} option{s}', async (ctx, label, n) => {
  const options = ctx.world.options(label!);
  const count = await options.count();
  expect(
    count,
    `options mounted in the "${label}" listbox — the scenario needs at least ${n} of them ` +
      'below and including the selected row, and this is a floor rather than a total because ' +
      'the fixture may legitimately grow (fixture-contract.md §5.4)',
  ).toBeGreaterThanOrEqual(Number(n));
  ctx.world.last = options.first();
});

step("that option's text contains {string}", async (ctx, text) => {
  expect(ctx.world.last, 'no option has been referred to yet').not.toBeNull();
  await expect(ctx.world.last!).toContainText(text!);
});

step('that option carries aria-posinset {string} and aria-setsize {string}', async (ctx, posinset, setsize) => {
  expect(ctx.world.last, 'no option has been referred to yet').not.toBeNull();
  await expect(ctx.world.last!).toHaveAttribute('aria-posinset', posinset!);
  await expect(ctx.world.last!).toHaveAttribute('aria-setsize', setsize!);
});

step('the first option of {string} carries aria-posinset {string}', async (ctx, label, posinset) => {
  const first = ctx.world.options(label!).first();
  await expect(first).toHaveAttribute('aria-posinset', posinset!);
  ctx.world.last = first;
});

step('that same option carries aria-setsize {string}', async (ctx, setsize) => {
  expect(ctx.world.last, 'no option has been referred to yet').not.toBeNull();
  await expect(ctx.world.last!).toHaveAttribute('aria-setsize', setsize!);
});

step('{string} reads exactly {string}', async (ctx, selector, text) => {
  const node = ctx.world.page.locator(selector!);
  await expect(node, `${selector} is not a single element`).toHaveCount(1);
  expect((await node.textContent())?.trim(), `${selector}`).toBe(text);
});

step('{string} contains no substring {string}', async (ctx, selector, needle) => {
  const content = (await ctx.world.page.locator(selector!).textContent()) ?? '';
  expect(content, `${selector} contains "${needle}"`).not.toContain(needle);
});

step('{string} contains the text {string}', async (ctx, selector, needle) => {
  await expect(ctx.world.page.locator(selector!)).toContainText(needle!);
});

step('{string} is in the document', async (ctx, selector) => {
  await expect(ctx.world.page.locator(selector!)).toHaveCount(1);
});

step('{string} is absent from the document', async (ctx, selector) => {
  await expect(ctx.world.page.locator(selector!)).toHaveCount(0);
});

step('no element labelled {string} is in the document', async (ctx, label) => {
  await expect(ctx.world.page.locator(`[aria-label="${label}"]`)).toHaveCount(0);
});

step('no listbox labelled {string} is in the document', async (ctx, label) => {
  await expect(ctx.world.listbox(label!)).toHaveCount(0);
});

step("that button's accessible name is {string}", async (ctx, name) => {
  expect(ctx.world.last, 'no button has been clicked yet').not.toBeNull();
  await expect(ctx.world.last!).toHaveAttribute('aria-label', name!);
});

step('the button whose accessible name starts {string} carries data-invalid {string}', async (ctx, prefix, value) => {
  await expect(ctx.world.buttonStarting(prefix!)).toHaveAttribute('data-invalid', value!);
});

step('no character was typed into the search field after the first "When"', async (ctx) => {
  const snapshot = ctx.world.typedSnapshot;
  expect(snapshot, 'nothing was typed, so the claim is vacuous').not.toBeNull();
  // Both halves: the field still holds exactly what the first When typed, and no
  // further step added a character. The value alone would pass if a step typed
  // and deleted; the counter alone would pass if a step replaced the value
  // with one of the same length.
  await expect(ctx.world.field('Search clipboard history')).toHaveValue(snapshot!.value);
  expect(ctx.world.typed, 'a later step typed into the field').toBe(snapshot!.typed);
});

step('the single option in {string} contains exactly {int} "mark" element{s}', async (ctx, label, n) => {
  const options = ctx.world.options(label!);
  await expect(options, 'the step says "the single option"').toHaveCount(1);
  const marks = options.first().locator('mark');
  await expect(marks).toHaveCount(Number(n));
  ctx.world.last = marks.first();
});

step('that "mark" element\'s text is exactly {string}', async (ctx, text) => {
  expect(ctx.world.last, 'no mark element has been referred to yet').not.toBeNull();
  expect((await ctx.world.last!.textContent())?.trim()).toBe(text);
});

// ─────────────────────────────────────────────────────────────────────────────
// Then — the wire
// ─────────────────────────────────────────────────────────────────────────────

step('exactly {int} {string} call carries query {string}', async (ctx, n, cmd, query) => {
  const calls = await ctx.world.callsSinceMark(cmd!);
  const matching = calls.filter((call) => call.args['query'] === query);
  expect(
    matching.length,
    `${cmd} calls carrying query "${query}" since the recorder was cleared ` +
      `(all queries seen: ${JSON.stringify(calls.map((call) => call.args['query']))})`,
  ).toBe(Number(n));
});

step('no {string} call carries any of {rest}', async (ctx, cmd, rawList) => {
  const forbidden = [...rawList!.matchAll(/"([^"]*)"/g)].map((found) => found[1]);
  expect(forbidden.length, 'the step names no strings').toBeGreaterThan(0);
  const calls = await ctx.world.callsSinceMark(cmd!);
  const seen = calls.map((call) => call.args['query']);
  for (const query of forbidden) {
    expect(seen, `a ${cmd} call carried the prefix "${query}", so the 60 ms debounce did not hold`).not.toContain(
      query,
    );
  }
});

step(
  'for each of the {int} observations the "mode" argument of the most recent {string} call equals the mode named in that button\'s aria-label',
  async (ctx, n, _cmd) => {
    expect(ctx.world.observations.length, 'observations recorded').toBe(Number(n));
    for (const [index, observation] of ctx.world.observations.entries()) {
      expect(
        observation.modeOnWire,
        `observation ${index + 1}: the chip said "${observation.modeInLabel}"`,
      ).toBe(observation.modeInLabel);
    }
  },
);

step('the set of modes observed across the {int} observations has exactly {int} members', async (ctx, n, members) => {
  expect(ctx.world.observations.length).toBe(Number(n));
  const modes = new Set(ctx.world.observations.map((observation) => observation.modeInLabel));
  expect([...modes].sort(), 'the four modes the chip cycles through').toHaveLength(Number(members));
});

// ─────────────────────────────────────────────────────────────────────────────
// Then — a capture
// ─────────────────────────────────────────────────────────────────────────────

step('the capture {string} matches its baseline', async (ctx, name) => {
  const decl = ctx.captures.get(name!);
  if (decl === undefined) {
    throw new Error(
      `no "### capture: ${name}" block in this feature file. A capture is declared beside the scenario ` +
        'that takes it, with all sixteen fields (features/_support/captures.ts).',
    );
  }
  await takeCapture(ctx.world, decl, ctx.world.testInfo, ctx.domain);
});

// ─────────────────────────────────────────────────────────────────────────────
// Notes — the declared fixture set, and the rows it renders
//
// Every phrasing DIBS-130's Rule uses. All twelve were `blocked` until
// `src/fixtures/notes.json` and `__seedNotes` existed
// (`40-validation/fixture-contract.md` §6.1-6.4 and §6.5-6.6); the burst step
// above stays `blocked` for a *different*, measured reason and is the only one
// that still keeps a DIBS-130 scenario pending.
//
// Every step below reads the fixture **file** rather than a literal, and that is
// the point rather than a convenience. The mock deliberately does not sort
// (`src/ipc/mock.ts:609-647`), so the rendered order is the file's declared order
// — which means a fixture re-ordered into the order a scenario asserts would turn
// `[DIBS-130 #1]` and `#2` green *by construction*, the §4 failure the contract
// exists to prevent. The Background step therefore re-derives the file's order
// from production's own `ORDER BY` and fails if the file has been re-sorted, and
// `#1` and `#2` carry `@fails-today` so that going green there is red here.
// ─────────────────────────────────────────────────────────────────────────────

/** One row of `src/fixtures/notes.json` — the `Note` wire type, field for field. */
interface DeclaredNote {
  readonly id: string;
  readonly title: string;
  readonly body: string;
  readonly createdAt: string;
  readonly updatedAt: string;
  readonly pinned: boolean;
  readonly pinAlias: string | null;
}

interface NotesFixture {
  readonly declaredIn: string;
  /** The `ORDER BY` the row order reproduces. Asserted, not decoration. */
  readonly orderedBy: string;
  /** The ids served on load — §6.1-6.4's four. The rest are reached by `__seedNotes`. */
  readonly seeded: readonly string[];
  readonly notes: readonly DeclaredNote[];
}

const NOTES_FIXTURE_FILE = 'src/fixtures/notes.json';

/** Production's order for `list_notes`, both branches. See `ORDERED_BY` below. */
const ORDERED_BY = 'pinned DESC, updated_at DESC, id DESC';

function notesFixture(): NotesFixture {
  return JSON.parse(readFileSync(path.join(REPO_ROOT, NOTES_FIXTURE_FILE), 'utf8')) as NotesFixture;
}

function declaredNote(fixture: NotesFixture, id: string): DeclaredNote {
  const found = fixture.notes.find((note) => note.id === id);
  if (found === undefined) {
    throw new Error(
      `${NOTES_FIXTURE_FILE} declares no note "${id}" — it declares ` +
        `${fixture.notes.map((note) => note.id).join(', ')}`,
    );
  }
  return found;
}

/**
 * `store::notes::preview_of`'s answer for a body
 * (`src-tauri/src/store/notes.rs:85-91`), as `notePreview` mirrors it in the double
 * (`src/ipc/mock.ts:604-607`). Used to name a row by what it renders.
 *
 * Rust counts in *chars* and this counts UTF-16 code units, which diverge above the
 * BMP; every declared body is ASCII and far under the cap, so the two agree here and
 * the cap is asserted separately by the Background step.
 */
function previewOf(body: string): string {
  return body.replace(/[\n\r\t]/g, ' ').trim().slice(0, previewChars());
}

/**
 * `PREVIEW_CHARS`, read out of Rust rather than copied.
 *
 * `World.sourceConstant` only matches `const NAME = <digits>`, and this one is
 * `const PREVIEW_CHARS: usize = 200;`. Read from the store rather than from the
 * mock deliberately: `production-legal` is a claim about what the *binary* accepts
 * (fixture-contract §5.2), and the double is the thing being checked.
 */
function previewChars(): number {
  const source = 'src-tauri/src/store/notes.rs';
  const text = readFileSync(path.join(REPO_ROOT, source), 'utf8');
  const found = /const\s+PREVIEW_CHARS\s*:\s*usize\s*=\s*(\d+)/.exec(text);
  if (found === null) throw new Error(`no \`const PREVIEW_CHARS: usize = <n>\` in ${source}`);
  return Number(found[1]);
}

function occurrences(haystack: string, needle: string): number {
  return haystack.toLowerCase().split(needle.toLowerCase()).length - 1;
}

/** ISO-8601 `…Z` at fixed width, so lexicographic order *is* chronological order. */
function descending(a: string, b: string): number {
  return a < b ? 1 : a > b ? -1 : 0;
}

/**
 * Serve exactly these declared notes.
 *
 * The order is the **file's**, never this array's — see `__seedNotes`
 * (`src/ipc/mock.ts:561`). A step that could choose the order could hand a scenario
 * the answer it is about to assert.
 */
async function seedNotes(ctx: StepContext, ids: readonly string[]): Promise<void> {
  await ctx.world.bridge();
  await ctx.world.page.evaluate((wanted) => {
    const mod = (window as unknown as { __tier1Mock: { __seedNotes: (ids: readonly string[]) => void } })
      .__tier1Mock;
    if (typeof mod.__seedNotes !== 'function') {
      throw new Error('src/ipc/mock.ts no longer exports __seedNotes (fixture-contract.md §6.5-6.6)');
    }
    mod.__seedNotes(wanted);
  }, ids);
}

step('the Obsidian vault has no notes', async (ctx) => {
  await ctx.world.bridge();
  await ctx.world.page.evaluate(() => {
    const mod = (window as unknown as { __tier1Mock: { __emptyVault?: () => void } }).__tier1Mock;
    if (typeof mod.__emptyVault !== 'function') throw new Error('src/ipc/mock.ts no longer exports __emptyVault');
    mod.__emptyVault();
  });
});

tableStep('the dev:web harness is serving these note fixtures', async (_ctx, table) => {
  const fixture = notesFixture();
  const [header, ...rows] = table;
  expect(
    header,
    'the table\'s columns are what this step knows how to check; a re-worded header would be checked ' +
      'against nothing',
  ).toEqual(['id', 'title', 'body contains "deploy"', 'updatedAt', 'pinned']);
  expect(rows.length, 'the table declares no rows').toBeGreaterThan(0);

  for (const [id, title, occurrence, updatedAt, pinned] of rows) {
    const note = declaredNote(fixture, id!);
    expect(note.title, `${id}'s title in ${NOTES_FIXTURE_FILE}`).toBe(title);
    // `3 times` / `1 time` / `0 times` — the count, not the presence, because
    // `[DIBS-130 #1]`'s whole subject is three occurrences outranking one.
    const wanted = Number(/^(\d+) times?$/.exec(occurrence!)?.[1] ?? NaN);
    expect(wanted, `"${occurrence}" is not "<n> time(s)"`).not.toBeNaN();
    expect(occurrences(note.body, 'deploy'), `"deploy" in ${id}'s body`).toBe(wanted);
    expect(note.updatedAt, `${id}'s updatedAt`).toBe(updatedAt);
    expect(note.pinned, `${id}'s pinned`).toBe(pinned === 'true');
  }

  expect(
    [...fixture.seeded].sort(),
    `${NOTES_FIXTURE_FILE}'s "seeded" set is what the harness serves on load, and the Background ` +
      'lists the rows the scenarios expect to be there',
  ).toEqual(rows.map(([id]) => id!).sort());

  // ── production-legal, checked rather than claimed (fixture-contract §5.2) ──
  const cap = previewChars();
  for (const note of fixture.notes) {
    expect(Object.keys(note).sort(), `${note.id} is not a Note`).toEqual(
      ['body', 'createdAt', 'id', 'pinAlias', 'pinned', 'title', 'updatedAt'].sort(),
    );
    expect(previewOf(note.body).length, `${note.id}'s preview exceeds PREVIEW_CHARS (${cap})`).toBeLessThanOrEqual(
      cap,
    );
    expect(note.createdAt <= note.updatedAt, `${note.id} was updated before it was created`).toBe(true);
    for (const field of ['createdAt', 'updatedAt'] as const) {
      expect(note[field], `${note.id}'s ${field} is not SQLite's strftime('%Y-%m-%dT%H:%M:%fZ')`).toMatch(
        /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/,
      );
    }
  }

  // ── the anti-construction guard ───────────────────────────────────────────
  // The mock plays this file back unsorted, so the file's row order *is* the answer
  // the harness gives. Re-derive it from production's own `ORDER BY` and refuse
  // anything else: a file re-ordered into relevance order would make [DIBS-130 #1]
  // and #2 pass while the backend still ranks by recency, which is the divergence
  // fixture-contract §4.3 is a worked example of.
  expect(fixture.orderedBy, `${NOTES_FIXTURE_FILE} must state the order it reproduces`).toBe(ORDERED_BY);
  const reordered = [...fixture.notes].sort(
    (a, b) =>
      Number(b.pinned) - Number(a.pinned) ||
      descending(a.updatedAt, b.updatedAt) ||
      descending(a.id, b.id),
  );
  expect(
    fixture.notes.map((note) => note.id),
    `${NOTES_FIXTURE_FILE} is not in "${ORDERED_BY}" order, which is what both branches of ` +
      'store::notes::list return (src-tauri/src/store/notes.rs:175 and :191). The mock does not sort ' +
      '(src/ipc/mock.ts:609-647), so a re-ordered file silently re-answers every DIBS-130 scenario',
  ).toEqual(reordered.map((note) => note.id));
});

step('the panel is in {string} mode, reached with {string}', async (ctx, mode, chord) => {
  // `?mode=notes` would reach the mode and assert nothing about the chord. The scope
  // chords are `numericShortcutIndex` over `event.code`
  // (`src/surfaces/clipboard/accelerator.ts:206-210`) indexed into `SCOPES`
  // (`src/surfaces/clipboard/modes.ts:64`), so pressing the chord is the only route
  // that proves ⌘4 reaches Notes rather than that the dev route does.
  await ctx.world.open('?surface=clipboard');
  await ctx.world.bridge();
  await expect(ctx.world.page.locator('.dibs-root')).toBeVisible();
  await ctx.world.page.keyboard.press(playwrightChord(chord!));
  // Asserted against the scope chip's own label rather than against the literal "Notes"
  // (§7.6): with the tab strip off as shipped (`ui.showTabs`, design G8), the chip at the
  // field's left is the only thing on screen that says which scope is showing.
  const chip = ctx.world.page.locator('.dibs-hub-scopechip .dibs-hub-scopelabel');
  await expect(chip, `"${chord}" put no scope chip on the field`).toHaveCount(1);
  expect((await chip.textContent())?.trim().toLowerCase(), `"${chord}" did not reach "${mode}" mode`).toBe(mode);
  await ctx.world.settle();
});

/** `Cmd+4` as Playwright spells it, and as `event.code` reads it: `Meta+Digit4`. */
function playwrightChord(chord: string): string {
  return chord
    .split('+')
    .map((part) => (part === 'Cmd' ? 'Meta' : /^\d$/.test(part) ? `Digit${part}` : part))
    .join('+');
}

step('{string} is absent from the fixture set', async (ctx, id) => {
  const fixture = notesFixture();
  declaredNote(fixture, id!);
  expect(fixture.seeded, `"${id}" is not served on load, so removing it asserts nothing`).toContain(id);
  await seedNotes(
    ctx,
    fixture.seeded.filter((seeded) => seeded !== id),
  );
});

step(
  'two further note fixtures {string} and {string} whose bodies each contain {string} exactly once, whose titles are both {string}, and whose updatedAt values are {string} and {string}',
  async (ctx, firstId, secondId, word, title, firstAt, secondAt) => {
    const fixture = notesFixture();
    // "further": §6.5-6.6's second declared set, in the same file and deliberately not
    // served on load, because `[DIBS-130 #4]` needs the other four absent. So this step
    // both checks them and adds them; the next one takes the four away.
    for (const [id, updatedAt] of [
      [firstId!, firstAt!],
      [secondId!, secondAt!],
    ] as const) {
      const note = declaredNote(fixture, id);
      expect(occurrences(note.body, word!), `"${word}" in ${id}'s body`).toBe(1);
      expect(note.title, `${id}'s title`).toBe(title);
      expect(note.updatedAt, `${id}'s updatedAt`).toBe(updatedAt);
      expect(fixture.seeded, `${id} is served on load, so "further" is not what it is`).not.toContain(id);
    }
    // Identical titles are the whole fixture: they make the title useless as a
    // discriminator, so only the tiebreak can satisfy the assertion (§6.5-6.6).
    expect(
      declaredNote(fixture, firstId!).title,
      'the two tie rows must share a title, or the title discriminates and the tiebreak is untested',
    ).toBe(declaredNote(fixture, secondId!).title);
    expect(
      Math.abs(Date.parse(secondAt!) - Date.parse(firstAt!)),
      'one second, not one day, so a coarse comparison cannot pass this',
    ).toBe(1000);
    await seedNotes(ctx, [...fixture.seeded, firstId!, secondId!]);
  },
);

step('{string}, {string}, {string} and {string} are absent from the fixture set', async (ctx, ...absent) => {
  const fixture = notesFixture();
  for (const id of absent) declaredNote(fixture, id!);
  const remaining = fixture.notes.map((note) => note.id).filter((id) => !absent.includes(id));
  expect(remaining.length, 'removing these four leaves no row to assert on').toBeGreaterThan(0);
  await seedNotes(ctx, remaining);
});

step('I read the notes list with the search field empty', async (ctx) => {
  await expect(ctx.world.field('Search notes')).toHaveValue('');
  await ctx.world.settle();
});

/**
 * The one listbox on screen.
 *
 * The `the Nth option …` phrasings do not name a listbox, so this asserts the page
 * has exactly one rather than quietly taking the first — an ambiguous locator is how
 * a test comes to pass about the wrong list, which is §7.5.
 *
 * `:visible` is load-bearing and was found by this failing rather than by reading:
 * the clip list and the pinned strip stay **mounted** in Notes mode under an
 * `aria-hidden` ancestor, so a bare `[role="listbox"]` resolves to three elements
 * here — "Notes" with 4 options, "Pinned clips" with 6 and "Clipboard history" with
 * 30 — and only the first is on screen. An option inside an aria-hidden container is
 * not an option anybody can reach, and counting it would make every assertion below
 * about the wrong list.
 */
function soleListbox(ctx: StepContext): Locator {
  return ctx.world.page.locator('[role="listbox"]:visible');
}

async function nthOption(ctx: StepContext, n: number): Promise<Locator> {
  const listbox = soleListbox(ctx);
  await expect(listbox, 'the page has no single listbox for "the Nth option" to refer to').toHaveCount(1);
  const option = listbox.locator('[role="option"]').nth(n - 1);
  await expect(option, `there is no option ${n}`).toHaveCount(1);
  return option;
}

async function optionReadsExactly(ctx: StepContext, n: number, selector: string, text: string): Promise<void> {
  const option = await nthOption(ctx, n);
  const node = option.locator(selector);
  await expect(node, `${selector} is not a single element inside option ${n}`).toHaveCount(1);
  expect((await node.textContent())?.trim(), `option ${n}'s ${selector}`).toBe(text);
  ctx.world.last = option;
}

step("the {int}st option's {string} reads exactly {string}", async (ctx, n, selector, text) => {
  await optionReadsExactly(ctx, Number(n), selector!, text!);
});

step("the {int}nd option's {string} reads exactly {string}", async (ctx, n, selector, text) => {
  await optionReadsExactly(ctx, Number(n), selector!, text!);
});

step('the {string} values in order are {rest}', async (ctx, selector, rest) => {
  const wanted = [...rest!.matchAll(/"([^"]*)"/g)].map((found) => found[1]!);
  expect(wanted.length, 'the step names no values').toBeGreaterThan(0);
  const listbox = soleListbox(ctx);
  await expect(listbox).toHaveCount(1);
  // Read through the options, so a matching element rendered outside a row — an empty
  // state, a header — cannot join the list and shift it by one.
  const seen = await listbox.locator(`[role="option"] ${selector}`).allTextContents();
  expect(
    seen.map((value) => value.trim()),
    `${selector} values in DOM order, which is the order the backend returned`,
  ).toEqual(wanted);
});

step('the {int}st option carries aria-posinset {string} and aria-setsize {string}', async (ctx, n, pos, size) => {
  const option = await nthOption(ctx, Number(n));
  await expect(option).toHaveAttribute('aria-posinset', pos!);
  await expect(option).toHaveAttribute('aria-setsize', size!);
  ctx.world.last = option;
});

step("the {int}st option's id is {string}", async (ctx, n, id) => {
  // Matched on what the declared note *renders*, because nothing in the DOM carries a
  // note id: `VirtualList` hands it to React as `key`
  // (`src/surfaces/clipboard/VirtualList.tsx:129`), a key is not an attribute, and that
  // file is outside this stream's paths. A `data-key` there would make this direct.
  //
  // So the row is named by its preview — after asserting the preview identifies it
  // across the whole declared file. `[DIBS-130 #4]`'s two rows share a title on purpose
  // (§6.5-6.6), so the title cannot be the discriminator and an un-asserted
  // discriminator would be one this step passed on by accident.
  const fixture = notesFixture();
  const preview = previewOf(declaredNote(fixture, id!).body);
  expect(
    fixture.notes.filter((note) => previewOf(note.body) === preview).map((note) => note.id),
    `"${id}" is not identified by what it renders — these declared notes draw the same second line`,
  ).toEqual([id]);
  const option = await nthOption(ctx, Number(n));
  expect(
    (await option.locator('.dibs-hub-notepreview').textContent())?.trim(),
    `option ${n} is not the note whose id is "${id}"`,
  ).toBe(preview);
  ctx.world.last = option;
});

step('repeating this search {int} times yields that same order every time', async (ctx, times) => {
  const listbox = soleListbox(ctx);
  await expect(listbox).toHaveCount(1);
  const order = async (): Promise<string[]> =>
    (await listbox.locator('[role="option"]').allTextContents()).map((row) => row.trim());

  const first = await order();
  expect(first.length, 'the list is empty, so "that same order" is a claim about nothing').toBeGreaterThan(0);

  const field = ctx.world.page.locator('input[aria-label^="Search "]');
  await expect(field, 'no single search field to repeat the search in').toHaveCount(1);
  const query = await field.inputValue();
  expect(query, 'the field is empty, so there is no search to repeat').not.toBe('');

  for (let attempt = 1; attempt <= Number(times); attempt += 1) {
    // Cleared and retyped, so each repetition is a fresh round trip rather than a
    // re-read of one answer. The mock filters the list it holds on every call, so an
    // order that depended on anything but that list would have to show up here.
    await field.fill('');
    await ctx.world.settle();
    await field.fill(query);
    await ctx.world.settle();
    expect(await order(), `repetition ${attempt} of ${times}`).toEqual(first);
  }
});

// ─────────────────────────────────────────────────────────────────────────────
// An input method composing in the search field
//
// Appended 2026-09-30. Everything above stays where it is: `findStep` returns
// the **first** definition whose pattern matches, so re-ordering this file
// re-points existing scenarios, and nothing below re-words a phrasing any
// existing feature file uses.
//
// ## Why `fill()` cannot carry a composition scenario
//
// `I type {string} into the field labelled {string}` is `field.fill(text)`
// (`features/_support/steps.ts:226`). `fill` sets `.value` and dispatches `input`
// and `change` — **no key event and no composition event**. A scenario written
// with it therefore passes against a build whose IME handling has been deleted:
// there is no composition for `isImeKeystroke`
// (`src/ui/ime.ts:80-90`) to own, so every keymap's first
// statement is trivially false and the branch under test never runs.
//
// The step below drives CDP `Input.imeSetComposition` instead, which is the same
// call Chrome's own IME path makes: Blink puts the composing text into the
// field, marks the composition active, and fires `compositionstart` /
// `compositionupdate` plus an `input` whose `isComposing` is true. That last part
// is why this measures something: the field's value *changes* while a composition
// is open, so `useClips`' debounce (`DEBOUNCE_MS = 60`,
// `src/surfaces/clipboard/useClips.ts:62`) sees a query and issues a request. How
// many is a measurement, and it is recorded in the scenario rather than assumed.
//
// ## The positive control is inside the step, not beside it
//
// If the field is not focused, or if this build of Chromium ignores the command,
// `Input.imeSetComposition` is a no-op — and a no-op looks exactly like "the app
// suppressed the query": zero calls, an unchanged list, an unchanged selection,
// every assertion green. So the step asserts that the composing text actually
// reached the field before it returns. A composition nothing can observe is not
// evidence about composition.
// ─────────────────────────────────────────────────────────────────────────────

/** What is known about the composition this scenario opened. */
interface Composing {
  /** The text handed to `Input.imeSetComposition`, still uncommitted. */
  readonly text: string;
  /** The `aria-label` the field had when the composition was opened in it, for messages. */
  readonly field: string;
  /**
   * The input the composition was opened in, as a node rather than a name.
   *
   * Every read the press steps make is of *this* input, and a name cannot say which one
   * in either direction. `input[aria-label^="Search "]`, which they used to read, is the
   * command field only until a second search box is on screen — and the ⌘K verb panel is
   * one, with its own `Search actions` over the clipboard window's, so a composition
   * opened there was measured off the field behind it. The label it was opened under is
   * no better: every scope renames the command field (⌘1 `Search everything`, ⌘3
   * `Search applications`), so DIBS-419 #1, which changes scope after the commit, waited
   * a minute for a `Search clipboard history` that no longer existed. The node is the
   * same input under every name, and `compositionInput` fails loudly if it has left the
   * document rather than reading some other field.
   */
  readonly element: ElementHandle<HTMLElement | SVGElement>;
  /** True once `the composition commits` has run. */
  committed: boolean;
  /**
   * Every option carrying `aria-selected="true"`, as (posinset, text) pairs, read
   * immediately before the last key this scenario pressed.
   *
   * The whole set rather than "the selected option": the panel draws two
   * listboxes and asserting on `querySelector`'s first hit is how a test comes to
   * be about the wrong row (§7.5).
   */
  selectionBeforeKey: readonly { posinset: string; text: string }[] | null;
  /** The field's value immediately before the last key this scenario pressed. */
  valueBeforeKey: string | null;
  /**
   * The `keydown` events the document saw for the last key this scenario pressed.
   *
   * Recorded because "the selection did not move" has three causes and only one of
   * them is the app: the app declined the key, the browser swallowed it because a
   * composition was active, or the key never arrived. Without this the scenario
   * cannot tell them apart, and the difference is exactly what `T-05.4` needs.
   */
  keysSeen: readonly { key: string; isComposing: boolean }[] | null;
  /** The key name the last press step handed to `keyboard.press`. */
  lastKey: string | null;
  /**
   * The command field's `aria-activedescendant` immediately before the last key
   * this scenario pressed.
   *
   * Two levels of `null` and they mean different things, which is why this is
   * wrapped rather than a bare `string | null`: the **outer** `null` is "no key has
   * been pressed yet, so nothing was recorded", and the **inner** one is "the
   * attribute was absent", which is a legitimate and frequent state — the field
   * drops it rather than dangle it whenever there is no live option (see
   * `ClipboardSurface.tsx`'s `combobox` memo). Flattened to one `null` the step
   * below would read "the attribute did not change" off a scenario that never
   * pressed a key.
   */
  activeDescendantBeforeKey: { readonly value: string | null } | null;
}

/**
 * Per-scenario, keyed by the `World` the runner made for it.
 *
 * A module-level variable would leak between the scenarios a worker runs in
 * sequence, and a leak here is a scenario asserting about the previous
 * scenario's composition. A `WeakMap` cannot.
 */
const compositions = new WeakMap<World, Composing>();

function composition(ctx: StepContext): Composing {
  const found = compositions.get(ctx.world);
  if (found === undefined) {
    throw new Error(
      'no composition has been opened in this scenario — use "I compose {string} through an input ' +
        'method into the field labelled {string}" first',
    );
  }
  return found;
}

/**
 * A CDP session on this page.
 *
 * Chromium only, which is the only browser `playwright.config.ts` configures —
 * there is no `projects` list, so the default `chromium` is the whole matrix. A
 * WebKit or Firefox project would have to reach an input method some other way,
 * and this step would have to say so rather than silently do nothing.
 */
async function cdp(ctx: StepContext): Promise<CDPSession> {
  return ctx.world.page.context().newCDPSession(ctx.world.page);
}

/** Every option currently carrying `aria-selected="true"`, in DOM order. */
async function selectedOptions(ctx: StepContext): Promise<{ posinset: string; text: string }[]> {
  return ctx.world.page.evaluate(() =>
    [...document.querySelectorAll('[role="option"][aria-selected="true"]')].map((option) => ({
      posinset: option.getAttribute('aria-posinset') ?? '',
      text: (option.textContent ?? '').trim(),
    })),
  );
}

/**
 * The command field's `aria-activedescendant`, or `null` when it carries none — or, given
 * a composition, that of the input the composition was opened in.
 *
 * With no composition, `input[aria-label^="Search "]` rather than a per-scope label, for
 * the reason the other site using that selector has — `features/_support/steps.ts:869`.
 * (Spelled out rather than written as a bare `:N` run, because a bare line reference is
 * invisible to every tool in this project.) The press steps' `valueBeforeKey` reads used
 * to be the other two sites; they follow `Composing.element` now, for the reason given
 * there. There is one command field and each scope renames it, so a scenario
 * that pressed ⌘3 would otherwise read the attribute off a selector that no longer
 * resolves and get `null` for "absent" when the truth is "wrong element". The
 * `toHaveCount(1)` below is what turns that from a silent `null` into a failure.
 */
async function liveOptionId(ctx: StepContext, open?: Composing): Promise<string | null> {
  // With a composition, the input it was opened in — see `Composing.element`, which is
  // what follows the command field through the renames above without the prefix.
  if (open !== undefined) return (await compositionInput(open)).getAttribute('aria-activedescendant');
  const field = ctx.world.page.locator('input[aria-label^="Search "]');
  await expect(field, 'no command field is in the document').toHaveCount(1);
  return field.getAttribute('aria-activedescendant');
}

/**
 * `Composing.element`, once it is known to be in the document still.
 *
 * A detached node keeps answering `inputValue` with its last value, so without this a
 * field that was unmounted and replaced would be read as "unchanged by that key" forever.
 */
async function compositionInput(open: Composing): Promise<ElementHandle<HTMLElement | SVGElement>> {
  const attached = await open.element.evaluate((node) => node.isConnected);
  expect(
    attached,
    `the input the composition was opened in (labelled "${open.field}" then) has left the document`,
  ).toBe(true);
  return open.element;
}

/** What the page-side `keydown` recorder writes. Installed by `recordKeys`. */
interface KeyRecorder {
  seen: { key: string; isComposing: boolean }[];
  installed?: true;
}

/**
 * Arm a capture-phase `keydown` recorder on the document and clear it.
 *
 * Capture phase, so it sees the key whatever the app does with it — the clip
 * panel's own listener is on the document too (`src/ui/List.tsx:61-64`). Installed
 * once per page and only ever pushed to, so it cannot change what the app
 * receives.
 */
async function recordKeys(ctx: StepContext): Promise<void> {
  await ctx.world.page.evaluate(() => {
    const scope = window as unknown as { __dibsKeyRecorder?: KeyRecorder };
    if (scope.__dibsKeyRecorder === undefined) scope.__dibsKeyRecorder = { seen: [] };
    const recorder = scope.__dibsKeyRecorder;
    recorder.seen = [];
    if (recorder.installed !== true) {
      document.addEventListener(
        'keydown',
        (event) => recorder.seen.push({ key: event.key, isComposing: event.isComposing }),
        true,
      );
      recorder.installed = true;
    }
  });
}

async function keysRecorded(ctx: StepContext): Promise<{ key: string; isComposing: boolean }[]> {
  return ctx.world.page.evaluate(
    () => (window as unknown as { __dibsKeyRecorder: KeyRecorder }).__dibsKeyRecorder.seen,
  );
}

step(
  'I compose {string} through an input method into the field labelled {string}',
  async (ctx, text, label) => {
    const field = ctx.world.field(label!);
    await expect(field, `no input labelled "${label}"`).toHaveCount(1);
    await field.focus();
    /**
     * What the field held before this composition opened.
     *
     * A composition inserts at the caret; it does not replace the field's contents.
     * The control below used to compare the field against the composed text alone,
     * which silently required the field to be empty — and that made `T-05.4`
     * criterion 5's own premise, *"a field holding `deploy` and a composition opened
     * after it"*, unwritable in this harness. Comparing against prefix plus
     * composition is the same control with the same force (it still fails if
     * `Input.imeSetComposition` reached nothing) and it accepts the realistic case:
     * a user who has typed, then switched to an input method.
     *
     * `End` first, because the caret's position after `focus()` is not something to
     * assume — the insertion has to happen at the end for `before + text` to be the
     * expected value.
     */
    const before = await field.inputValue();
    if (before !== '') await field.press('End');

    const session = await cdp(ctx);
    // Prefix by prefix, by code point, because that is what an input method does:
    // `にほん` is three composition updates, not one, and the number of requests
    // the panel issues while the candidate window is open is the thing being
    // measured. One `imeSetComposition` would measure a shorter burst than any
    // real user produces.
    const points = [...text!];
    expect(points.length, 'an empty composition is not a composition').toBeGreaterThan(0);
    for (let taken = 1; taken <= points.length; taken += 1) {
      const composing = points.slice(0, taken).join('');
      await session.send('Input.imeSetComposition', {
        text: composing,
        selectionStart: composing.length,
        selectionEnd: composing.length,
      });
    }

    // The positive control. Without it every assertion downstream is satisfied by
    // a command that did nothing at all.
    await expect(
      field,
      'Input.imeSetComposition did not reach the field, so nothing below is evidence about a ' +
        `composition — check that the field has DOM focus and that this is Chromium. The field ` +
        `held ${JSON.stringify(before)} before the composition opened, so the expected value is ` +
        'that plus the composed text.',
    ).toHaveValue(before + text!);
    const open = await ctx.world.page.evaluate(() => {
      const active = document.activeElement as HTMLInputElement | null;
      return active !== null && active.tagName === 'INPUT';
    });
    expect(open, 'the composition moved focus off the input').toBe(true);

    const element = await field.elementHandle();
    expect(element, `no input labelled "${label}" to hold on to`).not.toBeNull();
    compositions.set(ctx.world, {
      text: text!,
      field: label!,
      element: element!,
      committed: false,
      selectionBeforeKey: null,
      valueBeforeKey: null,
      keysSeen: null,
      lastKey: null,
      activeDescendantBeforeKey: null,
    });
  },
);

/**
 * A phrasing this harness knows and will not run, so that nobody writes a
 * composition scenario with `fill()` and believes it.
 *
 * Not a re-implementation of `I type … into the field labelled …` on
 * `pressSequentially`: that step is shared with eight live `[DIBS-066 #n]`
 * scenarios, and `[DIBS-066 #6]`'s own recorded measurements (above) are that CDP
 * keystrokes land 15–88 ms apart — so switching it would make every existing
 * typing scenario issue intermediate debounced fetches. Changing a shared step's
 * mechanism is a separate change with its own gate run.
 */
blocked(
  'I type {string} into the field labelled {string} as a composing input method would',
  'field.fill(text) at features/_support/steps.ts:226 sets the value and dispatches no key event ' +
    'and no composition event, so a scenario written with it passes against a build whose IME ' +
    'handling was deleted. Use "I compose {string} through an input method into the field labelled ' +
    '{string}", which drives CDP Input.imeSetComposition.',
);

/**
 * Open the ⌘K verb panel over the selected row, by the key the panel's own hint names.
 *
 * Its own step rather than a generic "I press", because what it has to establish is the
 * premise every verb-panel scenario stands on: the panel's listbox is drawn **and** its
 * filter owns DOM focus. `List` listens on `document` precisely because that field keeps
 * focus (`src/ui/List.tsx`), so a scenario whose focus had stayed in the command field
 * would be measuring a different arrangement from the one users type into.
 */
step('I open the verb panel on the selected row with {string}', async (ctx, key) => {
  await ctx.world.page.keyboard.press(key!);
  await expect(
    ctx.world.page.getByRole('listbox', { name: 'Actions' }),
    `${key} did not open the verb panel — check that a row is selected and that the panel is in a ` +
      'mode whose keymap opens it',
  ).toBeVisible();
  await expect(ctx.world.field('Search actions')).toBeFocused();
  await ctx.world.settle();
});

step('the composition commits', async (ctx) => {
  const open = composition(ctx);
  expect(open.committed, 'this composition has already committed').toBe(false);
  const session = await cdp(ctx);
  // `Input.insertText` is how CDP ends a composition: Blink finishes the pending
  // composition and inserts the text, firing `compositionend` and an `input`
  // whose `isComposing` is false.
  await session.send('Input.insertText', { text: open.text });
  open.committed = true;
});

step('I press {string} while the composition is open', async (ctx, key) => {
  const open = composition(ctx);
  expect(open.committed, 'the composition has committed, so it is not open').toBe(false);
  open.selectionBeforeKey = await selectedOptions(ctx);
  open.valueBeforeKey = await (await compositionInput(open)).inputValue();
  expect(
    open.selectionBeforeKey.length,
    'no option carries aria-selected="true", so "the selection did not move" would be a claim ' +
      'about nothing (strategy.md §7.5)',
  ).toBeGreaterThan(0);
  open.activeDescendantBeforeKey = { value: await liveOptionId(ctx, open) };
  open.lastKey = key!;
  await recordKeys(ctx);
  await ctx.world.page.keyboard.press(key!);
  // A quiet wire, never a sleep — the harness's own rule. An arrow key issues no
  // IPC call, so this is one 120 ms quiet check, which is what gives React's
  // scheduler room to flush the selection before the next step reads it.
  await ctx.world.settle();
  open.keysSeen = await keysRecorded(ctx);
});

step('I press {string} now that the composition has committed', async (ctx, key) => {
  const open = composition(ctx);
  expect(open.committed, 'the composition has not committed yet').toBe(true);
  open.selectionBeforeKey = await selectedOptions(ctx);
  open.valueBeforeKey = await (await compositionInput(open)).inputValue();
  open.activeDescendantBeforeKey = { value: await liveOptionId(ctx, open) };
  open.lastKey = key!;
  await recordKeys(ctx);
  await ctx.world.page.keyboard.press(key!);
  await ctx.world.settle();
  open.keysSeen = await keysRecorded(ctx);
});

step('that key reached the document with isComposing {string}', async (ctx, flag) => {
  const open = composition(ctx);
  expect(open.keysSeen, 'no key has been pressed in this scenario').not.toBeNull();
  const wanted = flag === 'true';
  expect(
    open.keysSeen,
    `the document saw ${JSON.stringify(open.keysSeen)}. This is the step that tells "the app ` +
      'declined the key" apart from "the key never arrived" and from "the browser swallowed it ' +
      "because a composition was active\" — without it, the selection assertion beside it has " +
      'three possible causes and names none of them.',
  ).toEqual([{ key: open.lastKey, isComposing: wanted }]);
});

step('document.activeElement is the input labelled {string}', async (ctx, label) => {
  const same = await ctx.world.page.evaluate(
    (wanted) => document.activeElement === document.querySelector(`input[aria-label="${wanted}"]`),
    label!,
  );
  const where = await ctx.world.page.evaluate(() => {
    const active = document.activeElement;
    if (active === null) return 'null';
    return `${active.tagName.toLowerCase()}[aria-label="${active.getAttribute('aria-label') ?? ''}"]`;
  });
  expect(same, `document.activeElement is ${where}, not the input labelled "${label}"`).toBe(true);
});

step('the listbox selection is unchanged by that key', async (ctx) => {
  const open = composition(ctx);
  expect(open.selectionBeforeKey, 'no key has been pressed in this scenario').not.toBeNull();
  expect(await selectedOptions(ctx), 'the key moved the selection').toEqual(open.selectionBeforeKey);
});

step('the listbox selection moved because of that key', async (ctx) => {
  // The control for the step above. "The selection did not move" is satisfied by a
  // panel that cannot move a selection at all, by a list of one row, and by a key
  // that never arrived; the same key on the same list with no composition open has
  // to move it, or the assertion is about the harness rather than about the
  // composition (strategy.md §7.6).
  const open = composition(ctx);
  expect(open.selectionBeforeKey, 'no key has been pressed in this scenario').not.toBeNull();
  expect(await selectedOptions(ctx), 'the key did not move the selection').not.toEqual(
    open.selectionBeforeKey,
  );
});

step('the value of the field labelled {string} is unchanged by that key', async (ctx, label) => {
  const open = composition(ctx);
  expect(open.valueBeforeKey, 'no key has been pressed in this scenario').not.toBeNull();
  await expect(ctx.world.field(label!)).toHaveValue(open.valueBeforeKey!);
});

/**
 * The third sibling of the two steps above, and the one `T-05.4` criterion 4 needs.
 *
 * The other two say the list did not move and the field's text did not change. This
 * one says the *announcement* did not change, which is a separate fact and the one a
 * VoiceOver user hears: a build that kept the selection still and re-emitted a
 * different `aria-activedescendant` would pass both of the others and re-announce a
 * row the user did not move to.
 *
 * `null` is a legitimate value on both sides — the field drops the attribute rather
 * than dangling it when there is no live option — so "unchanged" here includes
 * "absent before and absent after". The step that makes that non-vacuous is the
 * premise its scenarios carry: `… contains at least {int} options` with the
 * selection inside the history list, which is what puts a real id on both sides.
 */
step('the live option the field names is unchanged by that key', async (ctx) => {
  const open = composition(ctx);
  const before = open.activeDescendantBeforeKey;
  expect(before, 'no key has been pressed in this scenario').not.toBeNull();
  expect(
    await liveOptionId(ctx, open),
    `the key changed the field's aria-activedescendant from ${JSON.stringify(before!.value)}`,
  ).toBe(before!.value);
});

/**
 * The control for the step above, and the exact sibling of `the listbox selection
 * moved because of that key`.
 *
 * "The announcement did not change" is satisfied by a panel that cannot change it at
 * all, by a field that never carried the attribute, and by a key that never arrived.
 * The same key with no composition open has to change it, or the assertion beside it
 * is about the harness rather than about the composition (strategy.md §7.6).
 */
step('the live option the field names changed because of that key', async (ctx) => {
  const open = composition(ctx);
  const before = open.activeDescendantBeforeKey;
  expect(before, 'no key has been pressed in this scenario').not.toBeNull();
  expect(
    before!.value,
    'the field carried no aria-activedescendant before the key, so "it changed" would be a claim ' +
      'about an attribute appearing rather than about the live row moving',
  ).not.toBeNull();
  expect(
    await liveOptionId(ctx, open),
    `the key did not change the field's aria-activedescendant, which stayed ` +
      `${JSON.stringify(before!.value)}`,
  ).not.toBe(before!.value);
});

/**
 * Per-scenario, the ids `the live option the field names is recorded` has collected.
 *
 * A `WeakMap` on the `World` for the same reason `compositions` is one: a
 * module-level array would leak between the scenarios one worker runs in sequence,
 * and a leak here is a scenario asserting about the previous scenario's ids.
 */
const liveOptionIds = new WeakMap<World, string[]>();

/**
 * Record the id the field is naming right now — and assert, as it records, that the
 * id resolves to the option carrying `aria-selected="true"`.
 *
 * The assertion is in the recorder on purpose. "Three distinct ids" is satisfied by
 * a build that emits three *arbitrary* distinct ids, or three ids that resolve to
 * nothing, or three that resolve to rows the selection never visited — and all three
 * of those are worse than emitting no attribute at all, because the field would be
 * telling a screen reader to announce a row the user is not on. So each recording
 * carries its own proof that the id named the live row at the moment it was read;
 * the step below then adds distinctness and order on top of three facts that are
 * already true one at a time.
 */
step('the live option the field names is recorded', async (ctx) => {
  const id = await liveOptionId(ctx);
  expect(
    id,
    'the field carries no aria-activedescendant, so there is no live option id to record — ' +
      'check the premise: the selection has to be inside the history list, not the pinned section',
  ).not.toBeNull();
  await expect(
    ctx.world.page.locator(`#${id}[role="option"][aria-selected="true"]`),
    `aria-activedescendant names "${id}", and that id is not an option carrying ` +
      'aria-selected="true" — an IDREF that resolves to the wrong row, or to nothing, is worse ' +
      'than an absent attribute',
  ).toHaveCount(1);
  const seen = liveOptionIds.get(ctx.world) ?? [];
  seen.push(id!);
  liveOptionIds.set(ctx.world, seen);
});

step(
  'the {int} recorded live option ids are distinct and in the order the options are drawn',
  async (ctx, n) => {
    const seen = liveOptionIds.get(ctx.world) ?? [];
    expect(seen.length, 'ids recorded by "the live option the field names is recorded"').toBe(
      Number(n),
    );
    expect(new Set(seen).size, `the recorded ids are ${JSON.stringify(seen)}`).toBe(seen.length);
    // Draw order read off the DOM rather than parsed out of the id. The ids happen
    // to end in the flat navigable index, so `sort()` on the suffix would agree —
    // and would be an assertion about the naming scheme instead of about what a
    // screen reader walks. `querySelectorAll` returns document order, so the index
    // of each recorded id in that list IS the order the options are drawn in.
    const positions = await ctx.world.page.evaluate((ids) => {
      const options = [...document.querySelectorAll('[role="option"]')].map((o) => o.id);
      return ids.map((id) => options.indexOf(id));
    }, seen);
    expect(
      positions.every((at) => at >= 0),
      `one of the recorded ids is no longer mounted: ${JSON.stringify(seen)} -> ` +
        `${JSON.stringify(positions)}. This step compares DOM positions, so every recorded ` +
        'option has to still be in the document — keep the presses inside the first window.',
    ).toBe(true);
    const ascending = positions.every((at, index) => index === 0 || at > positions[index - 1]!);
    expect(
      ascending,
      `the recorded ids sit at DOM positions ${JSON.stringify(positions)}, which is not ` +
        'strictly increasing, so the sequence is not the order the options are drawn',
    ).toBe(true);
  },
);

step(
  'exactly {int} {string} calls were recorded while the composition was open',
  async (ctx, n, cmd) => {
    const open = composition(ctx);
    expect(
      open.committed,
      'the composition has committed, so calls recorded since the watermark are not "while it was open"',
    ).toBe(false);
    const calls = await ctx.world.callsSinceMark(cmd!);
    expect(
      calls.length,
      `${cmd} calls since the recorder was cleared, with an open composition of ` +
        `"${open.text}" (queries seen: ${JSON.stringify(calls.map((call) => call.args['query']))}). ` +
        'This number is a measurement of this build, not a requirement: the field\'s value changes ' +
        'mid-composition and nothing in src/ handles compositionstart, so the 60 ms debounce does ' +
        'issue requests. Re-record it if it changes; the requirement that it be 0 is T-05.4 c.5. ' +
        'It is also a measurement of THIS MACHINE: the three composition updates are three CDP ' +
        'round trips, measured at 15-88 ms elsewhere in this file, so a loaded machine can push ' +
        'a gap past the 60 ms debounce and make this 2 or 3. The step below is the part of the ' +
        'claim that does not depend on that.',
    ).toBe(Number(n));
  },
);

step(
  'every {string} call recorded while the composition was open carried a prefix of the composed text',
  async (ctx, cmd) => {
    const open = composition(ctx);
    const calls = await ctx.world.callsSinceMark(cmd!);
    const queries = calls.map((call) => call.args['query']);
    // The half of the measurement that is timing-independent, and the half that is
    // about the user rather than about the machine. How many requests an open
    // composition costs depends on how fast the keys arrive; *what* they ask for
    // must not. A request carrying anything other than something the user has so far
    // composed would be the panel searching for a string that was never on screen.
    expect(
      queries.length,
      'no call was recorded, so "every call carried a prefix" is vacuous — and a zero here is ' +
        'the thing T-05.4 c.5 wants and this build does not do, so it must not pass quietly',
    ).toBeGreaterThan(0);
    const prefixes = new Set([...open.text].map((_, index) => [...open.text].slice(0, index + 1).join('')));
    for (const query of queries) {
      expect(
        [...prefixes],
        `a ${cmd} call carried query ${JSON.stringify(query)}, which is not a prefix of the ` +
          `composed text "${open.text}"`,
      ).toContain(query);
    }
  },
);

// ─────────────────────────────────────────────────────────────────────────────
// The Settings surface, the Permissions pane, and a chord pressed by position
//
// Appended 2026-10-05. Everything above stays where it is, for the reason the
// composition block above states: `findStep` returns the **first** definition
// whose pattern matches, so re-ordering this file re-points existing scenarios.
// Checked rather than assumed — none of the ten phrasings below is matched by any
// pattern declared earlier in this file, and no scenario in the five existing
// `.feature` files uses any of them.
//
// ## Why `?surface=settings` and not the hub's overlay
//
// `src/main.tsx:32-44` maps `?surface=settings` to `SettingsSurface`, and the hub
// *also* renders that component as an overlay when `settingsPane !== null`
// (`src/surfaces/clipboard/ClipboardSurface.tsx:3241-3244`). The standalone route
// is the one these steps drive, because it mounts one React tree: in the overlay
// the clipboard panel stays mounted underneath and every bare `.dibs-root` selector
// resolves to two elements, which is §7.5's failure — an assertion about the wrong
// element — waiting to be written. The one step below that *does* want the overlay
// says so by asserting on `.dibs-hub-settingspane`, which only the hub draws.
//
// ## Why the pane is reached by clicking the sidebar rather than by a chord
//
// ⌘, is the shipped route and it is handled by the hub (`:2371`), not by this
// surface, so a standalone Settings page has no chord to press. Where a criterion's
// `When` is *"opened by pressing ⌘,"* the scenario says in its own comment that it
// reaches the pane by the sidebar instead, because the chord half is the hub's and
// is asserted separately by the DIBS-430 file in `features/shortcuts/`.
// ─────────────────────────────────────────────────────────────────────────────

/**
 * Call one of `src/ipc/mock.ts`'s dev-only setters by name.
 *
 * Reached through `window.__tier1Mock` — the module instance `World.bridge()`
 * already proved is the one the app is writing to — exactly as `seedNotes` above
 * reaches `__seedNotes`. §7.14 is satisfied because nothing here asks for a change
 * to the mock: `__setAccessibilityGranted` (`src/ipc/mock.ts:188-190`) and
 * `__setLayoutWithoutV` (`:204-206`) are existing exports, and
 * `40-validation/fixture-contract.md` §3's table already records the first as *"the
 * precedent §6.11 generalises"*.
 *
 * The export is checked by name rather than called optimistically, because a
 * renamed setter would otherwise leave every assertion downstream describing the
 * mock's **default** state while the scenario's own `Given` claims it changed it —
 * and the default state is `granted` and an ordinary keyboard, which is the answer
 * three of the scenarios below are written to contradict.
 */
async function callMockSetter(ctx: StepContext, name: string, value: unknown): Promise<void> {
  await ctx.world.bridge();
  await ctx.world.page.evaluate(
    ({ fn, arg }: { fn: string; arg: unknown }) => {
      const mod = (window as unknown as { __tier1Mock: Record<string, unknown> }).__tier1Mock;
      const setter = mod[fn];
      if (typeof setter !== 'function') {
        throw new Error(`src/ipc/mock.ts no longer exports ${fn}`);
      }
      (setter as (next: unknown) => void)(arg);
    },
    { fn: name, arg: value },
  );
}

step('the settings surface is open', async (ctx) => {
  await ctx.world.open('?surface=settings');
  await ctx.world.bridge();
  await expect(ctx.world.page.locator('.dibs-root.dibs-settings')).toBeVisible();
  // The sidebar is `[...EXTRA_PANES, ...groupBySection(defs)]`
  // (`src/surfaces/settings/SettingsSurface.tsx:67-70`), so a tablist with no tabs
  // means `get_settings_schema` answered nothing and every section name a scenario
  // asks for would be "no such tab" rather than "the schema is empty". Asserted
  // here so the failure names the cause once instead of per scenario.
  await expect(
    ctx.world.page.locator('[role="tablist"][aria-label="Settings sections"] [role="tab"]'),
    'the Settings sidebar drew no sections, so get_settings_schema answered nothing',
  ).not.toHaveCount(0);
  await ctx.world.settle();
});

step('I open the {string} section of Settings', async (ctx, section) => {
  // `exact: true` is load-bearing: the sidebar has a tab named `Search` and the
  // surface has an input labelled `Search settings`, and a substring match would
  // make "open the Search section" ambiguous between a tab and a text field. The
  // role filter already excludes the input; the exactness is what keeps a future
  // `Search paths` tab from joining it.
  const tab = ctx.world.page.getByRole('tab', { name: section!, exact: true });
  await expect(tab, `no sidebar tab named "${section}"`).toHaveCount(1);
  await tab.click();
  // Asserted rather than trusted, for the reason `the panel is in {string} mode`
  // asserts its mode took: `setChosenSection` is state, and a click that landed on
  // a tab whose handler had not mounted yet leaves the previous pane on screen
  // while the scenario goes on reading it.
  await expect(tab, `"${section}" did not become the selected section`).toHaveAttribute(
    'aria-selected',
    'true',
  );
  await ctx.world.settle();
});

/**
 * The grant absent, which has to be arranged **before** the pane mounts.
 *
 * `PermissionsPane` reads `permissions_state` once on mount and then every
 * `POLL_MS` = 2000 (`src/surfaces/settings/PermissionsPane.tsx:62`, applied
 * `:104-108`). Flipping the flag after the pane is already up would leave the
 * scenario waiting on a poll, which is a sleep by another name — the one thing
 * `World.settle()` exists to avoid. So this step is written to be used between
 * `the settings surface is open` and `I open the "Permissions" section of
 * Settings`: the pane is not mounted until the sidebar click, so its first read
 * sees the arranged answer and no wall-clock wait is involved.
 */
step('the Accessibility grant is absent in the harness', async (ctx) => {
  await callMockSetter(ctx, '__setAccessibilityGranted', false);
});

step(
  'the keyboard layout in force is {string}, which has no key that types v',
  async (ctx, layout) => {
    // The layout name reaches the screen verbatim — `pasteRowNote`'s `layoutHasNoV`
    // arm interpolates it (`src/surfaces/settings/PermissionsPane.tsx:341`) — so the
    // scenarios below assert on the string this step passed in rather than on a
    // literal of their own. `Turkmen` is the real layout that ships with macOS and
    // whose alphabet has no `v`; the mock's own comment says so (`src/ipc/mock.ts:196-197`).
    await callMockSetter(ctx, '__setLayoutWithoutV', layout!);
  },
);

/**
 * A count over an arbitrary selector, which the three `is in the document` /
 * `is absent from the document` steps above cannot express.
 *
 * It exists because `DIBS-407` criteria 1 and 3 are counts — *"exactly 4 permission
 * rows … and not 3"* — and because `toHaveCount` **auto-retries** where
 * `reads exactly` does not. That second property is why every Permissions scenario
 * below opens with this step rather than going straight to a row: the pane renders
 * three rows before `permissions_state` answers and four after
 * (`src/surfaces/settings/PermissionsPane.tsx:205`), so `:nth-child(3)` resolves to
 * exactly one element in **both** states and to a *different row* in each. A
 * positional assertion made before the count has settled is a flake, and
 * `features/README.md` is explicit that a flake here is a missing axis rather than
 * something to retry.
 */
step('{string} matches exactly {int} element{s}', async (ctx, selector, n) => {
  await expect(
    ctx.world.page.locator(selector!),
    `elements matching ${selector}`,
  ).toHaveCount(Number(n));
});

step('{string} is at most {int} characters long', async (ctx, selector, max) => {
  const node = ctx.world.page.locator(selector!);
  await expect(node, `${selector} is not a single element`).toHaveCount(1);
  const text = ((await node.textContent()) ?? '').trim();
  // Both halves, and the second is the one that makes this an assertion. A cap is
  // satisfied by an empty element, so a tooltip that rendered nothing at all would
  // pass "at most 240 characters" — which is precisely the state `DIBS-M54`
  // criterion 3 is about (`tooltip: None`), and precisely the reading that would
  // make its scenario green for the wrong reason.
  expect(
    text.length,
    `${selector} is empty, so a cap on its length asserts nothing`,
  ).toBeGreaterThan(0);
  expect(text.length, `${selector} reads ${JSON.stringify(text)}`).toBeLessThanOrEqual(Number(max));
});

/**
 * `static MODES`' names, read out of Rust by name rather than by line.
 *
 * `World.sourceConstant` only matches `const NAME = <digits>`, and this is a
 * `static` slice of tuples. Read by name for §11.16's reason and because the line
 * is already wrong in two documents: `static MODES` is declared at
 * `src-tauri/src/store/search.rs:188` with its four names at `:189-192` at app
 * `fc0acf3`, while `DIBS-M54` and `DIBS-M29` both cite `:187-192` and `:188-191` — a
 * one-line shift that still resolves to real, on-topic lines. A step that cited a
 * line would inherit that.
 *
 * The count is **derived, never written**: the step's phrasing names no number, so
 * a fifth mode landing in `MODES` makes every scenario using it require the fifth
 * name in the tooltip too. That is `DIBS-M29` criterion 2's own argument — *"adding
 * a fifth mode cannot leave the advice two-thirds true"* — applied to the sentence
 * a user reads instead of to the error message.
 */
function declaredModes(): readonly string[] {
  const source = 'src-tauri/src/store/search.rs';
  const text = readFileSync(path.join(REPO_ROOT, source), 'utf8');
  const block = /static\s+MODES\s*:[^=]*=\s*&\[([\s\S]*?)\];/.exec(text);
  if (block === null) throw new Error(`no \`static MODES: &[...]\` declaration in ${source}`);
  const names = [...block[1]!.matchAll(/\(\s*"([^"]+)"\s*,/g)].map((found) => found[1]!);
  if (names.length < 2) {
    throw new Error(
      `\`static MODES\` in ${source} names ${names.length} mode(s), so "the order it declares ` +
        'them in" is not an order and this step would pass vacuously',
    );
  }
  return names;
}

step(
  'the mode names appear in {string} in the order static MODES declares them',
  async (ctx, selector) => {
    const modes = declaredModes();
    const node = ctx.world.page.locator(selector!);
    await expect(node, `${selector} is not a single element`).toHaveCount(1);
    const text = ((await node.textContent()) ?? '').trim();
    const at = modes.map((mode) => text.indexOf(mode));
    expect(
      at.every((index) => index >= 0),
      `${selector} reads ${JSON.stringify(text)}, and src-tauri/src/store/search.rs declares the ` +
        `modes ${JSON.stringify(modes)}. Missing: ${JSON.stringify(modes.filter((_, i) => at[i]! < 0))}`,
    ).toBe(true);
    // Strictly increasing, which is a *sequence* claim and not a set claim. A set
    // claim is satisfied by the four names in any order, and the order is the whole
    // criterion: the chip cycles in `MODES` order, so a tooltip listing them in
    // another order describes a control that behaves differently.
    const ascending = at.every((index, i) => i === 0 || index > at[i - 1]!);
    expect(
      ascending,
      `${JSON.stringify(modes)} appear at character offsets ${JSON.stringify(at)} in ${selector}, ` +
        'which is not strictly increasing, so the text lists them in an order the chip does not ' +
        'cycle in',
    ).toBe(true);
  },
);

// ─────────────────────────────────────────────────────────────────────────────
// A chord pressed by physical position, with the glyph it types decoupled
//
// `page.keyboard.press('Meta+Comma')` cannot carry this scenario, and the reason is
// the same shape as the `fill()` reason recorded above the composition block:
// Playwright derives `key` and `code` together from one keyboard layout table, so a
// press always arrives with the pair a US layout would produce. The whole subject of
// `DIBS-430` criterion 9 is a machine where that pair comes apart — the physical
// `Comma` position typing something other than `,` — so a step that cannot separate
// them is a step that cannot express the premise.
//
// CDP `Input.dispatchKeyEvent` takes `key` and `code` as independent parameters and
// Chromium builds the DOM event from both, which is how a layout is simulated without
// a real HIToolbox. What this is **not**: an input-source switch. Nothing here changes
// the machine's active layout, so a criterion about *switching* sources, about the
// menu-bar indicator, or about `TISCopyCurrentKeyboardInputSource` is untouched and
// still needs the native tier (`40-validation/native-tier.md` §2.3). What it does
// reach is the only behaviour a layout switch was ever going to be used to observe
// here: whether a chord is matched on the key's position or on the glyph it happens
// to produce.
// ─────────────────────────────────────────────────────────────────────────────

/** CDP's modifier bitmask. `Input.dispatchKeyEvent`'s `modifiers` parameter. */
const CDP_MODIFIERS: Record<string, number> = { Alt: 1, Control: 2, Meta: 4, Shift: 8 };

/**
 * `windowsVirtualKeyCode` for the codes these scenarios press.
 *
 * Playwright's own keyboard always sends one, so sending a correct value keeps the
 * dispatched event as close to a real press as this transport allows. An unmapped
 * code gets `0` rather than throwing, because the step's own control is what catches
 * a Chromium that needed one: if the event does not arrive, or arrives with a
 * different `code`, the assertion at the end of the step says so with what the
 * document actually saw.
 */
const VIRTUAL_KEY_CODES: Record<string, number> = { Comma: 188, Period: 190, Slash: 191 };

/** What the physical-key recorder writes. Deliberately not the composition recorder's shape. */
interface PhysicalKeyRecord {
  readonly key: string;
  readonly code: string;
  readonly metaKey: boolean;
  readonly altKey: boolean;
  readonly ctrlKey: boolean;
  readonly shiftKey: boolean;
}

interface PhysicalKeyRecorder {
  seen: PhysicalKeyRecord[];
  installed?: true;
}

/**
 * A second capture-phase `keydown` recorder, and a separate one on purpose.
 *
 * `recordKeys` above writes `{ key, isComposing }`, and
 * `that key reached the document with isComposing {string}` compares its log with
 * `toEqual`, which is exact about object shape. Adding `code` to that recorder would
 * break all four scenarios using that step. So this one has its own window key and
 * its own shape, and the two never see each other's log.
 */
async function recordPhysicalKeys(ctx: StepContext): Promise<void> {
  await ctx.world.page.evaluate(() => {
    const scope = window as unknown as { __dibsPhysicalKeyRecorder?: PhysicalKeyRecorder };
    if (scope.__dibsPhysicalKeyRecorder === undefined) scope.__dibsPhysicalKeyRecorder = { seen: [] };
    const recorder = scope.__dibsPhysicalKeyRecorder;
    recorder.seen = [];
    if (recorder.installed !== true) {
      document.addEventListener(
        'keydown',
        (event) =>
          recorder.seen.push({
            key: event.key,
            code: event.code,
            metaKey: event.metaKey,
            altKey: event.altKey,
            ctrlKey: event.ctrlKey,
            shiftKey: event.shiftKey,
          }),
        true,
      );
      recorder.installed = true;
    }
  });
}

async function physicalKeysRecorded(ctx: StepContext): Promise<PhysicalKeyRecord[]> {
  return ctx.world.page.evaluate(
    () => (window as unknown as { __dibsPhysicalKeyRecorder: PhysicalKeyRecorder }).__dibsPhysicalKeyRecorder.seen,
  );
}

// No comma before `with`, deliberately: the second `{string}` is frequently `","` itself, and a
// phrasing that put a literal comma immediately after it would read as two commas in every scenario
// that presses the comma key and would be mis-transcribed on sight. `compile()` would in fact handle
// it — `[^"]*` cannot cross a quote — but a pattern that is hard to copy correctly is a pattern that
// produces undefined-step collection failures, which is the one failure mode `features/README.md`
// says makes the whole tier lie.
step(
  'I press the physical key {string} on a layout where it types {string} with {string} held',
  async (ctx, code, types, held) => {
    let modifiers = 0;
    const named = held!.split('+').filter((part) => part !== '');
    expect(named.length, `"${held}" names no modifier, so this is not a chord`).toBeGreaterThan(0);
    for (const part of named) {
      const bit = CDP_MODIFIERS[part];
      if (bit === undefined) {
        throw new Error(
          `"${part}" is not a modifier this step knows; expected one or more of ` +
            `${Object.keys(CDP_MODIFIERS).join(', ')} joined by "+"`,
        );
      }
      modifiers |= bit;
    }

    await recordPhysicalKeys(ctx);
    const session = await cdp(ctx);
    const event = {
      code: code!,
      key: types!,
      modifiers,
      windowsVirtualKeyCode: VIRTUAL_KEY_CODES[code!] ?? 0,
    };
    // `rawKeyDown` rather than `keyDown`, which is what Playwright's own keyboard
    // sends whenever a press produces no text — and a chord with a modifier held
    // produces none. `keyDown` with an empty `text` would ask Blink to insert
    // nothing, which is a different event from pressing a key.
    await session.send('Input.dispatchKeyEvent', { type: 'rawKeyDown', ...event });
    await session.send('Input.dispatchKeyEvent', { type: 'keyUp', ...event });

    // The positive control, inside the step rather than beside it.
    //
    // A CDP command Chromium ignored is indistinguishable from an application that
    // declined the chord: nothing opens, nothing moves, and every assertion the
    // scenario goes on to make about an absence is green. So the step proves the
    // event arrived, with the `code` and the `key` it was asked for and with the
    // modifiers it named, before it returns. The whole record is compared rather
    // than the fields of interest, because a normalised `key` or a swallowed
    // modifier is exactly the kind of transport difference that would make the
    // scenario a measurement of this harness instead of of the app.
    const seen = await physicalKeysRecorded(ctx);
    expect(
      seen,
      'Input.dispatchKeyEvent did not put the key it was given in front of the document, so ' +
        'nothing after this step is evidence about how the app matches a chord. Asked for ' +
        `code ${JSON.stringify(code)}, key ${JSON.stringify(types)}, modifiers ${JSON.stringify(named)}.`,
    ).toEqual([
      {
        key: types!,
        code: code!,
        metaKey: named.includes('Meta'),
        altKey: named.includes('Alt'),
        ctrlKey: named.includes('Control'),
        shiftKey: named.includes('Shift'),
      },
    ]);
    await ctx.world.settle();
  },
);

// ─────────────────────────────────────────────────────────────────────────────
// Ask, 0.3.0: Apple's on-device model and ⌘↵ ask-or-attach (DIBS-140, DIBS-157)
//
// The states are reached through `src/ipc/mock.ts`'s own setters, as the Permissions steps reach
// theirs (`callMockSetter`): `__setOnDeviceState` does what Rust does when the model's state moves
// — and, for `available`, turns Ask on with Apple chosen unless the user switched it off — and
// announces it, so a screen already up redraws. The wire steps read the app's own recorder, which
// the Ask dev backend writes to as well (`__recordDevCall`): without that a "no `ask_send`" claim
// in `dev:web` was true by construction, because the dev backend answered `ask_send` unseen.
// ─────────────────────────────────────────────────────────────────────────────

/** The states `__setOnDeviceState` takes — `MockOnDeviceState` in `src/ipc/mock.ts`. */
const ON_DEVICE_STATES = ['available', 'appleIntelligenceOff', 'downloading', 'deviceNotEligible', 'osTooOld'];

step('the on-device model is {string} in the harness', async (ctx, state) => {
  expect(ON_DEVICE_STATES, `"${state}" is not a state src/ipc/mock.ts's __setOnDeviceState takes`).toContain(state);
  await callMockSetter(ctx, '__setOnDeviceState', state);
  await ctx.world.settle();
});

step('Ask AI is switched on in the harness', async (ctx) => {
  // Through the app's own `set_setting`, so `settings:changed` reaches the page as Rust's does
  // and the settings store and the hub both follow it — not a write behind their backs.
  await ctx.world.bridge();
  await ctx.world.page.evaluate(async () => {
    const mod = (
      window as unknown as {
        __tier1Mock: { mockInvoke: (cmd: string, args: Record<string, unknown>) => Promise<unknown> };
      }
    ).__tier1Mock;
    await mod.mockInvoke('set_setting', { key: 'ai.enabled', value: true });
  });
  await ctx.world.settle();
});

step('I press {string} in the panel', async (ctx, chord) => {
  await ctx.world.page.keyboard.press(playwrightChord(chord!));
  await ctx.world.settle();
});

step('I click the button that reads {string}', async (ctx, text) => {
  // By its words, for a button that has no `aria-label` of its own — which most do not.
  const button = ctx.world.page.getByRole('button', { name: text!, exact: true });
  await expect(button, `no single button reads "${text}"`).toHaveCount(1);
  await button.click();
  await ctx.world.settle();
});

step('no {string} call was recorded since the recorder was cleared', async (ctx, cmd) => {
  // Vacuous on its own — a recorder that saw nothing would pass it — so every scenario using it
  // also asserts a positive count of the same command later (DIBS-157's ↵ step).
  await ctx.world.settle();
  const seen = await ctx.world.callsSinceMark(cmd!);
  expect(seen.map((call) => call.args), `${cmd} calls since the recorder was cleared`).toEqual([]);
});

step('exactly {int} {string} call{s} recorded since the recorder was cleared', async (ctx, n, cmd) => {
  await ctx.world.settle();
  const seen = await ctx.world.callsSinceMark(cmd!);
  expect(seen.length, `${cmd} calls since the recorder was cleared`).toBe(Number(n));
});

step("the last {string} call's last message contains {string}", async (ctx, cmd, text) => {
  const seen = await ctx.world.callsSinceMark(cmd!);
  const last = seen.at(-1);
  expect(last, `no ${cmd} call since the recorder was cleared`).toBeDefined();
  const messages = (last!.args['messages'] ?? []) as { content?: unknown }[];
  expect(String(messages.at(-1)?.content ?? ''), `the last message the last ${cmd} carried`).toContain(text!);
});

step('the last {string} call carries {string} = {string}', async (ctx, cmd, key, value) => {
  const seen = await ctx.world.callsSinceMark(cmd!);
  expect(seen.length, `no ${cmd} call since the recorder was cleared`).toBeGreaterThan(0);
  expect(String(seen.at(-1)!.args[key!]), `${cmd}'s ${key}`).toBe(value);
});

// ─────────────────────────────────────────────────────────────────────────────
// Two phrasings the harness knows and will not run
//
// Both want `40-validation/fixture-contract.md` §6.11's per-command injector, which
// is a declared proposal and not code: `rg -o '__failCommand' src/ipc/mock.ts`
// returns nothing and exits 1, against a positive control of
// `rg -c '__setAccessibilityGranted'` over the same file returning 2. §3's own table
// calls this *"the largest gap"* — no arm of the mock can be made to fail or to
// stall on demand. Both measured at app `fc0acf3`.
//
// Registered rather than left undefined so that the scenarios needing them are
// *skipped with a reason* instead of failing the whole file at collection time
// (`features/_support/runner.ts:88-94`), and so that nobody writes a passing stub for
// either. The two are separate phrasings because they ask for two different things
// and §6.11 only declares one of them: failing a command is §6.11 as written;
// leaving one unanswered is a second mode that nothing declares yet.
// ─────────────────────────────────────────────────────────────────────────────

blocked(
  'the harness fails every {string} call with {string}',
  'needs 40-validation/fixture-contract.md §6.11\'s __failCommand, which is a declared proposal ' +
    "and not code — no arm of src/ipc/mock.ts can be made to fail on demand (§3's table calls " +
    'this the largest gap in it). Measured at app fc0acf3: `rg -o \'__failCommand\' ' +
    'src/ipc/mock.ts` returns nothing and exits 1, against 2 for ' +
    '`rg -c \'__setAccessibilityGranted\'` over the same file.',
);

blocked(
  'the harness leaves every {string} call unanswered',
  'needs a never-resolving mode on 40-validation/fixture-contract.md §6.11\'s __failCommand. ' +
    '§6.11 declares FAILURE and not DELAY, so this phrasing waits on a second mode that nothing ' +
    'in the fixture contract declares yet — reported to the orchestrator rather than invented ' +
    'here, because fixture-contract.md is a shared file. Without it the one RowState a browser ' +
    'cannot reach is `unknown`, whose label is `Checking…` ' +
    '(src/surfaces/settings/PermissionsPane.tsx:302).',
);

// ─────────────────────────────────────────────────────────────────────────────
// Files from the field — `~`, `/`, places and file verbs (`src-tauri/src/files/`, the harness's
// file system in `src/ipc/mockFiles.ts`). [DIBS-M91]
// ─────────────────────────────────────────────────────────────────────────────

/** The titles of the rows under the field's "Files" heading, in order. */
async function fileRowTitles(ctx: StepContext): Promise<string[]> {
  const rows = ctx.world.page.locator('[role="group"][aria-label="Files"] [role="option"] .dibs-hub-commandtitle');
  return (await rows.allTextContents()).map((t) => t.trim());
}

/** `"a", "b" and "c"` → `['a', 'b', 'c']` — the quoted names of a `{rest}`. */
function quotedList(rest: string): string[] {
  return [...rest.matchAll(/"([^"]*)"/gu)].map((m) => m[1]!);
}

step('the file rows have arrived', async (ctx) => {
  await expect(
    ctx.world.page.locator('[role="group"][aria-label="Files"]'),
    'no "Files" group: the field did not route to files, or files_search answered nothing',
  ).toBeVisible();
  await ctx.world.settle();
});

step('the file rows begin with {rest}', async (ctx, rest) => {
  const want = quotedList(rest!);
  expect(want.length, 'name at least one row').toBeGreaterThan(0);
  await expect.poll(async () => (await fileRowTitles(ctx)).slice(0, want.length)).toEqual(want);
});

step('I press {string}', async (ctx, key) => {
  await ctx.world.page.keyboard.press(key!);
  await ctx.world.settle();
});

step('the field labelled {string} holds {string}', async (ctx, label, value) => {
  await expect(ctx.world.field(label!)).toHaveValue(value!);
});

step('the listbox labelled {string} has an option containing {string}', async (ctx, label, text) => {
  await expect(ctx.world.options(label!).filter({ hasText: text! }).first()).toBeVisible();
});

step('the listbox labelled {string} has no option containing {string}', async (ctx, label, text) => {
  await expect(ctx.world.options(label!).filter({ hasText: text! })).toHaveCount(0);
});

step('a dialog named {string} is open', async (ctx, name) => {
  await expect(ctx.world.page.getByRole('dialog', { name: name! })).toBeVisible();
});

step('{string} contains the status {string}', async (ctx, selector, text) => {
  await expect(ctx.world.page.locator(selector!).filter({ hasText: text! }).first()).toBeVisible();
});

/** `op.into` → the value at that dotted path of a call's arguments. */
function argAt(args: Record<string, unknown>, path: string): unknown {
  return path.split('.').reduce<unknown>((at, key) => (at as Record<string, unknown> | undefined)?.[key], args);
}

step('no {string} call carries {string} {string}', async (ctx, cmd, path, value) => {
  const calls = await ctx.world.calls(cmd!);
  const hits = calls.filter((call) => argAt(call.args as Record<string, unknown>, path!) === value);
  expect(hits, `${cmd} calls with ${path} = ${value}`).toHaveLength(0);
});

step('the last {string} call carries {string} {string}', async (ctx, cmd, path, value) => {
  await expect
    .poll(async () => {
      const calls = await ctx.world.calls(cmd!);
      const last = calls[calls.length - 1];
      return last === undefined ? undefined : argAt(last.args as Record<string, unknown>, path!);
    }, `the last ${cmd} call's ${path}`)
    .toBe(value);
});

step('a {string} call carries {string} {string}', async (ctx, cmd, path, value) => {
  await expect
    .poll(async () => (await ctx.world.calls(cmd!)).some((call) => argAt(call.args as Record<string, unknown>, path!) === value), `a ${cmd} call with ${path} = ${value}`)
    .toBe(true);
});

// ─────────────────────────────────────────────────────────────────────────────
// HUNT-b: rapid transitions, held keys and layered Escape in a real browser.
// ─────────────────────────────────────────────────────────────────────────────

step('I dispatch the mode chords {string} in one browser task', async (ctx, raw) => {
  const chords = raw!.split(',').map((chord) => chord.trim());
  expect(chords.length, 'the rapid mode sequence needs more than one transition').toBeGreaterThan(1);
  await ctx.world.page.evaluate((sequence) => {
    for (const chord of sequence) {
      const found = /^Meta\+Digit([1-5])$/.exec(chord);
      if (found === null) throw new Error(`unsupported mode chord ${chord}`);
      const init: KeyboardEventInit = {
        key: found[1],
        code: `Digit${found[1]}`,
        metaKey: true,
        bubbles: true,
        cancelable: true,
      };
      document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', init));
      document.activeElement?.dispatchEvent(new KeyboardEvent('keyup', init));
    }
  }, chords);
  await ctx.world.settle();
});

step('I hold {string} through {int} repeated keydowns', async (ctx, key, repeats) => {
  await ctx.world.page.keyboard.down(key!);
  await ctx.world.page.evaluate(
    ({ held, count }) => {
      for (let index = 0; index < count; index += 1) {
        document.activeElement?.dispatchEvent(
          new KeyboardEvent('keydown', {
            key: held,
            code: held,
            repeat: true,
            bubbles: true,
            cancelable: true,
          }),
        );
      }
    },
    { held: key!, count: Number(repeats) },
  );
  await ctx.world.page.keyboard.up(key!);
  await ctx.world.settle();
});

step('I press {string} without waiting for another transition', async (ctx, key) => {
  await ctx.world.page.keyboard.press(key!);
  await ctx.world.settle();
});

step('exactly {int} {string} call{s} were recorded', async (ctx, n, cmd) => {
  const calls = await ctx.world.callsSinceMark(cmd!);
  expect(calls.length, `${cmd} calls since the recorder was cleared`).toBe(Number(n));
});

step('I dispatch two fresh Enter keydowns in one browser task', async (ctx) => {
  await ctx.world.page.evaluate(() => {
    const target = document.activeElement;
    if (target === null) throw new Error('nothing owns focus for the Enter keydowns');
    const init: KeyboardEventInit = { key: 'Enter', code: 'Enter', bubbles: true, cancelable: true };
    target.dispatchEvent(new KeyboardEvent('keydown', init));
    target.dispatchEvent(new KeyboardEvent('keyup', init));
    target.dispatchEvent(new KeyboardEvent('keydown', init));
    target.dispatchEvent(new KeyboardEvent('keyup', init));
  });
  await ctx.world.settle();
});
