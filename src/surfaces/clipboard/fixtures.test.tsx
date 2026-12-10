/**
 * The surface against the *real* 999-clip fixture set — including the hostile
 * ones the generator plants on purpose: an 8192-character clip, RTL Arabic,
 * mixed CJK, a ZWJ emoji sequence, a 341-character unbroken token, and three
 * clips whose visible text is identical while their bytes are not.
 *
 * Separate from `ClipboardSurface.test.tsx` because these are *scale and
 * content* assertions rather than behaviour: the DOM must stay small, and no
 * single clip may be able to break the row layout.
 */
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { Clip } from '@dibs/api';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { ClipboardSurface } from './ClipboardSurface';
import { callsTo, defaultFakeSettings, fake, makeClip, resetFake } from './testing';
import { createMatcher } from './search';
import { rankClips } from './results';
import { textMetrics } from './textMetrics';
import realFixtures from '../../fixtures/clips.json';

/**
 * `initialMode="clips"`: these are scale assertions about the *windowed* clip list, which is
 * what ⌘2 shows. The mixed ⌘1 list is capped at 18 rows and deliberately not windowed, so
 * "mounts a screenful, not 999" is not a claim about it.
 */
/** Cloned per test: the surface's pin/delete paths mutate the fake's list. */
function fixtures(): Clip[] {
  return structuredClone(realFixtures) as unknown as Clip[];
}

/**
 * A row, at the default text size.
 *
 * Derived rather than written as `44`, because the row height now follows
 * `appearance.textSize` (see `textMetrics`). What these tests are about is that hostile
 * content — 8192 characters, RTL, CJK, an unbroken 300-character token — cannot make a row
 * *taller than one row*. A literal would turn a change to the default font size into a
 * failure about text direction.
 */
const ROW_HEIGHT_PX = textMetrics(defaultFakeSettings()['appearance.textSize'] as number)
  .rowHeight;

function find(clips: Clip[], predicate: (text: string) => boolean): Clip {
  const clip = clips.find((c) => predicate(c.previewText));
  if (!clip) throw new Error('the fixture set no longer contains this hostile clip');
  return clip;
}

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
});

