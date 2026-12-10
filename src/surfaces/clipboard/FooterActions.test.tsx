/**
 * The footer's width, and the honest limit of what a unit test can say about it.
 *
 * The user reported this, having run the app:
 *
 * > *"in the bottom bar, the 'status tray' has so many options with their shortcut keys
 * > that they overflow the width of the modal... this is not good."*
 *
 * **The first thing to get right is which strip they meant, because the two look like one
 * band and only one of them overflows.** The bottom of the panel is two rows:
 *
 * - `.dibs-hub-actionbar` — this component. Four buttons, *no* chords on screen (⌘, and ⌘Q are
 *   in `title` and `aria-keyshortcuts` only). Measured in Chromium against the shipped
 *   stylesheet at the **narrowest width the window can be dragged to**, it uses **229px of
 *   a 402px content box** at the default text size and **297.3px** at the largest one.
 *   **It does not overflow and cannot, as written** — but the margin is 105px, not the
 *   193.5px an earlier pass recorded, because that pass measured at a font size this route
 *   never uses. See the budget block below.
 * - `.dibs-hub-hints` — the counts-and-hints strip above it, rendered inline by
 *   `ClipboardSurface` once per scope. On the `all` scope, which is the one the panel opens
 *   in, it draws **up to nine** hints, each of which *is* "an option with its shortcut
 *   key". At 860 × 800 with five row kinds counted it needed **707px and had 486px**: the
 *   row ended `⌥⌫ d`, cut mid-word at the panel edge, with a ninth hint gone unannounced.
 *
 * So the defect is in the hints strip and the fix is in `clipboard.css` (this lease), while
 * the *markup* is `ClipboardSurface`'s (not this lease). That split is why this file asserts
 * two different kinds of thing, and why it says plainly which of them is weak.
 *
 * ## The second axis, which an earlier pass of this file did not have
 *
 * **Width is not the only variable, and the other one is a setting the user is invited to
 * change.** `ClipboardSurface` puts `textSizeStyle(settings.int('appearance.textSize'))`
 * inline on `.dibs-root.dibs-hub-root`, and `textMetrics` derives `--dibs-text-sm` from it as
 * `max(10, textSize - 2)`. `appearance.textSize` is `Int { min: 11, max: 22 }` with default
 * **15**, so `--dibs-text-sm` is **13px as shipped** and 10–20px across the range — never the
 * `11px` fallback in `tokens.css`, which is what a bare harness renders and what every
 * figure in the first version of this file was measured at. The footer's required width
 * varies about **1.9×** over that range. Hence every budget below is stated as a model over
 * `--dibs-text-sm` and evaluated at the **worst** selectable size, and the range is imported
 * from `textMetrics` rather than retyped.
 *
 * ## What no test in this file can do
 *
 * **jsdom performs no layout and resolves no media query.** `getBoundingClientRect` is all
 * zeroes here, `getComputedStyle` returns the inline style and nothing cascaded, and
 * `clipboard.css` is never parsed. A test here that claimed "the footer fits" would be
 * asserting zero against zero. The only honest unit assertions are:
 *
 * 1. **A count and a character budget**, against a pixel budget measured elsewhere and
 *    written down here with the measurement that produced it.
 * 2. **That the stylesheet still declares the mechanism**, read as text with comments
 *    stripped and scoped to the rule that must carry it — so that moving a declaration
 *    into a media query, or into a comment, does not satisfy it. A relocation is not a
 *    repair.
 *
 * 3. **That a value which has to follow a setting is still an expression** rather than a
 *    pixel count. This file cannot measure the keycap, but it can say that the row height
 *    is derived from `--dibs-text-sm` — which is the thing a literal got wrong.
 *
 * **None of those sees the bug.** What sees the bug is a browser-tier capture that sets a
 * viewport **and `appearance.textSize`** and reads `scrollHeight` against `clientHeight` on
 * `.dibs-hub-hints` plus every `kbd` rect against its box; a capture that varied only the
 * viewport would have gone green over a keycap still being shaved at the default setting.
 * It cannot be created from this lease and is reported with its exact assertions and its
 * three text sizes. Everything below is a guard against the fix being undone, not evidence
 * that it works.
 */
