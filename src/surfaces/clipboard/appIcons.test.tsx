/**
 * Real application icons in the launcher's rows — "the applications in the list of
 * launcher items should show their icons".
 *
 * Asserted through the assembled surface rather than against `AppIcon` directly, because
 * every property worth having here is a property of the *seam*: that the row paints before
 * the picture exists, that the picture arrives over IPC and replaces a mark of the same
 * size, that a bundle with no readable icon is indistinguishable from one that was never
 * asked, and that the id crossing the wire is the application's id and never a path. A
 * component test with a stubbed fetch would pass with all four of those broken.
 */
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { UserEvent } from '@testing-library/user-event';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { ClipboardSurface } from './ClipboardSurface';
import { callsTo, defaultFakeApps, defaultFakeSettings, fake, resetFake } from './testing';

/** A 1×1 transparent PNG. Real bytes, so an `<img>` would genuinely decode it. */
const A_REAL_PNG =
  'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAAC0lEQVR42mP8DwQACfsD/Z8fLAAAAABJRU5ErkJggg==';

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
  fake.apps = defaultFakeApps();
});

async function search(query: string, group = 'Applications'): Promise<UserEvent> {
  const user = userEvent.setup();
  render(<ClipboardSurface />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  await user.type(screen.getByLabelText('Search everything') as HTMLInputElement, query);
  await waitFor(() => expect(screen.getByRole('group', { name: group })).toBeTruthy());
  return user;
}

function appRow(title: string): HTMLElement {
  const apps = screen.getByRole('group', { name: 'Applications' });
  const row = within(apps)
    .getByText(title)
    .closest('[role="option"]');
  if (!(row instanceof HTMLElement)) throw new Error(`no application row for ${title}`);
  return row;
}

/**
 * The leading slot's contents — `--dibs-icon`, the one column every row kind shares.
 *
 * Typed `Element` rather than `HTMLElement` on purpose, and it cost a red run to find out:
 * an `<svg>` in the DOM is an `SVGElement`, which is **not** an `HTMLElement`, so an
 * `instanceof HTMLElement` guard here reports "the leading slot is empty" for precisely the
 * fallback case these tests are about.
 */
function mark(row: HTMLElement): Element {
  const slot = row.querySelector('.dibs-row-kind');
  if (slot === null) throw new Error('the row has no leading slot');
  const child = slot.firstElementChild;
  if (child === null) throw new Error('the leading slot is empty');
  return child;
}

describe('an application row before its icon arrives', () => {
  it('paints a drawn mark in the reserved box rather than a hole', async () => {
    // Nothing in `fake.appIcons`, which is the ordinary case: `None` is a normal answer
    // from Rust for a bundle AppKit will not rasterise.
    await search('sla');
    const slack = mark(appRow('Slack'));

    expect(slack.tagName.toLowerCase()).toBe('svg');
    // The same class the picture carries. This is the whole no-layout-shift claim: one CSS
    // rule sizes both marks, so the swap cannot resize the row. Asserted on the element
    // because jsdom applies no stylesheet — the rule itself is pinned by `the one CSS rule`
    // test below, which reads `clipboard.css` across a file boundary.
    expect(slack.getAttribute('class')).toBe('dibs-hub-appicon');
  });

  it('still reads as an application to a screen reader', async () => {
    await search('sla');
    const row = appRow('Slack');

    expect(row).toHaveTextContent('Slack');
    expect(row).toHaveTextContent('Application');
    // The mark is decoration: the row already names the application, so the slot stays
    // `aria-hidden` and nothing in it contributes an accessible name.
    expect(row.querySelector('.dibs-row-kind')).toHaveAttribute('aria-hidden');
  });
});

describe('an application row once its icon arrives', () => {
  it('swaps the drawn mark for the picture, in the same box', async () => {
    fake.appIcons = { 'app.slack': A_REAL_PNG };
    await search('sla');

    await waitFor(() => expect(mark(appRow('Slack')).tagName.toLowerCase()).toBe('img'));
    const picture = mark(appRow('Slack'));
    expect(picture).toHaveAttribute('src', A_REAL_PNG);
    expect(picture.getAttribute('class')).toBe('dibs-hub-appicon');
    // Empty, deliberately. The row is a `role="option"` whose name is already the title
    // plus the alias plus "Application"; a real `alt` would announce the name twice.
    expect(picture).toHaveAttribute('alt', '');
    expect(picture).toHaveAttribute('decoding', 'async');
  });

  it('asks for the icon by the application id, never by a path', async () => {
    fake.appIcons = { 'app.slack': A_REAL_PNG };
    await search('sla');

    await waitFor(() => expect(callsTo('get_app_icon').length).toBeGreaterThan(0));
    const asked = callsTo('get_app_icon').map((call) => call.args.id);
    expect(asked).toContain('app.slack');
    // The boundary `AppCatalog::noun` exists to keep: a path argument would make this an
    // arbitrary-file read primitive for the webview.
    for (const call of callsTo('get_app_icon')) {
      expect(Object.keys(call.args)).toEqual(['id']);
    }
  });

  it('asks once per row per query rather than once per keystroke', async () => {
    fake.appIcons = { 'app.slack': A_REAL_PNG };
    await search('slack');

    await waitFor(() => expect(mark(appRow('Slack')).tagName.toLowerCase()).toBe('img'));
    // Five characters typed, one row on screen. The fetch is keyed on the row's id, so a
    // re-ranked list that still holds Slack must not re-ask for Slack.
    const forSlack = callsTo('get_app_icon').filter((call) => call.args.id === 'app.slack');
    expect(forSlack).toHaveLength(1);
  });
});

describe('an icon that cannot be produced', () => {
  it('leaves the row and the list intact', async () => {
    // Safari has a picture, Slack does not — the mixed case, because a list where one
    // failure takes the others with it is the failure that matters. `s` rather than `sa`
    // because the double matches on substring and only Safari contains `sa`.
    fake.appIcons = { 'app.safari': A_REAL_PNG };
    await search('s');

    await waitFor(() => expect(mark(appRow('Safari')).tagName.toLowerCase()).toBe('img'));
    expect(mark(appRow('Slack')).tagName.toLowerCase()).toBe('svg');
    expect(appRow('Slack')).toHaveTextContent('Slack');
  });

  it('keeps the drawn mark when the command is missing from the build', async () => {
    // A build with no `get_app_icon` rejects rather than answering `null`, and a launcher
    // that went blank because of it would be worse than one that never had icons.
    fake.failures.set('get_app_icon', 'unhandled command');
    await search('sla');

    expect(mark(appRow('Slack')).tagName.toLowerCase()).toBe('svg');
    expect(appRow('Slack')).toHaveTextContent('Application');
  });

  it('refuses a src that is not a data: image', async () => {
    // `format.ts`'s `thumbnailSrc` rule, on a new field: the value reaches an `<img src>`,
    // so a remote URL would let a row make a network request off a bundle's own metadata.
    fake.appIcons = { 'app.slack': 'https://example.invalid/slack.png' };
    await search('sla');

    await waitFor(() => expect(callsTo('get_app_icon').length).toBeGreaterThan(0));
    expect(mark(appRow('Slack')).tagName.toLowerCase()).toBe('svg');
    expect(document.querySelector('img.dibs-hub-appicon')).toBeNull();
  });
});

// ───────────────────────────────────────────────────────────────────────────
// The stylesheet, read as text.
//
// jsdom applies no stylesheet, so no rendered assertion above can see a size. The
// no-layout-shift claim is a claim about CSS and has to be asserted against the CSS —
// across a file boundary, because an assertion that reads the file it is written in would
// match its own text. The mechanics (and the three ways reading it fails quietly) are
// documented at length in `FooterActions.test.tsx`.

declare const process: { cwd(): string };
const NODE_FS: string = 'node:fs';
const { readFileSync } = (await import(NODE_FS)) as {
  readFileSync(path: string, encoding: string): string;
};

function sheet(relative: string, control: string): string {
  const source = readFileSync(`${process.cwd()}/${relative}`, 'utf8');
  // A positive control on the read itself: vitest's `css: false` can hand back `''`, and
  // every assertion below would then pass vacuously.
  if (source.length < 1_000 || !source.includes(control)) {
    throw new Error(`${relative} did not read: ${source.length} bytes, no ${control}`);
  }
  // Comments stripped **first**. The rule's own comment block explains the declarations by
  // quoting them, so a plain `includes` would pass against a stylesheet whose rules had
  // been deleted and whose prose survived.
  return source.replace(/\/\*[\s\S]*?\*\//g, '');
}

const CLIPBOARD_CSS = sheet('src/surfaces/clipboard/clipboard.css', '.dibs-hub-approw');
const TOKENS_CSS = sheet('src/ui/tokens.css', '.dibs-row-kind');

function declarations(css: string, selector: string): string | null {
  const at = css.indexOf(`${selector} {`);
  if (at === -1) return null;
  const open = css.indexOf('{', at);
  const close = css.indexOf('}', open);
  return close === -1 ? null : css.slice(open + 1, close);
}

/*
 * The box, resolved through the real cascade rather than read as text.
 *
 * The first version of this file asserted only that the rule's *text* contained
 * `inline-size: 100%`, and that is how the block axis came to be wrong in a change whose
 * one claim was that it could not be: the fallback is an `<svg>`, so `tokens.css`'s
 * `.dibs-row-kind > svg { block-size: var(--dibs-icon-glyph) }` went on applying to it
 * unopposed while the `<img>` — matched by no `svg` rule — took its height from
 * `aspect-ratio`. Two different boxes, one per mark, which is the exact regression the
 * comment above the rule says is "the obvious version of this bug". **A text read cannot
 * see a cascade, and the cascade is where this property lives.**
 *
 * jsdom does not resolve `var()` — `getComputedStyle` hands back the literal
 * `var(--dibs-icon)` — but it *does* apply both stylesheets, with specificity, which is the
 * part that was broken. So these assertions compare the two marks against **each other**:
 * whatever the box is, both have to compute the same one. That is the guarantee, stated
 * as a guarantee, and it fails for either half of the defect.
 */
function boxes(): { glyph: CSSStyleDeclaration; picture: CSSStyleDeclaration; line: CSSStyleDeclaration } {
  for (const [relative, control] of [
    ['src/ui/tokens.css', '.dibs-row-kind'],
    ['src/surfaces/clipboard/clipboard.css', '.dibs-hub-approw'],
  ] as const) {
    const element = document.createElement('style');
    // `sheet()` rather than a bare read: it carries the length-and-sentinel control that
    // catches vitest's `css: false` handing back `''`, which would make every assertion
    // below pass against no stylesheet at all.
    element.textContent = sheet(relative, control);
    document.head.append(element);
  }
  const host = document.createElement('div');
  // The real nesting, because the selectors are child selectors: a mark outside
  // `.dibs-row-kind` matches neither rule and every assertion below would read `''`.
  host.innerHTML =
    `<div class="dibs-row"><span class="dibs-row-kind"><svg class="dibs-hub-appicon"></svg></span></div>` +
    `<div class="dibs-row"><span class="dibs-row-kind"><img class="dibs-hub-appicon"></span></div>` +
    `<div class="dibs-row"><span class="dibs-row-kind"><svg></svg></span></div>`;
  document.body.append(host);
  const of = (selector: string) => getComputedStyle(host.querySelector(selector) as Element);
  return {
    glyph: of('svg.dibs-hub-appicon'),
    picture: of('img.dibs-hub-appicon'),
    line: of('.dibs-row:last-child svg'),
  };
}

describe('the box both marks share', () => {
  it('is the same box for the glyph and the picture, through the cascade', () => {
    const { glyph, picture, line } = boxes();

    // ── The positive control, and it has to come first ──────────────────────────
    // An ordinary line glyph in the slot still takes `--dibs-icon-glyph` on BOTH axes. This
    // proves two things at once that the assertions below depend on: `tokens.css` really
    // was parsed and applied, and its `svg` rule really does reach into this slot — so
    // when the two marks agree, it is because `clipboard.css` overrode it and not because
    // nothing was loaded.
    expect(line.inlineSize, 'tokens.css did not apply — the rest is vacuous').toBe(
      'var(--dibs-icon-glyph)',
    );
    expect(line.blockSize).toBe('var(--dibs-icon-glyph)');

    // ── The guarantee ──────────────────────────────────────────────────────────
    // Both axes, compared mark to mark. The picture arrives after the row has painted, so
    // anything the glyph is holding that the picture does not take is a resize the user
    // watches happen, one row at a time, on a list that re-ranks on every keystroke.
    expect(glyph.inlineSize, 'the two marks disagree about their width').toBe(picture.inlineSize);
    expect(glyph.blockSize, 'the two marks disagree about their height').toBe(picture.blockSize);
    expect(glyph.inlineSize).not.toBe('');
    expect(glyph.blockSize).not.toBe('');

    // Square, and stated rather than inferred: one token on both axes, so there is no
    // second expression to drift and nothing for `aspect-ratio` to have to resolve.
    expect(glyph.inlineSize).toBe(glyph.blockSize);

    // ── A DEFINITE length, not a percentage. This is the blind spot the assertions above
    // cannot see, and it is the one a future stream is most likely to walk into ─────────
    // `inline-size: 100%; block-size: 100%` makes every assertion above pass: both marks
    // compute `100%`, they agree, and `'100%' === '100%'` is square. In a real browser it
    // is broken. `.dibs-row` is `display:flex; align-items:center`, so `.dibs-row-kind` is a
    // flex item whose cross size is content-based and therefore INDEFINITE — a percentage
    // `block-size` against an indefinite containing block degrades to `auto`, leaving the
    // `<img>` at its intrinsic edge (72 px) inside a ~21 px slot. jsdom resolves the
    // percentage happily and reports agreement, so only this assertion catches it.
    // Measured, not reasoned: the mutation was run through the real stylesheets and every
    // other assertion in this test stayed green.
    expect(glyph.inlineSize, 'a percentage degrades to auto in an indefinite flex slot').not.toMatch(
      /%\s*$/,
    );
    expect(glyph.blockSize).not.toMatch(/%\s*$/);

    // ── The deliberate divergence, recorded so it cannot happen silently ────────
    // An application's artwork is NOT a line glyph: it fills the slot, like `.dibs-hub-swatch`
    // and `.dibs-hub-thumb` — marks that *are* the content. That is a real departure from
    // `tokens.css`'s "drawn at its own size and centred in the slot" rule, and the reason
    // it is asserted here is that neither mark would look wrong on its own; only the
    // comparison shows the choice was made. Drawn at `--dibs-icon-glyph` a real icon is
    // 13.5 px on the shipped text setting, which reads as a bug.
    expect(glyph.inlineSize).not.toBe(line.inlineSize);
    expect(picture.objectFit, 'a non-square icon must letterbox, not crop').toBe('contain');
  });

  it('is one rule in clipboard.css, and it is the one that overrides the slot glyph', () => {
    const rule = declarations(CLIPBOARD_CSS, '.dibs-row-kind > .dibs-hub-appicon');
    expect(rule, '.dibs-row-kind > .dibs-hub-appicon is not in clipboard.css').not.toBeNull();
    // Every axis `tokens.css` states for a slot `svg` has to be stated here too, or the
    // unstated one keeps the glyph's value and only one of the two marks moves. This is
    // the text-level form of the defect above: `inline-size` alone was what shipped.
    const overridden = declarations(TOKENS_CSS, '.dibs-row-kind > svg') ?? '';
    for (const axis of ['inline-size', 'block-size']) {
      expect(overridden, `tokens.css no longer sizes the slot glyph's ${axis}`).toContain(axis);
      expect(rule, `the appicon rule does not override ${axis}`).toContain(axis);
    }
    expect(rule).toContain('object-fit: contain');
  });

  it('is written to out-specify the design system rule it has to override', () => {
    // This is why the selector is `.dibs-row-kind > .dibs-hub-appicon` and not `.dibs-hub-appicon`:
    // `src/ui/tokens.css` sizes every `svg` in the slot at the smaller `--dibs-icon-glyph`,
    // and a single class loses to a class-plus-type.
    expect(declarations(TOKENS_CSS, '.dibs-row-kind > svg')).toContain('--dibs-icon-glyph');
    expect(TOKENS_CSS).not.toContain('dibs-hub-appicon');
  });
});

describe('the rows that are not applications', () => {
  it('still draw their own glyph', async () => {
    // The emoji and symbol glyphs belong to the *verbs* (`system.rs`, `appverbs.rs`,
    // `openers.rs`), not to applications, so the icon work must not have disturbed them.
    fake.apps = [
      ...defaultFakeApps(),
      { id: 'system.restart', title: 'Restart', icon: '↻', source: 'registry', keywords: [] },
    ];
    fake.appIcons = { 'app.slack': A_REAL_PNG };
    // No application matches `restart`, so the group to wait for is Commands.
    await search('restart', 'Commands');

    const commands = screen.getByRole('group', { name: 'Commands' });
    const row = within(commands).getByText('Restart').closest('[role="option"]');
    expect(row).toHaveTextContent('↻');
    // And no icon was fetched for it: a verb has no bundle, and `AppCatalog::noun` would
    // refuse the id.
    expect(callsTo('get_app_icon').map((c) => c.args.id)).not.toContain('system.restart');
  });
});