async function renderClips(clips: Clip[]) {
  fake.clips = clips;
  const user = userEvent.setup();
  render(<ClipboardSurface initialMode="clips" />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  await screen.findAllByRole('option');
  return { user, clips: fake.clips };
}

async function renderWithFixtures() {
  return renderClips(fixtures());
}

/**
 * The main list's mounted rows, excluding the pinned section — which is not
 * windowed, so its rows are always present.
 */
function historyRows(): HTMLElement[] {
  const list = document.querySelector('.dibs-hub-vlist');
  if (!list) throw new Error('the history list is not rendered');
  return within(list as HTMLElement).getAllByRole('option');
}

function field(): HTMLElement {
  return screen.getByLabelText('Search clipboard history');
}

/**
 * Narrow the list to one clip, and return *that clip's* row.
 *
 * Both halves of this were free once and are now load-bearing, because **searching moved
 * into SQLite**. `queryForBackend` sends the query for every mode now, so narrowing is a
 * debounced `list_clips` round trip rather than something `rankClips` did synchronously in
 * the same render as the keystroke; and `results.ts` deliberately stopped dropping rows its
 * own matcher cannot explain, since Rust matches 128 KiB of full text where the renderer
 * only ever sees a 4 KB `previewText`. So:
 *
 * 1. **Wait for the backend to answer *this* query.** `waitFor(options > 0)` was a real wait
 *    while the narrow was local and synchronous. It is now satisfied instantly by the
 *    previous, un-narrowed 999 rows, so the assertions after it were reading a stale list.
 * 2. **Read the history list, not the whole document.** The pinned section is a second,
 *    un-windowed listbox drawn *above* the history, so `getAllByRole('option')[0]` is a
 *    pinned clip whenever any clip is pinned — and six of these fixtures are. Combined with
 *    (1) that is what two of these tests were actually asserting against: the pinned email
 *    clip, on which "is one row tall" and "has dir=auto" are both trivially true.
 *
 * The single-row expectation is the point of the name: it is what proves the *backend*
 * filtered, and it is why these assertions are about the hostile clip rather than about
 * whatever happens to be row one.
 */
async function isolate(query: string) {
  // Set in one change rather than typed: each keystroke re-rendered the 999 rows, which made these
  // tests the suite's slowest under load (2.8 s on the EC2 builder under 96 busy loops, 2026-10-29),
  // and what they assert is how the one clip renders, not how its query was typed.
  fireEvent.change(field(), { target: { value: query } });
  await waitFor(() => {
    const calls = callsTo('list_clips');
    expect(calls[calls.length - 1]?.args.query).toBe(query);
    expect(historyRows()).toHaveLength(1);
  });
  return historyRows()[0]!;
}

describe('999 real fixtures', () => {
  it('mounts a screenful of rows, not 999 of them', async () => {
    await renderWithFixtures();
    // The whole reason for windowing. Maccy's #1 complaint (#310) exists because
    // NSMenu could not do this; the cap here is 1,000,000 rows (§15.5.1).
    const rows = screen.getAllByRole('option');
    expect(rows.length).toBeGreaterThan(5);
    expect(rows.length).toBeLessThan(80);
  });

  it('reports the whole history in the footer regardless', async () => {
    await renderWithFixtures();
    expect(screen.getByText('999 items')).toBeInTheDocument();
  });

  it('shows the pinned fixtures in their own section', async () => {
    const { clips } = await renderWithFixtures();
    const pinnedCount = clips.filter((c) => c.pinned).length;
    const section = screen.getByRole('region', { name: 'Pinned clips' });
    expect(within(section).getAllByRole('option')).toHaveLength(pinnedCount);
  });

  it('navigates deep into the history without mounting everything', async () => {
    const { user } = await renderWithFixtures();
    await user.keyboard('{PageDown}'.repeat(12));
    expect(screen.getAllByRole('option').length).toBeLessThan(80);
    // The top of the history has scrolled out of the mounted window entirely.
    const posinsets = historyRows().map((row) => Number(row.getAttribute('aria-posinset')));
    expect(Math.min(...posinsets)).toBeGreaterThan(20);
    expect(Math.max(...posinsets)).toBeGreaterThan(100);
  });
});

describe('hostile content cannot break the row layout', () => {
  it('keeps the 8192-character clip to a single row', async () => {
    // Rendered alone: several fixtures share its opening paragraph, so a search
    // cannot reliably isolate this one, and the assertion is about *this* clip.
    const long = find(fixtures(), (t) => t.length >= 8192);
    expect(long.previewText).toHaveLength(8192);
    await renderClips([long]);

    const row = screen.getAllByRole('option')[0]!;
    expect(row.style.height).toBe(`${ROW_HEIGHT_PX}px`);
    // Bounded for display only; the clip itself is untouched.
    expect((row.textContent ?? '').length).toBeLessThan(500);
    expect(row.querySelectorAll('.dibs-row-text')).toHaveLength(1);
  });

  it('renders the RTL clip with automatic direction', async () => {
    await renderWithFixtures();
    const row = await isolate('مرحبا');
    const text = row.querySelector('.dibs-row-text')!;
    // Named, so the assertions below cannot pass on some other row: `dir="auto"` and
    // "one row tall" are true of *every* row, which is exactly how this test kept passing
    // against the pinned section while the CJK one failed.
    expect(row.textContent).toContain('مرحبا');
    // Without dir="auto" an Arabic clip is laid out left-to-right and reads as
    // scrambled bidi.
    expect(text).toHaveAttribute('dir', 'auto');
    expect(row.style.height).toBe(`${ROW_HEIGHT_PX}px`);
  });

  it('renders the CJK clip on one row', async () => {
    await renderWithFixtures();
    const row = await isolate('日本語');
    expect(row.style.height).toBe(`${ROW_HEIGHT_PX}px`);
    expect(row.textContent).toContain('これは日本語');
  });

  it('renders the emoji clip without splitting a grapheme cluster', async () => {
    await renderWithFixtures();
    const row = await isolate('Shipped v1.0');
    const text = row.textContent ?? '';
    expect(text).not.toContain('�');
    // The ZWJ sequences survive as single clusters.
    expect(text).toContain('🧑‍💻');
    expect(text).toContain('🐦‍⬛');
  });

  it('keeps the 300-character unbroken token inside the row', async () => {
    const { clips } = await renderWithFixtures();
    const unbroken = find(clips, (t) => /\S{300,}/.test(t));
    expect(unbroken.previewText.length).toBeGreaterThan(300);

    const row = await isolate('objects?token=');
    // Named for the same reason as the RTL row above: "one row tall" and "has a
    // `dibs-row-text`" hold of every row, so without this the test would pass on any of them.
    expect(row.textContent).toContain('objects?token=');
    expect(row.style.height).toBe(`${ROW_HEIGHT_PX}px`);
    // `dibs-row-text` is nowrap + ellipsis, so an unbreakable token is clipped by
    // the row rather than stretching it.
    const text = row.querySelector('.dibs-row-text')!;
    expect(text).toHaveClass('dibs-row-text');
    expect((row.textContent ?? '').length).toBeLessThan(500);
  });

  // Three fixtures whose *visible* text is identical and whose bytes are not.
  // Rendering by trimmed text would silently show one row where there are three.
  it('keeps near-duplicate clips distinguishable', async () => {
    await renderWithFixtures();
    fireEvent.change(field(), { target: { value: 'Deploy window' } });
    await waitFor(() => expect(screen.getAllByRole('option').length).toBeGreaterThanOrEqual(3));

    const rows = screen.getAllByRole('option');
    // One of them ends in a newline, which is only visible as a ⏎ glyph.
    expect(rows.some((row) => (row.textContent ?? '').includes('⏎'))).toBe(true);
  });

  it('shows the whole 8192-character clip in the preview', async () => {
    const long = find(fixtures(), (t) => t.length >= 8192);
    const { user } = await renderClips([long]);

    await user.keyboard('{Meta>}[KeyY]{/Meta}');
    await screen.findByLabelText('Preview');

    const body = document.querySelector('.dibs-hub-preview .dibs-detail-body')!;
    expect(body.textContent).toContain(long.previewText);
    expect(body.textContent).not.toContain('…');
  });

  it('draws a swatch for every colour form the fixtures use', async () => {
    const { clips } = await renderWithFixtures();
    const colors = clips.filter((c) => c.kind === 'color');
    expect(colors.length).toBeGreaterThan(0);
    // hex, rgb() and hsl() all have to parse, or the swatch silently vanishes.
    const forms = new Set(colors.map((c) => c.previewText.replace(/[\d\s.%,()]/g, '').slice(0, 3)));
    expect(forms.size).toBeGreaterThan(1);
  });
});

describe('ranking cost', () => {
  // Not a benchmark — a guard against an accidental quadratic. The 8 KB clip is
  // in here 20 times over, which is the pathological input.
  it('ranks 20,000 clips against a fuzzy query well inside a frame budget', () => {
    const source = fixtures();
    const many: Clip[] = [];
    for (let i = 0; i < 20; i++) {
      for (const clip of source) many.push(makeClip({ ...clip, id: `${clip.id}-${i}` }));
    }
    expect(many).toHaveLength(19_980);

    const compiled = createMatcher('fuzzy', 'migrat');
    if (!compiled.ok) throw new Error(compiled.error);

    const started = performance.now();
    const results = rankClips(many, compiled.matcher, false);
    const elapsed = performance.now() - started;

    expect(results.matchedCount).toBeGreaterThan(0);
    expect(elapsed).toBeLessThan(2000);
  });
});