import { render, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';

// The bar reads `app_info` for the build stamp, so this file now needs the IPC double
// — the same one `appIpc.test.ts` and `ClipboardSurface.test.tsx` use, rather than a
// fourth hand-rolled `vi.fn()`.
vi.mock('../../ipc/client', () => import('./testing'));

import { FooterActions } from './FooterActions';
import { fake, resetFake } from './testing';
import {
  DEFAULT_TEXT_SIZE,
  MAX_TEXT_SIZE,
  MIN_TEXT_SIZE,
  textMetrics,
} from './textMetrics';
import tauriConf from '../../../src-tauri/tauri.conf.json';

// ───────────────────────────────────────────────────────────────────────────
// The stylesheet, read as text.

/*
 * Reading the stylesheet needed four attempts, and the three that failed are worth
 * recording because each fails in a way that looks like something else.
 *
 * 1. `readFileSync(new URL('./clipboard.css', import.meta.url))` — **throws.** Vite
 *    rewrites `import.meta.url` to an `http:` URL inside the transformed module, and
 *    `readFileSync` rejects the scheme.
 * 2. `import css from './clipboard.css?raw'` — **returns the empty string, silently.**
 *    Vitest's default `css: false` short-circuits CSS modules before the `?raw` query is
 *    honoured, so every assertion over the text passes vacuously against `''`. Measured:
 *    `.length` is 0. This is the dangerous one — a green suite over nothing.
 * 3. Plain `import { readFileSync } from 'node:fs'` — **runs, and fails `typecheck`.**
 *    `tsconfig.json` sets `types` to a two-entry allowlist with no `@types/node`, so
 *    `node:fs`, `node:path` and `process` are all unresolved names.
 *
 * Hence what is below. The specifier is typed `string` so TypeScript treats the import as
 * dynamic rather than resolving `node:fs`, and `process` is declared locally — an ambient
 * declaration, erased at compile time, satisfied by the global at run time.
 *
 * **The clean fix is one line and is not in this lease:** either `@types/node` in
 * `package.json` plus `"node"` in `tsconfig.json`'s `types`, or `css: true` in
 * `vitest.config.ts` so route 2 works. Reported.
 */
declare const process: { cwd(): string };
const NODE_FS: string = 'node:fs';
const { readFileSync } = (await import(NODE_FS)) as {
  readFileSync(path: string, encoding: string): string;
};

const CSS_SOURCE = readFileSync(`${process.cwd()}/src/surfaces/clipboard/clipboard.css`, 'utf8');

/*
 * And a positive control on the read itself, because every assertion in the second
 * `describe` below is over this string: if the read quietly returned `''` — route 2's
 * failure — those assertions would all still run and all still be about nothing.
 */
if (CSS_SOURCE.length < 10_000 || !CSS_SOURCE.includes('.dibs-hub-actionbar')) {
  throw new Error(
    `clipboard.css did not read: ${CSS_SOURCE.length} bytes. Every CSS assertion below ` +
      `would otherwise pass vacuously.`,
  );
}

/**
 * Comments stripped **first**, and this is not tidiness.
 *
 * The fix's own comment block quotes the declarations it is explaining — it contains the
 * literal text `flex-wrap: wrap`. A plain `includes()` over the file would therefore pass
 * against a stylesheet whose rules had all been deleted and whose prose survived. Prose
 * that matches the assertion is the oldest false green there is.
 */
const CSS = CSS_SOURCE.replace(/\/\*[\s\S]*?\*\//g, '');

/**
 * The declaration block of a rule whose selector list is exactly `selector`, at the top
 * level of the sheet.
 *
 * Top level matters: `.dibs-hub-hint[data-optional]` appears twice in this stylesheet — once as
 * a priority rule that applies at every width, and once inside `@media (max-width: 520px)`
 * where it hides those hints outright. They are different claims and a test that cannot
 * tell them apart is testing nothing. So the walk tracks brace depth and only matches
 * selectors found at depth 0, and `inMedia` is the separate accessor for the other one.
 */
function topLevelRule(selector: string): string | null {
  let depth = 0;
  let i = 0;
  let selectorStart = 0;
  while (i < CSS.length) {
    const ch = CSS[i];
    if (ch === '{') {
      if (depth === 0 && CSS.slice(selectorStart, i).trim() === selector) {
        // Collect to the matching close brace.
        let j = i + 1;
        let inner = 1;
        while (j < CSS.length && inner > 0) {
          if (CSS[j] === '{') inner += 1;
          if (CSS[j] === '}') inner -= 1;
          j += 1;
        }
        return CSS.slice(i + 1, j - 1);
      }
      depth += 1;
    } else if (ch === '}') {
      depth -= 1;
      selectorStart = i + 1;
    } else if (ch === ';' && depth === 0) {
      selectorStart = i + 1;
    }
    i += 1;
  }
  return null;
}

/** The body of an at-rule whose prelude contains `needle`. */
function atRule(needle: string): string | null {
  const at = CSS.indexOf(`@media`);
  let from = at;
  while (from !== -1) {
    const open = CSS.indexOf('{', from);
    if (open === -1) return null;
    if (CSS.slice(from, open).includes(needle)) {
      let j = open + 1;
      let inner = 1;
      while (j < CSS.length && inner > 0) {
        if (CSS[j] === '{') inner += 1;
        if (CSS[j] === '}') inner -= 1;
        j += 1;
      }
      return CSS.slice(open + 1, j - 1);
    }
    from = CSS.indexOf('@media', open);
  }
  return null;
}

function declarations(block: string | null): string[] {
  if (block === null) return [];
  return block
    .split(';')
    .map((d) => d.trim().replace(/\s+/g, ' '))
    .filter((d) => d.length > 0);
}

// ───────────────────────────────────────────────────────────────────────────
// The window the budget is measured against, read rather than written down.

/**
 * Imported, not transcribed. `resolveJsonModule` is already on, so the window the budget
 * below is measured against is read from the file that defines it — a budget calibrated
 * against a width somebody retyped is a budget that silently stops matching the window.
 */
const PANEL = tauriConf.app.windows.find((w) => w.label === 'clipboard')!;

// ───────────────────────────────────────────────────────────────────────────
// The text size the budget is evaluated at, also read rather than written down.

/** `.dibs-hub-actionbar`'s content box at `minWidth`, measured. Does not move with the font. */
const FLOOR_CONTENT_PX = 402;
/** `2 × --dibs-pad-sm` on `.dibs-hub-fabtn`. Does not move with the font. */
const BUTTON_FIXED_PX = 16;
/** `--dibs-pad-xs`, the gap between two buttons. Does not move with the font. */
const BUTTON_GAP_PX = 4;
/**
 * Measured px per label character at `--dibs-text-sm: 20px`, which is what
 * `textMetrics(MAX_TEXT_SIZE).small` is. The only term in the model that scales.
 */
const PX_PER_CHAR_AT_MAX = 9.62;

/** The model, evaluated at the worst selectable text size. */
function labelCeiling(buttons: number): number {
  const fixed = buttons * BUTTON_FIXED_PX + (buttons - 1) * BUTTON_GAP_PX;
  return Math.floor((FLOOR_CONTENT_PX - fixed) / PX_PER_CHAR_AT_MAX);
}

// ───────────────────────────────────────────────────────────────────────────

beforeEach(() => {
  resetFake();
});

/**
 * The bar, after its one `app_info` round trip has settled.
 *
 * `async` because the bar now fetches: a synchronous render would leave a `setState`
 * landing outside `act`, and — worse for the budget tests below — would count the
 * labels of a bar that has not drawn its build stamp yet.
 */
async function renderBar(): Promise<HTMLElement> {
  render(
    <FooterActions
      onPreferences={() => {}}
      onAbout={() => {}}
      onClear={() => {}}
      onQuit={() => {}}
      onLeave={() => {}}
      preferencesAcceleratorLabel="⌘,"
      quitAcceleratorLabel="⌘Q"
    />,
  );
  const bar = screen.getByRole('toolbar', { name: 'Dibs actions' });
  await waitFor(() => expect(bar.querySelector('.dibs-hub-build')).not.toBeNull());
  return bar;
}

/**
 * The bar's own budget, as a model over `--dibs-text-sm` and evaluated at the worst size.
 *
 * Measured in Chromium at `deviceScaleFactor: 1` against `tokens.css` + `clipboard.css`
 * with this component's exact markup, at viewport **420** (the window's floor), with
 * `textSizeStyle`'s custom properties applied as `ClipboardSurface` applies them:
 *
 * | `appearance.textSize` | `--dibs-text-sm` | the four buttons + 3 gaps | px per label character |
 * |---|---|---|---|
 * | 11 | 10px | 197.7px | 5.29 |
 * | 13 | 11px | 208.5px | 5.76 |
 * | **15** (default) | **13px** | **229px** | **6.65** |
 * | 18 | 16px | 259.3px | 7.97 |
 * | **22** (maximum) | **20px** | **297.3px** | **9.62** |
 *
 * `.dibs-hub-actionbar`'s content box is **402px** at the floor (418 inside `.dibs-root`'s
 * hairline, less `0 8px` padding) and does not move with the text size. The fixed cost of a
 * button is **16px** (2 × `--dibs-pad-sm`) and the gap between two is **4px**
 * (`--dibs-pad-xs`), neither of which moves either. So the model is
 *
 *     16n + 4(n − 1) + (px per character) × c  ≤  402
 *
 * and the only term that moves is the one that scales with the font. Checked against the
 * measurement: 16 × 4 + 4 × 3 + 9.62 × 23 = **297.3px**, which is the measured figure to the
 * tenth of a pixel, so the constants are the measurement rather than a story about it.
 *
 * **Evaluated at the maximum size, the ceiling is 33 characters over four buttons, not the
 * 57 an earlier pass derived** — that figure came from the 5.76 row, i.e. from
 * `--dibs-text-sm: 11px`, which this route never has. 40 characters, which this file used to
 * allow, needs **460.8px of a 402px box** and would have overflowed the bar while the test
 * stayed green: a budget guard calibrated against a font size the app does not use is a
 * guard that fires after the damage.
 */
describe('the footer action bar fits the narrowest window the app has', () => {
  it('is measured against the window as configured, not against a number typed here', () => {
    // If the floor moves, the budget below was calibrated against a width that no longer
    // exists and has to be re-measured rather than re-reasoned. 420, not the 450 that
    // three comments in `clipboard.css` still assumed before this round.
    expect(PANEL.minWidth).toBe(420);
    expect(PANEL.width).toBe(860);
  });

  it('is measured against the worst text size the setting allows, not the CSS fallback', () => {
    // The other axis, and the one whose absence made every figure in the first pass of this
    // file wrong. `--dibs-text-sm` on this route is whatever `textMetrics` derives from
    // `appearance.textSize`; `tokens.css`'s 11px is only what a bare harness renders.
    //
    // Asserted here so that `PX_PER_CHAR_AT_MAX` above cannot quietly stop being the
    // worst case: if the schema's range widens, or the `small` derivation changes, this
    // fails and the constant has to be re-measured rather than re-reasoned.
    expect(textMetrics(DEFAULT_TEXT_SIZE).small).toBe(13);
    expect(textMetrics(MAX_TEXT_SIZE).small).toBe(20);
    expect(textMetrics(MIN_TEXT_SIZE).small).toBe(10);

    // And that it is genuinely a range — a single-valued "setting" would make a fixed pixel
    // budget defensible, and it is not one.
    const sizes = new Set<number>();
    for (let t = MIN_TEXT_SIZE; t <= MAX_TEXT_SIZE; t += 1) sizes.add(textMetrics(t).small);
    expect(sizes.size).toBeGreaterThan(1);
  });

  it('draws exactly four controls', async () => {
    const bar = await renderBar();
    const buttons = [...bar.querySelectorAll('button')];

    // Four is a published figure, not an implementation detail: it is the footer
    // toolbar's entry in the resting-surface chrome set. A fifth button is still permitted
    // by the pixel model — but by 31 characters over five at the largest text size, not by
    // the ~53 the 11px reading suggested — and is *not* permitted silently: this assertion
    // is the thing that makes it a decision. If a `Shortcuts` button is the right answer to
    // hint discoverability, change this number and say so.
    expect(buttons).toHaveLength(4);
    expect(labelCeiling(5)).toBe(31);
  });

  it('spends no more label than the bar can draw at the largest text size', async () => {
    const bar = await renderBar();
    const labels = [...bar.querySelectorAll('button')].map((b) => (b.textContent ?? '').trim());
    const spent = labels.join('').length;

    // 23 today against a ceiling of 33 — the model evaluated at `--dibs-text-sm: 20px`, which
    // is what a user who raises `appearance.textSize` to its maximum gets. The previous
    // ceiling here was a flat 40, taken from the 11px reading; 40 characters needs 460.8px
    // of a 402px box at 20px, so that guard would have gone green over the exact overflow
    // it exists to prevent. The ceiling is computed rather than typed so it cannot drift
    // from the model, and the model is checked against the measurement below.
    expect(labelCeiling(4)).toBe(33);
    expect(spent).toBeLessThanOrEqual(labelCeiling(4));
    expect(spent).toBe(23);

    // The model reproduces the measured worst case to the tenth of a pixel. If this fails,
    // one of the four constants is no longer the thing it is named after.
    const fixed = 4 * BUTTON_FIXED_PX + 3 * BUTTON_GAP_PX;
    const predicted = fixed + PX_PER_CHAR_AT_MAX * spent;
    expect(predicted).toBeCloseTo(297.3, 1);
    expect(predicted).toBeLessThan(FLOOR_CONTENT_PX);

    // And the old ceiling kept as a negative assertion, so the number that was wrong cannot
    // come back as a plausible-looking round figure: 40 characters is 460.8px of a 402px
    // box at the largest text size. This line is the control for the one above.
    expect(fixed + PX_PER_CHAR_AT_MAX * 40).toBeGreaterThan(FLOOR_CONTENT_PX);
  });

  it('keeps every button on one line', () => {
    // `white-space: nowrap` on `.dibs-hub-fabtn`, because the bar's height is declared
    // (`--dibs-hub-actionbar-h`) and the toast is positioned off it: a wrapped label would be
    // clipped by a box that cannot grow, which is the hints row's bug one rule over.
    expect(declarations(topLevelRule('.dibs-hub-fabtn'))).toContain('white-space: nowrap');
  });
});

/**
 * The build stamp: what it says, and that adding it cannot overflow the bar.
 *
 * The user rebuilt twice and said *"i dont see the new version running"*. The bar is
 * where that question gets answered without opening anything, so the stamp lives here
 * — and the budget above is the reason it needs its own tests rather than just being
 * added: four buttons already spend **297.3px of a 402px content box** at the window's
 * floor width and the largest selectable text size, so a thirty-character stamp does
 * **not** fit there and must not try.
 *
 * What makes that safe is a relationship between two rules, which is why both are
 * asserted: the buttons are `flex: 0 0 auto` and the stamp is `flex: 0 1 auto` with
 * `min-width: 0`, so the stamp is the only item in the bar that can give way. Drop
 * `min-width: 0` and the guarantee is silently gone — a flex item's automatic minimum
 * size is its content, so `flex-shrink` alone cannot take a `nowrap` line below its
 * text width and the bar overflows exactly as it would have without any of this.
 *
 * **jsdom still performs no layout**, so none of this measures a pixel. What it does
 * is hold the mechanism and the arithmetic that says the mechanism is needed.
 */
describe('the build stamp in the footer', () => {
  it('shows the identity the backend composed, verbatim', async () => {
    const bar = await renderBar();
    const stamp = within(bar).getByText(fake.appInfo.buildLabel);

    // Verbatim, and that word is the assertion: the label is composed in
    // `ipc::commands::build_label` and this component formats nothing. A test that
    // rebuilt the expected string from parts here would pass against a renderer that
    // had invented a second format — the defect this project finds most often.
    expect(stamp).toHaveTextContent('build 00007 · abc1234 · uncommitted');
    expect(stamp.className).toBe('dibs-hub-build');
  });

  it('puts the build time in the title, where the bar has no room for it', async () => {
    const bar = await renderBar();
    const stamp = within(bar).getByText(fake.appInfo.buildLabel);

    // The long form is About's format, reached through the same function, so the two
    // cannot drift. And the space before `built` is asserted because JSX strips a
    // newline between an expression and the text after it — the mechanism that shipped
    // "press ⌘Vyourself" to this user.
    expect(stamp).toHaveAttribute(
      'title',
      'build 00007 · abc1234 · uncommitted · built 2026-09-16 10:00',
    );
  });

  it('is not a control, so the arrow keys and ⇥ cannot land on it', async () => {
    const bar = await renderBar();

    // `step()` walks `querySelectorAll('button')`. A `<span>` is excluded by
    // construction rather than by a filter somebody has to remember to maintain —
    // which is also why the "exactly four controls" assertion above still reads as a
    // statement about controls.
    expect(bar.querySelectorAll('button')).toHaveLength(4);
    expect(bar.querySelector('.dibs-hub-build')!.tagName).toBe('SPAN');
    expect(bar.querySelector('.dibs-hub-build')).not.toHaveAttribute('tabindex');
  });

  it('says a build has no identity differently from a read that failed', async () => {
    // Three states, and collapsing any two is how a version indicator starts lying.
    // `AboutPanel`'s own note demands this one: *"could not read it" has to be
    // distinguishable from "this app has no version"*.
    //
    // Not hypothetical. `src/ipc/mock.ts` — the `dev:web` backend, orchestrator-owned —
    // answers `app_info` without these fields today, so every browser-harness run is
    // this state, and so is any build running against a backend one version behind.
    fake.appInfo = { ...fake.appInfo, buildLabel: '', builtAt: '' };
    const bar = await renderBar();
    const stamp = within(bar).getByText('no build id');

    expect(stamp).toHaveAttribute('title', 'This build carries no build identity.');
    expect(bar).not.toHaveTextContent('build unreadable');
  });

  it('says so, and carries the backend message, when app_info fails', async () => {
    fake.failures.set('app_info', 'the store is locked');
    const bar = await renderBar();
    const stamp = within(bar).getByText('build unreadable');

    expect(stamp).toHaveAttribute(
      'title',
      'Could not read the build identity: the store is locked',
    );
    // And not the other two states. A bar that fell back to "no build id" here would
    // report a true thing about the wrong question.
    expect(bar).not.toHaveTextContent('no build id');
    expect(bar).not.toHaveTextContent('build 00007');
  });

  it('is the only item in the bar that can give way, and can actually reach zero', () => {
    const stamp = declarations(topLevelRule('.dibs-hub-build'));
    const button = declarations(topLevelRule('.dibs-hub-fabtn'));

    // The relationship, both halves. Either one alone is not the guarantee.
    expect(button).toContain('flex: 0 0 auto');
    expect(stamp).toContain('flex: 0 1 auto');

    // `min-width: 0` is the half that is easy to drop and impossible to notice: without
    // it the automatic minimum size of this item is its own text, `flex-shrink` has
    // nothing to shrink into, and the bar overflows at the floor width exactly as it
    // would have with no shrink declared at all.
    expect(stamp).toContain('min-width: 0');

    // And the truncation the shrink implies has to be an ellipsis on one line, not a
    // wrap: `--dibs-hub-actionbar-h` is a declared height, so a second line is clipped by a
    // box that cannot grow.
    expect(stamp).toContain('overflow: hidden');
    expect(stamp).toContain('text-overflow: ellipsis');
    expect(stamp).toContain('white-space: nowrap');
    expect(stamp.some((d) => /^display:\s*none$/.test(d))).toBe(false);
  });

  it('would not fit at the floor width, which is why shrinking is the mechanism', () => {
    // The arithmetic that makes the rule above necessary rather than decorative, in the
    // same model as the budget above — and the first draft of this test got it wrong by
    // leaving out the term that is 70% of the total, which is why the figure is derived
    // here rather than typed: the four buttons cost their fixed padding, the three gaps
    // *between* them, **and their 23 characters of label**, and a fifth flex item adds a
    // fourth gap.
    const buttonsAndTheirGaps = 4 * BUTTON_FIXED_PX + 3 * BUTTON_GAP_PX + PX_PER_CHAR_AT_MAX * 23;
    const stampShare = FLOOR_CONTENT_PX - buttonsAndTheirGaps - BUTTON_GAP_PX;

    // The same 297.3px the budget above checks against the Chromium measurement, so this
    // test cannot drift away from that one.
    expect(buttonsAndTheirGaps).toBeCloseTo(297.3, 1);
    // ~100px left, i.e. about ten characters of a line that wants thirty-five.
    expect(stampShare).toBeCloseTo(100.7, 1);

    // `PX_PER_CHAR_AT_MAX` was measured on the buttons' inherited font and the stamp is
    // `--dibs-font-mono`, which is wider — so this is a **lower bound** on what the stamp
    // wants, and the conclusion ("it does not fit") is the conservative direction.
    const wanted = PX_PER_CHAR_AT_MAX * 'build 00042 · 9f3c1ab · uncommitted'.length;
    expect(wanted).toBeGreaterThan(stampShare);

    // The thing that must stay true whatever the stamp says: the four buttons plus the
    // extra gap still fit without it, so a stamp shrunk to nothing leaves a bar that
    // draws.
    expect(buttonsAndTheirGaps + BUTTON_GAP_PX).toBeLessThan(FLOOR_CONTENT_PX);
  });
});

/**
 * The hints row's mechanism, asserted as stylesheet text because nothing here can assert
 * it as behaviour.
 *
 * **What the mechanism is.** `flex-wrap: wrap` plus a `max-height` of one row: a hint that
 * does not fit wraps to a second row, and the second row is outside the clip. A flex item
 * is never split across lines, so a hint is wholly readable or wholly absent — never
 * `⌥⌫ d`. `overflow: hidden` was already present before this change and was not the fix;
 * it only decided *where* the sentence stopped.
 *
 * **Why each declaration is named and not just the rule.** Drop any one of the four and the
 * failure is silent and different: without `flex-wrap` the row clips mid-glyph again;
 * without `max-height` the footer grows a second row and the list jumps as the cursor
 * moves; without `overflow: hidden` the wrapped row paints over the action bar; without
 * `align-content: flex-start` the surviving row is centred across two rows' worth of box
 * and the clip takes a slice off it.
 */
describe('the hints row drops whole hints', () => {
  it('declares the wrap-and-clip mechanism on the hints row itself', () => {
    const decls = declarations(topLevelRule('.dibs-hub-hints'));

    expect(decls).toContain('flex-wrap: wrap');
    expect(decls).toContain('max-height: var(--dibs-hub-hintrow-h)');
    expect(decls).toContain('overflow: hidden');
    expect(decls).toContain('align-content: flex-start');

    // The second row has to begin below the clip. A `row-gap` smaller than the clip would
    // let a sliver of row two show through.
    expect(decls).toContain('row-gap: var(--dibs-hub-hintrow-h)');
  });

  it('declares the row height once, where the three readers can all see it', () => {
    // Same idiom as `--dibs-hub-actionbar-h`: one expression, more than one consumer, so they
    // cannot drift. Counted rather than valued — a test asserting a value would pass
    // against that value written out three times, which is what the declaration exists to
    // prevent.
    expect(CSS.match(/--dibs-hub-hintrow-h/g) ?? []).toHaveLength(4);
  });

  it('derives the row height from the text size instead of pinning it in pixels', () => {
    // **This is the assertion the first pass of this file was missing, and its absence is
    // what let a wrong number ship.** `--dibs-hub-hintrow-h` was `18px`, chosen so that an 18px
    // box contained a 17px keycap — true at `--dibs-text-sm: 11px`, which is the `tokens.css`
    // fallback and not a value this route ever has. At the shipped default (13px) the cap is
    // 19px and overflowed the bottom edge by 1px; at the maximum (20px) it is 28px and
    // overflowed *each* edge by 5px, which is worse than the clipping the rule replaced.
    //
    // So the assertion is about the *shape* of the value, not its magnitude: a keycap's
    // height follows a user setting, so any literal here is wrong at eleven of the twelve
    // selectable sizes. Measured containment at all twelve is a browser-tier fact and is
    // reported as one; this is the unit-level guard that the derivation is still a
    // derivation.
    const declared = /--dibs-hub-hintrow-h:\s*([^;]+);/.exec(CSS);
    expect(declared).not.toBeNull();
    const value = (declared?.[1] ?? '').trim();

    expect(value).toContain('var(--dibs-text-sm)');
    expect(value.startsWith('calc(')).toBe(true);
    // Not a bare length, under any unit.
    expect(/^-?[\d.]+(px|rem|em|pt)$/.test(value)).toBe(false);
  });

  it('never makes a hint a flex container', () => {
    // The guard for a shipped bug of exactly this shape. A hint's markup is
    // `<kbd>⌘Y</kbd> preview` — the gap between the keycap and the word is an ordinary
    // inline space in the JSX. `display: flex` here would blockify the children, strip
    // that space as leading whitespace, and render `⌘Ypreview`. The app has already
    // shipped a banner reading "press ⌘Vyourself" from the same mechanism one layer up,
    // found by the user after five rounds of verification, and nothing lints the shape.
    const decls = declarations(topLevelRule('.dibs-hub-hint'));
    expect(decls.some((d) => /^display:\s*(inline-)?flex$/.test(d))).toBe(false);
    expect(decls).toContain('line-height: var(--dibs-hub-hintrow-h)');
  });

  it('makes `data-optional` decide the drop order, at every width', () => {
    // Measured: in the `clips` scope at viewport 530 the row has space for five of six
    // hints. `→ actions` is written last in that markup and `⌘Y preview` is marked
    // optional, so without this rule the row drops `→ actions` and keeps `preview` —
    // and `→ actions` is the one hint whose subject is documented nowhere else on screen
    // ("a whole feature rather than a shortcut", says its own comment). With the rule the
    // drop reverses. Verified both ways in Chromium.
    //
    // Asserted at the top level, deliberately: the same selector also appears inside
    // `@media (max-width: 520px)` where it means something else entirely, and a priority
    // that only exists below 520px would not have saved `→ actions` at 530.
    expect(declarations(topLevelRule('.dibs-hub-hint[data-optional]'))).toContain('order: 1');
  });

  it('lets the count yield before the chords do', () => {
    // This reverses what the stylesheet used to assert — "The count never clips; the
    // hints do" — and the measurement is the argument: at 420 the `all` count over five
    // row kinds was 311px of a 394px box, leaving the row reading `↵ paste  → a`. The
    // count restates rows that are on screen; a hint is the only place its chord is
    // written down. `max-width`, not `flex-shrink`, so the count is untouched at every
    // width the panel actually ships at and only yields past half the row.
    const decls = declarations(topLevelRule('.dibs-hub-count'));
    expect(decls).toContain('max-width: 50%');
    expect(decls).toContain('text-overflow: ellipsis');
    // Still visible, ellipsis and all — DIBS-464 criterion 9 requires that at both
    // breakpoints.
    expect(decls.some((d) => /^display:\s*none$/.test(d))).toBe(false);
  });

  it('keeps the two asserted breakpoints, and records that one cannot fire', () => {
    // DIBS-464 criterion 9 asserts both. The wrap above now does their job without a
    // number to keep in step with `tauri.conf.json`, so they are kept for what they
    // *state* rather than for what they do.
    // The body of a media block is a rule, not a declaration list, so it is matched as
    // one — and matched with its selector, because `display: none` somewhere inside that
    // block could be hiding anything.
    expect((atRule('520px') ?? '').replace(/\s+/g, ' ')).toMatch(
      /\.dibs-hub-hint\[data-optional\] \{ display: none;? \}/,
    );

    // And the one that cannot fire: 400 is below the window's own floor, so no viewport
    // the user can drag to ever matches it. Asserted here so the fact travels with the
    // rule instead of being rediscovered — if `minWidth` ever drops to 400 or below, the
    // first test in this file fails and this comment is wrong.
    expect(atRule('400px')).not.toBeNull();
    expect(PANEL.minWidth!).toBeGreaterThan(400);
  });
});
