import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { UserEvent } from '@testing-library/user-event';
import type { Clip } from '@dibs/api';
import { beforeEach, describe, expect, it } from 'vitest';

// The surface's only route to the backend, replaced with a fake whose clips,
// settings and failures each test controls. `src/ipc/mock.ts` stays the harness
// for `npm run dev:web`; this is the one for assertions.
vi.mock('../../ipc/client', () => import('./testing'));

import { ClipboardSurface } from './ClipboardSurface';
import { parseAccelerator } from './accelerator';
import { clipByteSize, formatBytes } from './format';
import { PAGE } from './useClips';
import { SEARCH_MODES } from './search';
import {
  callsTo,
  defaultFakeSettings,
  emitMock,
  fake,
  holdCommand,
  invoke as fakeInvoke,
  makeClip,
  resetFake,
  withAiProvider,
} from './testing';
import { textMetrics } from './textMetrics';
import { HOVER_SETTLE_MS } from './useHoverPreview';

/** A 1×1 transparent GIF — the smallest thing `thumbnailSrc` will accept. */
const PIXEL = 'data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==';

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
});

/** Render with a given history, and wait for the first list to arrive. */
async function renderSurface(clips: Clip[]): Promise<UserEvent> {
  fake.clips = clips;
  const user = userEvent.setup();
  render(<ClipboardSurface initialMode="clips" />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  if (clips.length > 0) await screen.findAllByRole('option');
  return user;
}

/**
 * ⎋ in the Clips scope's empty field: the chip goes first, and the panel is All (design G8 —
 * the text, then the chip, then the window). These tests render Clips, so a ⎋ that reaches
 * the panel keymap proves itself this way before the next one hides the window.
 */
async function escapeDropsTheChip(user: UserEvent): Promise<void> {
  await user.keyboard('{Escape}');
  await waitFor(() => expect(document.querySelector('.dibs-hub-root')!.getAttribute('data-mode')).toBe('all'));
  expect(callsTo('hide_surface')).toHaveLength(0);
}

function selectedRow(): HTMLElement {
  const rows = screen.getAllByRole('option');
  const selected = rows.find((row) => row.getAttribute('aria-selected') === 'true');
  if (!selected) throw new Error('no row is selected');
  return selected;
}

function searchField(): HTMLInputElement {
  return screen.getByLabelText('Search clipboard history') as HTMLInputElement;
}

/**
 * Whether the panel's keymap claims a chord.
 *
 * Dispatched directly rather than through `userEvent`, because what matters is
 * `preventDefault`: a chord the panel does not cancel is one the text field (or
 * the frontmost app) still gets. userEvent's synthetic typing does not model
 * that, and in jsdom it inserts characters for ⌘-chords that a real browser
 * would swallow.
 */
function intercepts(init: KeyboardEventInit): boolean {
  const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init });
  searchField().dispatchEvent(event);
  return event.defaultPrevented;
}

const RETRY = makeClip({ id: 'retry', previewText: 'retry function with backoff' });
const UNRELATED = makeClip({ id: 'unrelated', previewText: 'quarterly summary' });

// ───────────────────────────────────────────────────────────────────────────
describe('match highlighting', () => {
  it('marks the matched characters in a row', async () => {
    const user = await renderSurface([RETRY, UNRELATED]);
    await user.type(searchField(), 'retf');

    const row = await screen.findByRole('option');
    const marks = within(row).getAllByText((_, el) => el?.tagName === 'MARK');
    expect(marks.map((m) => m.textContent).join('')).toBe('retf');
  });

  it('drops rows that do not match', async () => {
    const user = await renderSurface([RETRY, UNRELATED]);
    expect(screen.getAllByRole('option')).toHaveLength(2);

    await user.type(searchField(), 'retf');
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(1));
    expect(screen.queryByText(/quarterly/)).not.toBeInTheDocument();
  });

  it('applies the style from appearance.highlightStyle', async () => {
    fake.settings['appearance.highlightStyle'] = 'underline, color';
    const user = await renderSurface([RETRY]);
    await user.type(searchField(), 'retry');

    const mark = (await screen.findByRole('option')).querySelector('mark')!;
    expect(mark.className).toContain('dibs-hub-hl-underline');
    expect(mark.className).toContain('dibs-hub-hl-color');
    expect(mark.className).not.toContain('dibs-hub-hl-bold');
  });

  it('marks nothing when appearance.highlightMatches is off', async () => {
    fake.settings['appearance.highlightMatches'] = false;
    const user = await renderSurface([RETRY]);
    await user.type(searchField(), 'retry');

    const row = await screen.findByRole('option');
    expect(row.querySelector('mark')).toBeNull();
    expect(row).toHaveTextContent('retry function with backoff');
  });

  it('reacts to a live highlight-colour change without a reopen', async () => {
    const { container } = { container: document.body };
    await renderSurface([RETRY]);
    emitMock('settings:changed', { key: 'appearance.highlightColor', value: '#ff0000' });
    await waitFor(() =>
      expect((container.querySelector('.dibs-hub-root') as HTMLElement).style.cssText).toContain(
        '#ff0000',
      ),
    );
  });
});

// ───────────────────────────────────────────────────────────────────────────
describe('keyboard navigation', () => {
  const clips = [
    makeClip({ id: 'one', previewText: 'first clip' }),
    makeClip({ id: 'two', previewText: 'second clip' }),
    makeClip({ id: 'three', previewText: 'third clip' }),
  ];

  it('starts on the newest clip', async () => {
    await renderSurface(clips);
    expect(selectedRow()).toHaveTextContent('first clip');
  });

  it('moves down and up with the arrow keys', async () => {
    const user = await renderSurface(clips);
    await user.keyboard('{ArrowDown}{ArrowDown}');
    expect(selectedRow()).toHaveTextContent('third clip');
    await user.keyboard('{ArrowUp}');
    expect(selectedRow()).toHaveTextContent('second clip');
  });

  // Wrapping from the newest clip to the oldest is disorienting, and it makes
  // holding ArrowDown unusable.
  it('clamps at both ends instead of wrapping', async () => {
    const user = await renderSurface(clips);
    await user.keyboard('{ArrowUp}{ArrowUp}');
    expect(selectedRow()).toHaveTextContent('first clip');
    await user.keyboard('{ArrowDown}{ArrowDown}{ArrowDown}{ArrowDown}');
    expect(selectedRow()).toHaveTextContent('third clip');
  });

  it('pastes the selected clip on Enter', async () => {
    const user = await renderSurface(clips);
    await user.keyboard('{ArrowDown}{Enter}');
    await waitFor(() => expect(callsTo('paste_clip')).toHaveLength(1));
    expect(callsTo('paste_clip')[0]!.args).toMatchObject({ id: 'two', plain: false });
  });

  it('says so on screen when a paste went out without part of the clip', async () => {
    // §1.1: a screenshot whose TIFF macOS no longer rebuilds exactly is pasted as its PNG, and
    // an app that reads only TIFF gets nothing — which the user must not have to find in a log.
    fake.pasteWarning = 'Pasted the screenshot as a PNG only: macOS no longer rebuilds its TIFF.';
    const user = await renderSurface(clips);
    await user.keyboard('{Enter}');
    expect(await screen.findByText(/Pasted the screenshot as a PNG only/)).toBeInTheDocument();
  });

  it('pastes without formatting on ⌘⇧↵', async () => {
    const user = await renderSurface(clips);
    await user.keyboard('{Meta>}{Shift>}{Enter}{/Shift}{/Meta}');
    await waitFor(() => expect(callsTo('paste_clip')).toHaveLength(1));
    expect(callsTo('paste_clip')[0]!.args).toMatchObject({ id: 'one', plain: true });
  });

  it('closes the panel on Escape — once the Clips chip has gone', async () => {
    const user = await renderSurface(clips);
    await escapeDropsTheChip(user);
    await user.keyboard('{Escape}');
    await waitFor(() => expect(callsTo('hide_surface')).toHaveLength(1));
    expect(callsTo('hide_surface')[0]!.args).toEqual({ surface: 'clipboard' });
  });

  it('keeps the selection inside the results as a search narrows them', async () => {
    const user = await renderSurface(clips);
    await user.keyboard('{ArrowDown}{ArrowDown}');
    await user.type(searchField(), 'first');
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(1));
    expect(selectedRow()).toHaveTextContent('first clip');
  });
});

// ───────────────────────────────────────────────────────────────────────────
/**
 * A copy landing while the cursor is on a row.
 *
 * `clip:added` reloads the list with the new clip on top, which moves every row down one. The
 * Clips cursor was a row *number*, so it stayed where it was and ↵ pasted the clip above the
 * one the user had chosen — into whatever they were typing in.
 */
describe('a copy landing under the cursor', () => {
  const three = () => [
    makeClip({ id: 'one', previewText: 'first clip' }),
    makeClip({ id: 'two', previewText: 'second clip' }),
    makeClip({ id: 'three', previewText: 'third clip' }),
  ];

  it('keeps the cursor on the clip it was on, so ↵ pastes that clip', async () => {
    const user = await renderSurface(three());
    await user.keyboard('{ArrowDown}{ArrowDown}');
    expect(selectedRow()).toHaveTextContent('third clip');

    fake.clips = [makeClip({ id: 'new', previewText: 'just copied' }), ...fake.clips];
    act(() => emitMock('clip:added', fake.clips[0]!));
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(4));

    expect(selectedRow()).toHaveTextContent('third clip');
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('paste_clip')).toHaveLength(1));
    expect(callsTo('paste_clip')[0]!.args).toMatchObject({ id: 'three' });
  });

  it('follows a clip the user brought the cursor back to at the top', async () => {
    // The index decided once: row 0 stayed the top. That could not tell "never moved" from
    // "came back with ↑", so after ↓↑ a copy landing made ↵ paste the new clip.
    const user = await renderSurface(three());
    await user.keyboard('{ArrowDown}{ArrowUp}');
    expect(selectedRow()).toHaveTextContent('first clip');

    fake.clips = [makeClip({ id: 'new', previewText: 'just copied' }), ...fake.clips];
    act(() => emitMock('clip:added', fake.clips[0]!));
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(4));

    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('paste_clip')).toHaveLength(1));
    expect(callsTo('paste_clip')[0]!.args).toMatchObject({ id: 'one' });
  });

  it('keeps the clip a ↓ reached when the list is rebuilt in the same render', async () => {
    // A ↓ pressed as a change lands is one render with the rebuild, and the follow read the mark
    // from before the ↓: the cursor went back to the clip it had left, and ↵ pasted that one
    // (the mixed list's `?` sheet flake, `prefixes.test.tsx`; the rule is `cursor.ts`'s).
    const user = await renderSurface(three());
    await user.keyboard('{ArrowDown}');
    expect(selectedRow()).toHaveTextContent('second clip');

    act(() => {
      emitMock('clip:updated', { ...fake.clips[0]!, pinAlias: 'renamed elsewhere' });
      fireEvent.keyDown(searchField(), { key: 'ArrowDown', code: 'ArrowDown' });
    });

    expect(selectedRow()).toHaveTextContent('third clip');
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('paste_clip')).toHaveLength(1));
    expect(callsTo('paste_clip')[0]!.args).toMatchObject({ id: 'three' });
  });

  it('still starts a new search at the top of its answer', async () => {
    const user = await renderSurface(three());
    await user.keyboard('{ArrowDown}{ArrowDown}');

    await user.type(searchField(), 'clip');

    await waitFor(() => expect(selectedRow()).toHaveTextContent('first clip'));
  });
});

// ───────────────────────────────────────────────────────────────────────────
/**
 * ⌘6–⌘9, because ⌘1–⌘5 are the tab chords.
 *
 * Five of the nine paste shortcuts are spent on All / Clips / Launcher / Notes / Ask, and the
 * reasoning is in `modes.ts`: a chord that switches tab in one place and pastes in another is
 * the ambiguity this codebase refuses elsewhere, and a double-tapped ⌘1 falling through to a
 * paste would type into the frontmost app. The low digits were the cheapest of the nine to
 * lose — row 1 is the selected row on open, so ↵ already pastes it, and rows 2 to 5 are one
 * to four ↓ away.
 *
 * The row hints move with the chords: a row shows ⌘<n> only if that chord really pastes it,
 * because the alternative is a hint that lies.
 */
describe('⌘6–⌘9', () => {
  const clips = [
    makeClip({ id: 'one', previewText: 'first' }),
    makeClip({ id: 'two', previewText: 'second' }),
    makeClip({ id: 'three', previewText: 'third' }),
    makeClip({ id: 'four', previewText: 'fourth' }),
    makeClip({ id: 'five', previewText: 'fifth' }),
    makeClip({ id: 'six', previewText: 'sixth' }),
  ];

  it('pastes the clip at that position', async () => {
    const user = await renderSurface(clips);
    await user.keyboard('{Meta>}6{/Meta}');
    await waitFor(() => expect(callsTo('paste_clip')).toHaveLength(1));
    expect(callsTo('paste_clip')[0]!.args).toMatchObject({ id: 'six' });
  });

  it('moves the selection there too', async () => {
    const user = await renderSurface(clips);
    await user.keyboard('{Meta>}6{/Meta}');
    await waitFor(() => expect(selectedRow()).toHaveTextContent('sixth'));
  });

  it('shows the shortcut on every row it can paste, and on no other', async () => {
    await renderSurface(clips);
    const rows = screen.getAllByRole('option');
    expect(rows[5]).toHaveTextContent('⌘6');
    // The first five rows advertise nothing: ⌘1–⌘5 switch tab there.
    for (const row of rows.slice(0, 5)) {
      expect(row).not.toHaveTextContent('⌘');
    }
  });

  it('does not paste the fifth clip on ⌘5, which is Ask', async () => {
    const user = await renderSurface(clips);
    await user.keyboard('{Meta>}5{/Meta}');
    expect(callsTo('paste_clip')).toHaveLength(0);
  });

  it('does nothing past the end of the list', async () => {
    const user = await renderSurface(clips);
    await user.keyboard('{Meta>}9{/Meta}');
    expect(callsTo('paste_clip')).toHaveLength(0);
  });

  // Maccy #1392: these chords collide with the frontmost app's own, so they
  // have to be switchable off — and then they must not be swallowed either.
  it('is disabled by behavior.numericShortcutsEnabled', async () => {
    fake.settings['behavior.numericShortcutsEnabled'] = false;
    const user = await renderSurface(clips);
    expect(screen.getAllByRole('option')[5]).not.toHaveTextContent('⌘6');

    await user.keyboard('{Meta>}6{/Meta}');
    expect(callsTo('paste_clip')).toHaveLength(0);
  });

  it('lets the chord through to the frontmost app when disabled', async () => {
    fake.settings['behavior.numericShortcutsEnabled'] = false;
    await renderSurface(clips);
    expect(intercepts({ key: '6', code: 'Digit6', metaKey: true })).toBe(false);
    // The mode chords are *not* switched off with them — they are how the user
    // gets back to the list at all. Asserted in `hub.test.tsx`, where pressing one
    // and seeing the mode change is the honest form of that claim.
  });
});

// ───────────────────────────────────────────────────────────────────────────
/**
 * A held key.
 *
 * macOS auto-repeat is a stream of `keydown`s with `repeat: true`, about one every 35 ms once it
 * starts, and nothing here read the flag. Holding ⌥⌫ a moment too long deleted a run of clips —
 * the hidden ones among them with no undo — and holding ↵ or ⌘6 with the panel kept open pasted
 * again and again. A held arrow may still walk the list; that is what holding it is for.
 */
describe('a held key', () => {
  const four = () => [
    makeClip({ id: 'one', previewText: 'first clip' }),
    makeClip({ id: 'two', previewText: 'second clip' }),
    makeClip({ id: 'three', previewText: 'third clip' }),
    makeClip({ id: 'four', previewText: 'fourth clip' }),
  ];

  /** One press and `repeats` auto-repeats of it, spaced as macOS spaces them. Returns the events. */
  async function hold(init: KeyboardEventInit, repeats: number): Promise<KeyboardEvent[]> {
    const events: KeyboardEvent[] = [];
    for (let i = 0; i <= repeats; i += 1) {
      const event = new KeyboardEvent('keydown', {
        bubbles: true,
        cancelable: true,
        repeat: i > 0,
        ...init,
      });
      events.push(event);
      await act(async () => {
        (document.activeElement ?? document.body).dispatchEvent(event);
        await new Promise((resolve) => setTimeout(resolve, 35));
      });
    }
    return events;
  }

  it('deletes one clip however long ⌥⌫ is held', async () => {
    await renderSurface(four());
    const events = await hold({ key: 'Backspace', code: 'Backspace', altKey: true }, 3);

    expect(callsTo('delete_clip')).toHaveLength(1);
    expect(screen.getAllByRole('option')).toHaveLength(3);
    // The repeats are still claimed: let through, ⌥⌫ would delete words in the search field.
    expect(events.every((event) => event.defaultPrevented)).toBe(true);
  });

  it('pastes once however long ↵ is held with the panel kept open', async () => {
    fake.settings['behavior.keepOpenAfterPaste'] = true;
    await renderSurface(four());
    await hold({ key: 'Enter', code: 'Enter' }, 3);

    expect(callsTo('paste_clip')).toHaveLength(1);
  });

  it('pastes once however long ⌘6 is held', async () => {
    fake.settings['behavior.keepOpenAfterPaste'] = true;
    await renderSurface([...four(), ...four().map((c) => ({ ...c, id: `${c.id}-b` }))]);
    await hold({ key: '6', code: 'Digit6', metaKey: true }, 3);

    expect(callsTo('paste_clip')).toHaveLength(1);
  });

  it('types nothing into the name however long ⌥R is held', async () => {
    // The press opens the rename, which unsubscribes the mode keymap — and that keymap was where
    // repeats were filtered, so the repeats of a held ⌥R went to the field the press had just
    // focused and typed "®®®" into the name.
    await renderSurface(four());
    const events = await hold({ key: '®', code: 'KeyR', altKey: true }, 3);

    expect(screen.getByLabelText('Name this clip')).toHaveValue('');
    expect(events.slice(1).every((event) => event.defaultPrevented)).toBe(true);
  });

  it('still walks the list while ↓ is held', async () => {
    await renderSurface(four());
    // The press and two repeats: three rows down.
    await hold({ key: 'ArrowDown', code: 'ArrowDown' }, 2);

    expect(selectedRow()).toHaveTextContent('fourth clip');
  });

  it('lets a held letter type into the search field', async () => {
    await renderSurface(four());
    const events = await hold({ key: 'a', code: 'KeyA' }, 2);
    expect(events.some((event) => event.defaultPrevented)).toBe(false);
  });
});

// ───────────────────────────────────────────────────────────────────────────
describe('search modes', () => {
  it('finds a scattered subsequence in fuzzy mode', async () => {
    const user = await renderSurface([RETRY, UNRELATED]);
    await user.type(searchField(), 'retbko');
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(1));
    expect(selectedRow()).toHaveTextContent('retry function with backoff');
  });

  it('switches mode live when the setting changes', async () => {
    const user = await renderSurface([RETRY, UNRELATED]);
    await user.type(searchField(), 'retbko');
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(1));

    // Exact mode cannot match a subsequence, so the same query finds nothing.
    emitMock('settings:changed', { key: 'clipboard.searchMode', value: 'exact' });
    await waitFor(() => expect(screen.queryAllByRole('option')).toHaveLength(0));
    // Clips is a scope, and an empty one says so and offers everything (design G8).
    expect(screen.getByText(/Nothing in Clips for 'retbko'/)).toBeInTheDocument();
  });

  it('matches a regular expression in regex mode', async () => {
    fake.settings['clipboard.searchMode'] = 'regex';
    const user = await renderSurface([RETRY, makeClip({ previewText: 'order 12345' })]);
    await user.type(searchField(), '\\d{5}');
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(1));
    expect(selectedRow()).toHaveTextContent('order 12345');
  });

  // A half-typed pattern is the normal state of typing one. It has to read as a
  // hint, not as a crashed panel.
  it('explains an incomplete regular expression instead of failing', async () => {
    fake.settings['clipboard.searchMode'] = 'regex';
    const user = await renderSurface([RETRY]);
    await user.type(searchField(), '(unclosed');

    expect(await screen.findByText(/Incomplete regular expression/)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: /Search mode/ })).toHaveAttribute(
      'data-invalid',
      'true',
    );
  });

  it('prefers a literal phrase over a subsequence in mixed mode', async () => {
    fake.settings['clipboard.searchMode'] = 'mixed';
    const literal = makeClip({ id: 'literal', previewText: 'ret now' });
    const scattered = makeClip({ id: 'scattered', previewText: 'rrrreeeetttt' });
    const user = await renderSurface([scattered, literal]);
    await user.type(searchField(), 'ret');

    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(2));
    expect(screen.getAllByRole('option')[0]).toHaveTextContent('ret now');
  });

  it('cycles and persists the mode from the chip', async () => {
    const user = await renderSurface([RETRY]);
    const chip = screen.getByRole('button', { name: 'Search mode: fuzzy' });
    await user.click(chip);

    await waitFor(() => expect(callsTo('set_setting')).toHaveLength(1));
    expect(callsTo('set_setting')[0]!.args).toEqual({
      key: 'clipboard.searchMode',
      value: 'regex',
    });
    expect(screen.getByRole('button', { name: 'Search mode: regex' })).toBeInTheDocument();
  });

  // Exact mode has identical semantics to the backend's own filter, so the
  // query is delegated over IPC — the path that scales to a 1,000,000-row cap.
  it('delegates exact-mode filtering to the backend', async () => {
    fake.settings['clipboard.searchMode'] = 'exact';
    const user = await renderSurface([RETRY, UNRELATED]);
    await user.type(searchField(), 'quarterly');

    await waitFor(() =>
      expect(callsTo('list_clips').some((c) => c.args.query === 'quarterly')).toBe(true),
    );
  });

  /**
   * The premise here was "never sends a fuzzy query to the backend, which would prefilter it
   * away", and it was right about the backend it was written against: the only filter was a
   * substring `LIKE` over `preview_text`, so `retbko` would have matched nothing and the
   * surface had to ask for an unfiltered page and narrow it itself.
   *
   * `store::search` implements fuzzy — and regex, and mixed — so withholding the query is now
   * the defect rather than the protection: it would mean fetching 5,000 rows on every
   * keystroke and matching them over a 4 KB preview that stops short of most of a document.
   *
   * It is asserted by waiting for the call rather than by inspecting the calls made so far,
   * because the fetch is debounced 60ms: the old form of this test passed against a backend
   * that *was* being sent the query, simply by reading `fake.calls` before the timer fired.
   */
  it('sends a fuzzy query to the backend, which implements fuzzy itself now', async () => {
    const user = await renderSurface([RETRY]);
    await user.type(searchField(), 'retbko');
    await waitFor(() =>
      expect(callsTo('list_clips').some((c) => c.args.query === 'retbko')).toBe(true),
    );
    expect(screen.getAllByRole('option')).toHaveLength(1);
  });

  /** The chip's own label, which is the only place the panel states its mode. */
  function shownSearchMode(): string {
    const chip = screen.getByRole('button', { name: /^Search mode: / });
    return chip.getAttribute('aria-label')!.replace('Search mode: ', '');
  }

  /** The mode the most recent request to the backend carried. */
  function requestedSearchMode(): unknown {
    return callsTo('list_clips').at(-1)!.args.mode;
  }

  /**
   * A request says which mode it is a search in.
   *
   * `list_clips` used to take only `query` and `limit` and read `clipboard.searchMode` off the
   * settings store on the Rust side, so nothing in a call recorded which mode it belonged to —
   * and the two sides could therefore disagree about one. This is asserted as a *relationship*
   * (the mode on the wire is the mode the chip is displaying, for each of the four in turn)
   * rather than against `'fuzzy'`, which the fixture settings ship and which would make it a
   * test that cannot fail.
   */
  it('names the mode it is searching in in every request', async () => {
    const user = await renderSurface([RETRY]);
    const seen: string[] = [];

    for (let i = 0; i < SEARCH_MODES.length; i++) {
      const shown = shownSearchMode();
      await waitFor(() => expect(requestedSearchMode()).toBe(shown));
      seen.push(shown);
      await user.click(screen.getByRole('button', { name: /^Search mode: / }));
    }

    // And the chip really did move through all four, so this is four claims rather than one
    // claim made four times.
    expect(new Set(seen).size).toBe(SEARCH_MODES.length);
  });

  /**
   * The race the argument exists to close.
   *
   * The chip writes `clipboard.searchMode` through `useSettings.setSetting`, which is
   * optimistic and fire-and-forget: local state flips at once and the refetch is 60 ms later.
   * While the mode was read on the Rust side, a write that had not committed by then meant the
   * backend answered the new query in the **old** mode — and the `settings:changed` that
   * followed carried a value the renderer already held, so no state changed and nothing
   * refetched again. The user was stranded on results from the mode they had just left.
   *
   * The write here does not merely lag, it *fails*, which is the same race at its limit and
   * the only version of it a test can pin deterministically. The assertion is a relationship:
   * the request carries the mode the panel is in, which is provably **not** the one the
   * backend's settings store holds.
   */
  it('searches in the mode just chosen even when the settings write never lands', async () => {
    fake.settings['clipboard.searchMode'] = 'exact';
    const user = await renderSurface([RETRY, UNRELATED]);
    // A subsequence, not a substring: exact cannot match it, fuzzy can.
    await user.type(searchField(), 'retbko');
    await waitFor(() => expect(screen.queryAllByRole('option')).toHaveLength(0));

    fake.failures.set('set_setting', 'settings store is busy');
    await user.click(screen.getByRole('button', { name: 'Search mode: exact' }));

    // The row comes back, which it can only do if the query was re-run in fuzzy…
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(1));
    expect(selectedRow()).toHaveTextContent('retry function with backoff');
    // …and the mode that reached the backend is the panel's, not the store's.
    expect(requestedSearchMode()).toBe(shownSearchMode());
    expect(requestedSearchMode()).not.toBe(fake.settings['clipboard.searchMode']);
  });

  /**
   * The double refuses what Rust refuses.
   *
   * A fake that is more permissive than production lets a caller pass here and fail against
   * the binary — AGENTS.md §1.5's corollary, and the `toggle_pin` trap that shipped "i can't
   * favourite items". `mode` is required on both sides, and an unrecognised value is named in
   * the rejection along with the ones that work, because "invalid mode" tells the next person
   * nothing about which spelling was wrong.
   */
  it('refuses a search whose mode it does not recognise, and one with no mode at all', async () => {
    await expect(
      fakeInvoke('list_clips', { query: 'retry', mode: 'fuzy', sort: 'firstCopiedAt', limit: 10 }),
    ).rejects.toThrow(/fuzy.*exact, fuzzy, regex, mixed/);
    await expect(fakeInvoke('list_clips', { query: 'retry', limit: 10 })).rejects.toThrow(
      /mode is required/,
    );
  });
});

// ───────────────────────────────────────────────────────────────────────────
describe('the search field is a real text field', () => {
  // Maccy closed ⌘A in the search field as wontfix (#311, #428) because NSMenu
  // could not host a text field. A webview gets it for free (§15.3, §15.5.8) —
  // the only way to squander that is to intercept the chords.
  it('is an <input type="text"> with focus', async () => {
    await renderSurface([RETRY]);
    const field = searchField();
    expect(field.tagName).toBe('INPUT');
    expect(field.type).toBe('text');
    expect(document.activeElement).toBe(field);
  });

  it('leaves ⌘A, ⌥←/→ and ⌘←/→ to the field', async () => {
    await renderSurface([makeClip({ previewText: 'first' }), makeClip({ previewText: 'second' })]);

    // Select all, and both flavours of word/line motion — the three chords
    // #311 and #428 asked for.
    expect(intercepts({ key: 'a', code: 'KeyA', metaKey: true })).toBe(false);
    expect(intercepts({ key: 'ArrowLeft', code: 'ArrowLeft', altKey: true })).toBe(false);
    expect(intercepts({ key: 'ArrowRight', code: 'ArrowRight', altKey: true })).toBe(false);
    expect(intercepts({ key: 'ArrowLeft', code: 'ArrowLeft', metaKey: true })).toBe(false);
    expect(intercepts({ key: 'ArrowRight', code: 'ArrowRight', metaKey: true })).toBe(false);

    // Nor the ordinary editing keys — ⌫ with something in the field to delete. In the Clips
    // scope's *empty* field ⌫ is the chip's (design G8), which `prefixes.test.tsx` holds.
    fireEvent.change(searchField(), { target: { value: 'x' } });
    expect(intercepts({ key: 'Backspace', code: 'Backspace' })).toBe(false);
    expect(intercepts({ key: 'a', code: 'KeyA' })).toBe(false);
    expect(intercepts({ key: 'c', code: 'KeyC', metaKey: true })).toBe(false);
    expect(intercepts({ key: 'v', code: 'KeyV', metaKey: true })).toBe(false);

    expect(document.activeElement).toBe(searchField());
    expect(callsTo('paste_clip')).toHaveLength(0);
  });

  it('claims exactly the chords it is documented to claim', async () => {
    await renderSurface([makeClip({ previewText: 'first' })]);

    expect(intercepts({ key: 'ArrowDown', code: 'ArrowDown' })).toBe(true);
    expect(intercepts({ key: 'ArrowUp', code: 'ArrowUp' })).toBe(true);
    expect(intercepts({ key: 'Enter', code: 'Enter' })).toBe(true);
    expect(intercepts({ key: 'Escape', code: 'Escape' })).toBe(true);
    // ⌘1 and ⌘5 as tab chords, ⌘6 as a paste chord — all claimed, by different
    // keymaps. See the ⌘6–⌘9 block.
    expect(intercepts({ key: '1', code: 'Digit1', metaKey: true })).toBe(true);
    expect(intercepts({ key: '5', code: 'Digit5', metaKey: true })).toBe(true);
    expect(intercepts({ key: '6', code: 'Digit6', metaKey: true })).toBe(true);
    expect(intercepts({ key: 'p', code: 'KeyP', altKey: true })).toBe(true);
    // ⌥⌫ costs the field its delete-previous-word. That is the user's real
    // Maccy binding (§7.4), and rebinding `hotkey.delete` gets it back.
    expect(intercepts({ key: 'Backspace', code: 'Backspace', altKey: true })).toBe(true);
    // ⌘Y is `hotkey.togglePreview`. It is *not* ⌃Space any more: macOS claims that for
    // switching input sources, so the panel never saw the key and the feature looked
    // absent. Asserting the new chord — and that the old one is left alone.
    expect(intercepts({ key: 'y', code: 'KeyY', metaKey: true })).toBe(true);
    expect(intercepts({ key: ' ', code: 'Space', ctrlKey: true })).toBe(false);
    // ⇥ marks for the stack and → opens the ⌘K panel, so both are claimed —
    // last, because → mounts the overlay and the overlay owns the keyboard from
    // then on.
    expect(intercepts({ key: 'Tab', code: 'Tab' })).toBe(true);
    expect(intercepts({ key: 'ArrowRight', code: 'ArrowRight' })).toBe(true);
  });

  it('types into the field rather than navigating', async () => {
    const user = await renderSurface([RETRY]);
    await user.type(searchField(), 'p1');
    expect(searchField().value).toBe('p1');
  });
});

// ───────────────────────────────────────────────────────────────────────────
describe('the preview pane', () => {
  const LONG = `START${'lorem ipsum dolor sit amet '.repeat(300)}END`;
  const long = makeClip({
    id: 'long',
    previewText: LONG,
    source: { bundleId: 'md.obsidian', appName: 'Obsidian' },
    copyCount: 4,
    flavors: [
      { uti: 'public.utf8-plain-text', byteSize: LONG.length as unknown as bigint, inline: true },
    ],
  });

  function previewBody(): HTMLElement {
    const body = document.querySelector('.dibs-hub-preview .dibs-detail-body');
    if (!body) throw new Error('the preview pane is not open');
    return body as HTMLElement;
  }

  it('is closed until the preview chord, and toggles back shut', async () => {
    const user = await renderSurface([long]);
    expect(document.querySelector('.dibs-hub-preview')).toBeNull();

    await user.keyboard('{Meta>}[KeyY]{/Meta}');
    expect(await screen.findByLabelText('Preview')).toBeInTheDocument();

    await user.keyboard('{Meta>}[KeyY]{/Meta}');
    await waitFor(() => expect(document.querySelector('.dibs-hub-preview')).toBeNull());
  });

  // The specific complaint that made ClipBook's author abandon Maccy (§15.4):
  // long text is truncated with an ellipsis and "just disapears".
  it('shows the full content with no ellipsis truncation', async () => {
    const user = await renderSurface([long]);
    await user.keyboard('{Meta>}[KeyY]{/Meta}');
    await screen.findByLabelText('Preview');

    const text = previewBody().textContent ?? '';
    expect(text).toContain(LONG);
    expect(text.length).toBeGreaterThan(8000);
    expect(text).toContain('END');
    expect(text).not.toContain('…');
  });

  it('keeps the preview text selectable', async () => {
    const user = await renderSurface([long]);
    await user.keyboard('{Meta>}[KeyY]{/Meta}');
    await screen.findByLabelText('Preview');

    // Set explicitly by `Detail`, because "text cannot be selected in the
    // preview" is the other half of the same complaint.
    expect(previewBody().getAttribute('style') ?? '').toMatch(/user-select:\s*text/);
  });

  it('carries the metadata that tells two similar clips apart', async () => {
    // `previewAutoOpen`, because the clip under test is an image and the preview chord now
    // takes an image to the full-size viewer instead of the pane. The metadata rows are
    // what this test is about, and they are the pane's.
    fake.settings['appearance.previewAutoOpen'] = true;
    await renderSurface([
      makeClip({
        previewText: 'a screenshot',
        kind: 'image',
        meta: { width: 1512, height: 982 },
        copyCount: 4,
        source: { bundleId: 'md.obsidian', appName: 'Obsidian' },
        firstCopiedAt: '2026-09-01T08:00:00.000Z',
        lastCopiedAt: '2026-09-14T09:30:00.000Z',
      }),
    ]);
    const pane = await screen.findByLabelText('Preview');

    for (const label of ['Kind', 'Source', 'First copied', 'Last copied', 'Copied', 'Size', 'Dimensions']) {
      expect(within(pane).getByText(label)).toBeInTheDocument();
    }
    expect(within(pane).getByText('Obsidian')).toBeInTheDocument();
    expect(within(pane).getByText('4 times')).toBeInTheDocument();
    expect(within(pane).getByText('1512 × 982')).toBeInTheDocument();
  });

  it('takes its width from appearance.previewWidth', async () => {
    fake.settings['appearance.previewWidth'] = 320;
    const user = await renderSurface([long]);
    await user.keyboard('{Meta>}[KeyY]{/Meta}');
    const pane = await screen.findByLabelText('Preview');
    expect(pane.style.getPropertyValue('--dibs-hub-preview-w')).toBe('320px');
  });

  it('follows the selection', async () => {
    const user = await renderSurface([
      makeClip({ previewText: 'first clip' }),
      makeClip({ previewText: 'second clip' }),
    ]);
    await user.keyboard('{Meta>}[KeyY]{/Meta}');
    await screen.findByLabelText('Preview');
    await user.keyboard('{ArrowDown}');
    await waitFor(() => expect(previewBody().textContent).toContain('second clip'));
  });

  // The store caps preview_text at 4 KB; a pane that silently shows 4 KB of a
  // 40 KB clip is the exact failure this pane exists to fix.
  it('says so when the store holds more than the preview index does', async () => {
    const user = await renderSurface([
      makeClip({
        previewText: 'x'.repeat(100),
        flavors: [
          { uti: 'public.utf8-plain-text', byteSize: 40_000 as unknown as bigint, inline: false },
        ],
      }),
    ]);
    await user.keyboard('{Meta>}[KeyY]{/Meta}');
    expect(await screen.findByText(/more is stored than the preview index holds/)).toBeInTheDocument();
  });
});

// ───────────────────────────────────────────────────────────────────────────
describe('the degraded banner', () => {
  it('appears when accessibility is denied, without blocking the panel', async () => {
    fake.accessibilityGranted = false;
    await renderSurface([RETRY]);

    const banner = await screen.findByText(/Paste-back is off/);
    expect(banner).toBeInTheDocument();
    // Non-modal: no dialog role, and the search field still owns focus.
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    expect(document.activeElement).toBe(searchField());
    expect(screen.getAllByRole('option').length).toBeGreaterThan(0);
  });

  it('explains how to restore paste-back', async () => {
    fake.accessibilityGranted = false;
    await renderSurface([RETRY]);
    expect(await screen.findByText(/Accessibility/)).toBeInTheDocument();
  });

  /**
   * Shipped reading `press ⌘Vyourself to paste it`, and a user reported it from the running
   * app. JSX does not collapse a newline between an ELEMENT and the text after it into a
   * space — it strips it — so `<kbd>⌘V</kbd>` at the end of one line and `yourself` at the
   * start of the next render with nothing between them. A newline between two TEXT segments
   * does collapse, which is why the sibling layout branch is unaffected and why reading the
   * source does not reveal this.
   *
   * Asserted on `textContent` rather than with `findByText`, because the `<kbd>` splits the
   * sentence across text nodes and every matcher that searches a single node would pass over
   * the defect. The negative assertion is the one that fails on the old code.
   */
  it('puts a space between the ⌘V key and the word after it', async () => {
    fake.accessibilityGranted = false;
    await renderSurface([RETRY]);
    const banner = (await screen.findByText(/Paste-back is off/)).closest('.dibs-hub-banner');
    expect(banner).not.toBeNull();
    expect(banner!.textContent).toContain('press ⌘V yourself to paste it');
    expect(banner!.textContent).not.toContain('⌘Vyourself');
  });

  it('is absent when accessibility is granted', async () => {
    await renderSurface([RETRY]);
    await waitFor(() => expect(callsTo('paste_readiness')).toHaveLength(1));
    expect(screen.queryByText(/Paste-back is off/)).not.toBeInTheDocument();
  });

  // "We could not ask" is not the same as "the answer is no" — accusing the
  // user of a missing permission because an IPC call failed is its own bug.
  it('stays silent when the permission cannot be determined', async () => {
    fake.unimplemented.add('paste_readiness');
    await renderSurface([RETRY]);
    await waitFor(() => expect(callsTo('paste_readiness')).toHaveLength(1));
    expect(screen.queryByText(/Paste-back is off/)).not.toBeInTheDocument();
  });

  it('appears live when the permission is revoked while the panel is open', async () => {
    await renderSurface([RETRY]);
    emitMock('perm:accessibility-changed', { granted: false });
    expect(await screen.findByText(/Paste-back is off/)).toBeInTheDocument();
  });

  it('tells the user the paste turned into a copy', async () => {
    fake.accessibilityGranted = false;
    const user = await renderSurface([RETRY]);
    await screen.findByText(/Paste-back is off/);

    await user.keyboard('{Enter}');
    expect(await screen.findByText(/Copied — press ⌘V/)).toBeInTheDocument();
  });

  /**
   * The second reason paste-back fails, which no permission fixes.
   *
   * `com.apple.keylayout.Turkmen` ships with macOS and the Turkmen alphabet has no `v`,
   * so `Paster::paste_key()` refuses and there is no ⌘V to send. The banner has to name
   * the layout: "paste failed" sends this user to System Settings for a grant they
   * already have, which is §1.1's defect wearing a different hat.
   */
  it('names the layout when no key on it types v', async () => {
    fake.layoutWithoutV = 'Turkmen';
    await renderSurface([RETRY]);

    expect(await screen.findByText(/Turkmen/)).toBeInTheDocument();
    expect(screen.getByText(/No key on it types/)).toBeInTheDocument();
    // The fix that would not help must not be offered.
    expect(screen.queryByText(/Privacy & Security/)).not.toBeInTheDocument();
  });

  it('says the layout and not the permission when both are wrong', async () => {
    // A real machine can be both, and the precedence is a judgement: granting
    // Accessibility leaves paste-back exactly as broken, so leading with it would send
    // the user to System Settings and back for nothing. `pasteStateFrom` holds the rule.
    fake.accessibilityGranted = false;
    fake.layoutWithoutV = 'Turkmen';
    await renderSurface([RETRY]);

    expect(await screen.findByText(/Turkmen/)).toBeInTheDocument();
    expect(screen.queryByText(/Privacy & Security/)).not.toBeInTheDocument();
  });

  it('names the layout in the toast when ↵ turns into a copy', async () => {
    fake.layoutWithoutV = 'Turkmen';
    const user = await renderSurface([RETRY]);
    await screen.findByText(/Turkmen/);

    await user.keyboard('{Enter}');
    // "press ⌘V yourself" is useless advice on a layout with no `v`, so the toast says
    // the route that does work. Matched on the toast's own opening words rather than on
    // "Edit menu", which the banner above it also says.
    expect(await screen.findByText(/^Copied — the Turkmen layout/)).toBeInTheDocument();
  });

  it('re-reads as the panel comes back, because a layout switch has no event', async () => {
    // ⌘Space changes the answer and macOS announces it to nothing the webview can hear.
    // Without this the banner would be right once and then stale — the same defect
    // pointed the other way, since a banner claiming paste cannot work while it can is
    // still a claim the user acts on.
    await renderSurface([RETRY]);
    await waitFor(() => expect(callsTo('paste_readiness')).toHaveLength(1));
    expect(screen.queryByText(/Turkmen/)).not.toBeInTheDocument();

    fake.layoutWithoutV = 'Turkmen';
    emitMock('surface:shown', { surface: 'clipboard' });

    expect(await screen.findByText(/Turkmen/)).toBeInTheDocument();
  });
});

// ───────────────────────────────────────────────────────────────────────────
describe('pins', () => {
  const pinnedA = makeClip({ id: 'pa', previewText: 'pinned alpha', pinned: true, pinAlias: 'a' });
  const pinnedB = makeClip({ id: 'pb', previewText: 'pinned beta', pinned: true, pinAlias: 'b' });
  const plain = makeClip({ id: 'plain', previewText: 'ordinary clip' });

  it('shows pinned clips in their own section, above the history', async () => {
    await renderSurface([pinnedA, pinnedB, plain]);
    const section = screen.getByRole('region', { name: 'Pinned clips' });
    expect(within(section).getAllByRole('option')).toHaveLength(2);
    expect(within(section).getByText(/pinned alpha/)).toBeInTheDocument();
    expect(within(section).queryByText(/ordinary/)).not.toBeInTheDocument();
  });

  it('labels each alias with the chord that invokes it', async () => {
    await renderSurface([pinnedA, plain]);
    expect(screen.getByText('⌥A')).toBeInTheDocument();
  });

  it('navigates out of the pinned section and into the history', async () => {
    const user = await renderSurface([pinnedA, pinnedB, plain]);
    expect(selectedRow()).toHaveTextContent('pinned alpha');
    await user.keyboard('{ArrowDown}{ArrowDown}');
    expect(selectedRow()).toHaveTextContent('ordinary clip');
  });

  // Maccy #307: pins eat the list. Collapsing has to remove them from the
  // navigable sequence too, or ↓ still walks through invisible rows.
  it('collapses, and drops the pins out of navigation when it does', async () => {
    const user = await renderSurface([pinnedA, pinnedB, plain]);
    await user.click(screen.getByRole('button', { name: /Pinned/ }));

    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(1));
    expect(selectedRow()).toHaveTextContent('ordinary clip');
    expect(screen.getByRole('button', { name: /Pinned/ })).toHaveAttribute('aria-expanded', 'false');
  });

  it('budgets its own height rather than growing without limit', async () => {
    fake.settings['appearance.pinnedSectionMaxRows'] = 2;
    const many = Array.from({ length: 8 }, (_, i) =>
      makeClip({ id: `p${i}`, previewText: `pin ${i}`, pinned: true }),
    );
    await renderSurface([...many, plain]);

    const list = document.querySelector('.dibs-hub-pins-list') as HTMLElement;
    // Two rows of whatever a row currently is. Derived rather than written as `88px`,
    // because the row height now follows `appearance.textSize` — a literal here would
    // make this test fail on a change to the *default font size*, which is not what it is
    // about.
    const rowHeight = textMetrics(defaultFakeSettings()['appearance.textSize'] as number)
      .rowHeight;
    expect(list.style.maxHeight).toBe(`${rowHeight * 2}px`);
  });

  it('pins and unpins with the configured chord', async () => {
    const user = await renderSurface([plain]);
    await user.keyboard('{Alt>}[KeyP]{/Alt}');
    await waitFor(() => expect(callsTo('toggle_pin')).toHaveLength(1));
    /**
     * Both spellings of the clip's id.
     *
     * Tauri camelCases command arguments, so `commands.rs`'s `clip_id` is
     * `clipId` on the wire — while `src/ipc/mock.ts` (the `dev:web` harness,
     * orchestrator-owned) still reads `args.id`. Sending both satisfies either
     * backend, and serde drops the key a command does not declare. See
     * `clipboardIpc.clipRef`, and the stream report for the `mock.ts` change that
     * retires it.
     */
    // With the pin it means (`clips::pin_to`; the UI re-check, #9).
    expect(callsTo('toggle_pin')[0]!.args).toEqual({ clipId: 'plain', id: 'plain', pinned: true });
    expect(await screen.findByText('Pinned.')).toBeInTheDocument();
  });

  it('follows the clip into the pinned section rather than the row number', async () => {
    const user = await renderSurface([
      makeClip({ id: 'first', previewText: 'first clip' }),
      makeClip({ id: 'second', previewText: 'second clip' }),
    ]);
    await user.keyboard('{ArrowDown}');
    expect(selectedRow()).toHaveTextContent('second clip');

    await user.keyboard('{Alt>}[KeyP]{/Alt}');
    // 'second clip' has just moved to the top as a pin; the selection follows it.
    await waitFor(() => expect(selectedRow()).toHaveTextContent('second clip'));
  });

  it('pastes a pin by its ⌥<alias>', async () => {
    const user = await renderSurface([pinnedA, pinnedB, plain]);
    await user.keyboard('{Alt>}[KeyB]{/Alt}');
    await waitFor(() => expect(callsTo('paste_clip')).toHaveLength(1));
    expect(callsTo('paste_clip')[0]!.args).toMatchObject({ id: 'pb' });
  });

  it('honours a rebound pin chord', async () => {
    fake.settings['hotkey.pin'] = 'Cmd+Shift+K';
    const user = await renderSurface([plain]);
    await user.keyboard('{Alt>}[KeyP]{/Alt}');
    expect(callsTo('toggle_pin')).toHaveLength(0);

    await user.keyboard('{Meta>}{Shift>}[KeyK]{/Shift}{/Meta}');
    await waitFor(() => expect(callsTo('toggle_pin')).toHaveLength(1));
  });

  /**
   * The bug the user actually hit, and the reason a missing command must reach the
   * screen.
   *
   * `toggle_pin` was not in `lib.rs`'s `generate_handler!` for most of this
   * surface's life, so on the native app every pin rejected with Tauri's
   * "Command toggle_pin not found" — and it *was* in `src/ipc/mock.ts`, so
   * `npm run dev:web` pinned happily and nobody noticed. Spec §10: the panel says
   * so, with the backend's own words.
   */
  it('reports a pin that the backend could not do, rather than doing nothing', async () => {
    fake.unimplemented.add('toggle_pin');
    const user = await renderSurface([makeClip({ id: 'nopin', previewText: 'ordinary clip' })]);

    await user.keyboard('{Alt>}[KeyP]{/Alt}');
    expect(await screen.findByText(/Pin failed: unhandled command 'toggle_pin'/)).toBeInTheDocument();
    // ...and the row is still there and still unpinned, rather than optimistically
    // drawn as pinned against a store that never agreed.
    expect(screen.queryByRole('region', { name: 'Pinned clips' })).toBeNull();
  });

  it('reports a store failure with the real message', async () => {
    fake.failures.set('toggle_pin', 'database is locked');
    const user = await renderSurface([makeClip({ id: 'locked', previewText: 'ordinary clip' })]);

    await user.keyboard('{Alt>}[KeyP]{/Alt}');
    expect(await screen.findByText(/Pin failed: database is locked/)).toBeInTheDocument();
  });

  /**
   * Built fresh, not from the shared consts above.
   *
   * `toggle_pin` mutates the clip objects the fake serves, so a `pinned` flag from
   * an earlier test leaks into a later one — and these tests read the control's
   * *label*, which flips between "Pin" and "Unpin" with that flag. Same reason
   * the ⌘K describe block builds its clips per test.
   */
  it('pins from the row control, which is the mouse half of the chord', async () => {
    const user = await renderSurface([makeClip({ id: 'fresh', previewText: 'ordinary clip' })]);
    const row = screen.getAllByRole('option')[0]!;

    await user.click(within(row).getByRole('button', { name: /^Pin this clip/ }));
    await waitFor(() => expect(callsTo('toggle_pin')).toHaveLength(1));
    expect(callsTo('toggle_pin')[0]!.args).toEqual({ clipId: 'fresh', id: 'fresh', pinned: true });
    // The row pastes on click; the control inside it must not.
    expect(callsTo('paste_clip')).toHaveLength(0);
  });

  it('pins once on a double-click, and says what the pin is now — never pins twice (final hunt 040 #3)', async () => {
    // A double-click is two clicks: two toggles, each read as the row stood before either landed,
    // pinned the clip twice and said "Pinned." twice. The second click of a double-click is not a
    // second press of the ★.
    const user = await renderSurface([makeClip({ id: 'twice', previewText: 'double-clicked clip' })]);
    const row = screen.getAllByRole('option')[0]!;

    // The first toggle held with Rust, as a real round trip holds it, so the row is still the one
    // clicked when the second click lands (in jsdom the pinned row would otherwise have moved).
    const release = holdCommand('toggle_pin');
    await user.dblClick(within(row).getByRole('button', { name: /^Pin this clip/ }));
    release();
    expect(await screen.findByText('Pinned.')).toBeInTheDocument();
    // A second toggle would be sent once the first had answered (`clipEdits`): let the queue run
    // dry — microtask turns, not a clock — before counting.
    await act(async () => {
      for (let turn = 0; turn < 10; turn += 1) await Promise.resolve();
    });
    expect(callsTo('toggle_pin')).toHaveLength(1);
    expect(within(screen.getAllByRole('option')[0]!).getByRole('button', { name: /^Unpin this clip/ })).toBeInTheDocument();
  });

  it('acts on the row the control is drawn on, not on the selection', async () => {
    const user = await renderSurface([
      makeClip({ id: 'first', previewText: 'first clip' }),
      makeClip({ id: 'second', previewText: 'second clip' }),
    ]);
    expect(selectedRow()).toHaveTextContent('first clip');

    const second = screen.getAllByRole('option')[1]!;
    await user.click(within(second).getByRole('button', { name: /^Pin this clip/ }));

    await waitFor(() => expect(callsTo('toggle_pin')).toHaveLength(1));
    expect(callsTo('toggle_pin')[0]!.args).toMatchObject({ clipId: 'second' });
  });

  it('unpins from the row control, and shows the control as pressed', async () => {
    const user = await renderSurface([
      makeClip({ id: 'already', previewText: 'already pinned', pinned: true }),
    ]);
    const section = screen.getByRole('region', { name: 'Pinned clips' });
    const control = within(section).getByRole('button', { name: /^Unpin this clip/ });
    expect(control).toHaveAttribute('aria-pressed', 'true');

    await user.click(control);
    await waitFor(() => expect(callsTo('toggle_pin')).toHaveLength(1));
    // An unpin, said as one (`clips::pin_to`).
    expect(callsTo('toggle_pin')[0]!.args).toEqual({ clipId: 'already', id: 'already', pinned: false });
  });
});

// ───────────────────────────────────────────────────────────────────────────
describe('delete', () => {
  it('deletes the selected clip with the configured chord', async () => {
    const user = await renderSurface([
      makeClip({ id: 'one', previewText: 'first clip' }),
      makeClip({ id: 'two', previewText: 'second clip' }),
    ]);
    await user.keyboard('{Alt>}[Backspace]{/Alt}');

    await waitFor(() => expect(callsTo('delete_clip')).toHaveLength(1));
    expect(callsTo('delete_clip')[0]!.args).toEqual({ clipId: 'one', id: 'one' });
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(1));
    expect(selectedRow()).toHaveTextContent('second clip');
  });

  it('does not leave the selection past the end after deleting the last row', async () => {
    const user = await renderSurface([makeClip({ id: 'only', previewText: 'only clip' })]);
    await user.keyboard('{Alt>}[Backspace]{/Alt}');
    await waitFor(() => expect(screen.queryAllByRole('option')).toHaveLength(0));
    expect(screen.getByText('Nothing copied yet')).toBeInTheDocument();
  });
});

// ───────────────────────────────────────────────────────────────────────────
describe('row rendering per kind', () => {
  it('draws a swatch for a colour clip', async () => {
    await renderSurface([makeClip({ kind: 'color', previewText: 'rgb(34 197 94)' })]);
    const swatch = screen.getByRole('img', { name: 'Colour rgb(34 197 94)' });
    expect(swatch.style.background).toContain('rgb(34, 197, 94)');
  });

  it('does not draw a swatch for content that is not a colour', async () => {
    await renderSurface([makeClip({ kind: 'color', previewText: 'not a colour' })]);
    expect(screen.queryByRole('img')).not.toBeInTheDocument();
  });

  it('splits a file path so the filename survives truncation', async () => {
    await renderSurface([
      makeClip({ kind: 'file', previewText: '/Users/you/src/dibs/src-tauri/Cargo.toml' }),
    ]);
    expect(screen.getByText('/Users/you/src/dibs/src-tauri/')).toHaveClass('dibs-hub-file-dir');
    expect(screen.getByText('Cargo.toml')).toHaveClass('dibs-hub-file-base');
  });

  it('shows image dimensions and a thumbnail placeholder', async () => {
    await renderSurface([
      makeClip({ kind: 'image', previewText: 'Screenshot.png', meta: { width: 1512, height: 982 } }),
    ]);
    expect(screen.getByText('1512 × 982')).toBeInTheDocument();
    expect(document.querySelector('.dibs-hub-thumb-empty')).toBeInTheDocument();
  });

  it('makes newlines and tabs visible', async () => {
    await renderSurface([makeClip({ previewText: 'first\tsecond\nthird' })]);
    const row = screen.getByRole('option');
    expect(row.textContent).toContain('⇥');
    expect(row.textContent).toContain('⏎');
  });

  it('collapses whitespace instead when the setting is off', async () => {
    fake.settings['appearance.showSpecialSymbols'] = false;
    await renderSurface([makeClip({ previewText: 'first\tsecond\nthird' })]);
    const row = screen.getByRole('option');
    expect(row.textContent).not.toContain('⏎');
    expect(row.textContent).toContain('first second third');
  });

  it('shows the source app only when appearance.showApplicationIcons is on', async () => {
    await renderSurface([makeClip({ source: { bundleId: 'md.obsidian', appName: 'Obsidian' } })]);
    expect(screen.queryByTitle('Obsidian')).not.toBeInTheDocument();

    emitMock('settings:changed', { key: 'appearance.showApplicationIcons', value: true });
    expect(await screen.findByTitle('Obsidian')).toHaveTextContent('OB');
  });

  it('shows a copy count only when a clip has been copied more than once', async () => {
    await renderSurface([
      makeClip({ previewText: 'once', copyCount: 1 }),
      makeClip({ previewText: 'thrice', copyCount: 3 }),
    ]);
    expect(screen.getByText('×3')).toBeInTheDocument();
    expect(screen.queryByText('×1')).not.toBeInTheDocument();
  });
});

// ───────────────────────────────────────────────────────────────────────────
describe('chrome', () => {
  it('counts the items in the footer', async () => {
    await renderSurface([RETRY, UNRELATED]);
    expect(screen.getByText('2 items')).toBeInTheDocument();
  });

  it('reports how many of the history matched while searching', async () => {
    const user = await renderSurface([RETRY, UNRELATED]);
    await user.type(searchField(), 'retf');
    expect(await screen.findByText(/1 item of 2/)).toBeInTheDocument();
  });

  it('hides the footer when appearance.showFooter is off', async () => {
    fake.settings['appearance.showFooter'] = false;
    await renderSurface([RETRY, UNRELATED]);
    expect(screen.queryByText('2 items')).not.toBeInTheDocument();
  });

  it('hides the title and the search field when their settings are off', async () => {
    fake.settings['appearance.showTitle'] = false;
    fake.settings['appearance.showSearch'] = false;
    await renderSurface([RETRY]);
    expect(screen.queryByText('Dibs')).not.toBeInTheDocument();
    expect(screen.queryByLabelText('Search clipboard history')).not.toBeInTheDocument();
  });

  it('shows the configured chords as footer hints', async () => {
    fake.settings['hotkey.pin'] = 'Cmd+Shift+K';
    await renderSurface([RETRY]);
    // Apple's canonical modifier order is ⌃⌥⇧⌘.
    expect(screen.getByText('⇧⌘K')).toBeInTheDocument();
    expect(screen.getByText('⌘Y')).toBeInTheDocument();
  });

  it('says so when nothing has been copied', async () => {
    await renderSurface([]);
    expect(await screen.findByText('Nothing copied yet')).toBeInTheDocument();
  });

  // Spec §10: never swallow the real message. "No matches" and "the backend is
  // unreachable" look identical otherwise, and only one is the user's fault.
  it('surfaces an IPC failure with a way to retry', async () => {
    fake.failures.set('list_clips', 'database is locked');
    fake.clips = [RETRY];
    const user = userEvent.setup();
    render(<ClipboardSurface initialMode="clips" />);

    expect(await screen.findByText(/Could not read the clipboard history/)).toBeInTheDocument();
    expect(screen.getByText('database is locked')).toBeInTheDocument();

    fake.failures.delete('list_clips');
    await user.click(screen.getByRole('button', { name: 'Try again' }));
    expect(await screen.findByRole('option')).toBeInTheDocument();
  });
});

// ───────────────────────────────────────────────────────────────────────────
/**
 * The ⌘K overlay, mounted inside this surface.
 *
 * `ActionsPanel` itself is Stream G's and is tested there; these are the host's
 * side of the contract — that `→` reaches it, that `hotkey.actions` is an
 * in-panel accelerator rather than a global grab, and above all that **the host
 * keymap is suspended while the overlay is up**. Two document-level keymaps over
 * one keystroke is the failure mode Stream G called out by name, and it is
 * invisible in a screenshot: ⎋ closing the overlay *and* the window looks like
 * one press doing one thing until you notice the app has gone.
 */
describe('the ⌘K action panel', () => {
  /**
   * Built per test, not shared.
   *
   * `toggle_pin` mutates the clip objects the fake serves, and these tests press
   * the host's pin and delete chords on purpose — to prove they are *not*
   * reaching the host. A shared array would let a regression in the suspension
   * scribble on the next test's fixtures, and the failure would surface three
   * tests later as a wrong badge position.
   */
  function threeClips(): Clip[] {
    return [
      makeClip({ id: 'one', previewText: 'first clip' }),
      makeClip({ id: 'two', previewText: 'second clip' }),
      makeClip({ id: 'three', previewText: 'third clip' }),
    ];
  }

  /**
   * Which modifier `CmdOrCtrl` resolves to here — Command on the desktop,
   * Control under jsdom, which reports no platform. Asked of the parser so the
   * assertion stays about the binding rather than about the test runner.
   */
  const PRIMARY: 'Meta' | 'Control' = parseAccelerator('CmdOrCtrl+A')?.meta ? 'Meta' : 'Control';
  const ACTIONS_CHORD = `{${PRIMARY}>}[KeyK]{/${PRIMARY}}`;

  function overlay(): HTMLElement | null {
    return document.querySelector('.dibs-actions-root[data-variant="overlay"]');
  }

  async function openPanel(user: UserEvent, keys = '{ArrowRight}'): Promise<HTMLElement> {
    await user.keyboard(keys);
    await waitFor(() => expect(overlay()).not.toBeNull());
    // The registry arrives a microtask later; wait for it so a later assertion
    // is not racing the panel's first paint.
    await screen.findByLabelText('Search actions');
    return overlay()!;
  }

  /** The clipboard list's own rows, never the overlay's action rows. */
  function clipRows(): HTMLElement[] {
    const main = document.querySelector('.dibs-hub-main');
    if (!main) throw new Error('the clipboard list is not rendered');
    return within(main as HTMLElement).queryAllByRole('option');
  }

  it('opens over the list on →, with the selected clip as the noun', async () => {
    const user = await renderSurface(threeClips());
    await user.keyboard('{ArrowDown}');
    const panel = await openPanel(user);

    expect(within(panel).getByText('second clip')).toBeInTheDocument();
    // An overlay, not a fourth window: nothing was asked to be shown, and the
    // host window was not hidden either.
    expect(callsTo('hide_surface')).toHaveLength(0);
    expect(fake.calls.every((c) => c.cmd !== 'show_surface')).toBe(true);
    // The clipboard list is still mounted underneath, which is what makes it an
    // overlay rather than a replacement.
    expect(clipRows().length).toBe(3);
  });

  /**
   * The verbs on offer are the ones Rust's `applies_to` accepts for this clip.
   *
   * The panel used to narrow a context-free catalogue by the kinds each verb *prefers*, which
   * is all a descriptor can carry — so it offered "Sort lines" on a one-line clip and "Base64
   * encode" on an image, and Rust refused each when it was chosen.
   */
  it('offers only the verbs that apply to the clip, as Rust decides', async () => {
    fake.actions = [
      ...fake.actions,
      { id: 'lines.sort', title: 'Sort lines', kind: 'clip', appliesToKinds: ['text'] },
    ];
    fake.appliesTo['lines.sort'] = (clip) => clip.previewText.includes('\n');
    const user = await renderSurface([
      makeClip({ id: 'one-line', previewText: 'just the one line' }),
      makeClip({ id: 'two-lines', previewText: 'first\nsecond' }),
    ]);

    let panel = await openPanel(user);
    expect(await within(panel).findByText('Trim whitespace')).toBeInTheDocument();
    expect(within(panel).queryByText('Sort lines')).toBeNull();
    expect(callsTo('list_actions').map((call) => call.args)).toContainEqual({ clipId: 'one-line' });

    // The positive control: on a clip with lines to sort, it is there.
    await user.keyboard('{Escape}');
    await waitFor(() => expect(overlay()).toBeNull());
    await user.keyboard('{ArrowDown}');
    panel = await openPanel(user);
    expect(await within(panel).findByText('Sort lines')).toBeInTheDocument();
  });

  it('does not open with nothing selected, and leaves → to the search field', async () => {
    await renderSurface([]);
    expect(intercepts({ key: 'ArrowRight', code: 'ArrowRight' })).toBe(false);
    expect(overlay()).toBeNull();
  });

  // §15.5.8: ⌥→ and ⌘→ are the field's word and line motions, and ⇧→ its
  // selection. Only bare → is the verb key.
  it('leaves the modified arrows to the field', async () => {
    await renderSurface(threeClips());
    expect(intercepts({ key: 'ArrowRight', code: 'ArrowRight', altKey: true })).toBe(false);
    expect(intercepts({ key: 'ArrowRight', code: 'ArrowRight', metaKey: true })).toBe(false);
    expect(intercepts({ key: 'ArrowRight', code: 'ArrowRight', shiftKey: true })).toBe(false);
    expect(overlay()).toBeNull();
  });

  it('opens on hotkey.actions without ever registering a global shortcut', async () => {
    const user = await renderSurface(threeClips());
    await openPanel(user, ACTIONS_CHORD);

    // The whole reason it is in-panel: ⌘K is Slack's quick switcher, VS Code's
    // chord prefix and every browser's search bar. Apple Shortcuts' own commands
    // (`shortcuts_*`, `src-tauri/src/shortcuts/`) are a feature, not a key: the
    // panel asks for the library's status on every open, in every tab.
    expect(fake.calls.filter((c) => /shortcut/i.test(c.cmd) && !c.cmd.startsWith('shortcuts_')).map((c) => c.cmd)).toEqual([]);
  });

  it('honours a rebound hotkey.actions, and only that binding', async () => {
    fake.settings['hotkey.actions'] = 'Alt+K';
    const user = await renderSurface(threeClips());

    await user.keyboard(ACTIONS_CHORD);
    expect(overlay()).toBeNull();

    // ⌥K is also a candidate ⌥<letter> pin alias; the configured chord wins.
    await openPanel(user, '{Alt>}[KeyK]{/Alt}');
    expect(callsTo('paste_clip')).toHaveLength(0);
  });

  // ── The suspended host keymap ───────────────────────────────────────────

  it('does not let ⎋ close the panel and the window at once', async () => {
    const user = await renderSurface(threeClips());
    await openPanel(user);

    await user.keyboard('{Escape}');
    await waitFor(() => expect(overlay()).toBeNull());
    // The host's Escape hides the clipboard window. If both keymaps had been
    // live, this one press would have taken the whole panel with it.
    expect(callsTo('hide_surface')).toHaveLength(0);
  });

  it('gives the search field its focus back once the panel closes', async () => {
    const user = await renderSurface(threeClips());
    const panel = await openPanel(user);
    expect(document.activeElement).toBe(within(panel).getByLabelText('Search actions'));

    await user.keyboard('{Escape}');
    await waitFor(() => expect(overlay()).toBeNull());
    // Otherwise focus lands on <body> and the clipboard's keymap works while its
    // typing goes nowhere.
    expect(document.activeElement).toBe(searchField());
    await user.type(searchField(), 'second');
    await waitFor(() => expect(clipRows()).toHaveLength(1));
  });

  it('gives the host keymap back once the panel closes', async () => {
    const user = await renderSurface(threeClips());
    await openPanel(user);
    await user.keyboard('{Escape}');
    await waitFor(() => expect(overlay()).toBeNull());

    await escapeDropsTheChip(user);
    await user.keyboard('{Escape}');
    await waitFor(() => expect(callsTo('hide_surface')).toHaveLength(1));
    expect(callsTo('hide_surface')[0]!.args).toEqual({ surface: 'clipboard' });
  });

  it('does not handle ⇥ twice, which would mark and instantly unmark', async () => {
    const user = await renderSurface(threeClips());
    const panel = await openPanel(user);

    await user.keyboard('{Tab}');
    await waitFor(() => expect(callsTo('stack_mark')).toHaveLength(1));
    expect(callsTo('stack_mark')[0]!.args).toEqual({ clipId: 'one' });
    // The visible consequence of a double mark: `stack_mark` is a toggle, so the
    // second call empties the stack and the bar never appears.
    expect(await within(panel).findByText('1 marked')).toBeInTheDocument();
  });

  it('suspends the rest of the host keymap too, not just the shared chords', async () => {
    const user = await renderSurface(threeClips());
    await openPanel(user);

    await user.keyboard('{Alt>}[Backspace]{/Alt}');
    await user.keyboard('{Alt>}[KeyP]{/Alt}');
    await user.keyboard(`{${PRIMARY}>}2{/${PRIMARY}}`);
    await user.keyboard('{Meta>}[KeyY]{/Meta}');

    expect(callsTo('delete_clip')).toHaveLength(0);
    expect(callsTo('toggle_pin')).toHaveLength(0);
    expect(callsTo('paste_clip')).toHaveLength(0);
    expect(document.querySelector('.dibs-hub-preview')).toBeNull();
    // Still up: none of those reached the host, and none of them closed it.
    expect(overlay()).not.toBeNull();
  });

  // ── Stacks from the clipboard list ──────────────────────────────────────

  it('marks the selected clip with ⇥ and badges it with its position', async () => {
    const user = await renderSurface(threeClips());

    await user.keyboard('{Tab}');
    await waitFor(() => expect(callsTo('stack_mark')).toHaveLength(1));
    expect(callsTo('stack_mark')[0]!.args).toEqual({ clipId: 'one' });
    expect(await screen.findByText('Marked — 1 item in the stack.')).toBeInTheDocument();
    expect(within(clipRows()[0]!).getByTitle('Marked — position 1 in the stack')).toBeInTheDocument();

    await user.keyboard('{ArrowDown}{Tab}');
    await waitFor(() =>
      expect(within(clipRows()[1]!).getByTitle('Marked — position 2 in the stack')).toBeInTheDocument(),
    );
    // The first clip keeps its place; ⌘⇧V pastes in mark order.
    expect(within(clipRows()[0]!).getByTitle('Marked — position 1 in the stack')).toBeInTheDocument();
  });

  it('unmarks on a second ⇥', async () => {
    const user = await renderSurface(threeClips());
    await user.keyboard('{Tab}');
    await waitFor(() => expect(screen.getAllByTitle(/Marked — position/)).toHaveLength(1));

    await user.keyboard('{Tab}');
    await waitFor(() => expect(screen.queryAllByTitle(/Marked — position/)).toHaveLength(0));
    expect(await screen.findByText('Unmarked.')).toBeInTheDocument();
  });

  it('claims ⇥ rather than letting it move focus out of the search field', async () => {
    await renderSurface(threeClips());
    expect(intercepts({ key: 'Tab', code: 'Tab' })).toBe(true);
    expect(document.activeElement).toBe(searchField());
  });

  // The host and the overlay hold separate copies of a state that lives in Rust.
  // Without a re-read on close, a mark made inside the overlay leaves the rows
  // drawing badges for a stack that no longer exists.
  it('re-reads the stack when the overlay closes', async () => {
    const user = await renderSurface(threeClips());

    await user.keyboard('{Tab}');
    await waitFor(() => expect(screen.getAllByTitle(/Marked — position/)).toHaveLength(1));

    const panel = await openPanel(user);
    // The overlay reads the same backend state, so it already knows about the
    // mark the list made.
    expect(await within(panel).findByText('1 marked')).toBeInTheDocument();

    // Toggling it off inside the overlay is the divergence the host cannot see.
    await user.keyboard('{Tab}');
    await waitFor(() => expect(callsTo('stack_mark')).toHaveLength(2));

    await user.keyboard('{Escape}');
    await waitFor(() => expect(overlay()).toBeNull());
    await waitFor(() => expect(screen.queryAllByTitle(/Marked — position/)).toHaveLength(0));
  });

  // ── Before the Rust lands ───────────────────────────────────────────────

  it('opens and stays usable when the action registry command is missing', async () => {
    fake.unimplemented.add('list_actions');
    const user = await renderSurface(threeClips());
    await user.keyboard('{ArrowRight}');

    // The panel says so, with the backend's real message (§10) — it does not
    // throw, and it does not take the clipboard list down with it.
    expect(await screen.findByText(/Could not load the actions/)).toBeInTheDocument();
    expect(screen.getByText(/unhandled command 'list_actions'/)).toBeInTheDocument();
    expect(clipRows().length).toBe(3);

    await user.keyboard('{Escape}');
    await waitFor(() => expect(overlay()).toBeNull());
    expect(callsTo('hide_surface')).toHaveLength(0);
  });

  it('reports a missing stack command instead of failing silently', async () => {
    fake.unimplemented.add('stack_mark');
    const user = await renderSurface(threeClips());
    await user.keyboard('{Tab}');

    expect(await screen.findByText(/Mark failed: unhandled command 'stack_mark'/)).toBeInTheDocument();
    expect(screen.queryAllByTitle(/Marked — position/)).toHaveLength(0);
    expect(clipRows().length).toBe(3);
  });

  it('draws no badges at all when the stack backend is absent', async () => {
    fake.unimplemented.add('stack_state');
    await renderSurface(threeClips());
    await waitFor(() => expect(callsTo('stack_state').length).toBeGreaterThan(0));
    expect(screen.queryAllByTitle(/Marked — position/)).toHaveLength(0);
  });

  // ── The clip the overlay is about ───────────────────────────────────────

  it('keeps acting on the clip → was pressed on, not on the row number', async () => {
    const user = await renderSurface(threeClips());
    await user.keyboard('{ArrowDown}{ArrowDown}');
    const panel = await openPanel(user);
    expect(within(panel).getByText('third clip')).toBeInTheDocument();

    // A clip copied while the overlay is open pushes every row down by one.
    fake.clips = [makeClip({ id: 'new', previewText: 'just copied' }), ...threeClips()];
    emitMock('clip:added', fake.clips[0]!);
    await waitFor(() => expect(clipRows().length).toBe(4));

    expect(within(overlay()!).getByText('third clip')).toBeInTheDocument();
  });

  it('stays open when a search filters its clip out of the list — the clip still exists', async () => {
    // Seen on CI, timed: → pressed while a search was still landing opened the overlay on the
    // row then selected (the row the user could see), and the answer — which did not include
    // that row — closed it ten milliseconds later. Filtered out is not deleted.
    const user = await renderSurface(threeClips());
    await openPanel(user);
    expect(within(overlay()!).getByText('first clip')).toBeInTheDocument();

    // The query changing under the overlay, the way a debounced search lands.
    fireEvent.change(searchField(), { target: { value: 'third' } });
    await waitFor(() => expect(clipRows().length).toBe(1));

    expect(overlay()).not.toBeNull();
    expect(within(overlay()!).getByText('first clip')).toBeInTheDocument();
  });

  it('still closes when the history is cleared underneath it', async () => {
    const user = await renderSurface(threeClips());
    await openPanel(user);

    emitMock('history:cleared', null);
    await waitFor(() => expect(overlay()).toBeNull());
  });

  it('closes when the clip it was opened on is deleted underneath it', async () => {
    const user = await renderSurface(threeClips());
    await openPanel(user);

    emitMock('clip:removed', { id: 'one' });
    await waitFor(() => expect(overlay()).toBeNull());
    // And it does not come back when the list reloads.
    await waitFor(() => expect(clipRows().length).toBe(2));
    expect(overlay()).toBeNull();
  });

  it('offers → in the footer, because nothing else says the verbs exist', async () => {
    await renderSurface(threeClips());
    expect(screen.getByText('actions')).toBeInTheDocument();
  });
});

// ───────────────────────────────────────────────────────────────────────────
describe('live backend events', () => {
  it('picks up a clip copied while the panel is open', async () => {
    await renderSurface([RETRY]);
    fake.clips = [makeClip({ id: 'new', previewText: 'just copied' }), RETRY];
    emitMock('clip:added', fake.clips[0]!);
    expect(await screen.findByText(/just copied/)).toBeInTheDocument();
  });

  it('removes a clip the backend evicted', async () => {
    await renderSurface([RETRY, UNRELATED]);
    emitMock('clip:removed', { id: 'retry' });
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(1));
  });

  it('empties the list when the history is cleared', async () => {
    await renderSurface([RETRY, UNRELATED]);
    emitMock('history:cleared', null);
    expect(await screen.findByText('Nothing copied yet')).toBeInTheDocument();
  });
});

// ───────────────────────────────────────────────────────────────────────────
/**
 * Hover preview — "when i hover over an item, i should see a preview of it to
 * the side, same as maccy."
 *
 * The composition rule under test is **the pointer proposes, the keyboard
 * decides**: hover chooses what the pane describes and nothing else, and any
 * keyboard navigation takes the pane straight back. The two things a naive
 * `onMouseMove → setPreviewed` gets wrong are both here — swapping on rows the
 * pointer merely crossed, and being dragged back to a stationary mouse while the
 * user is arrowing.
 *
 * Coordinates are dispatched explicitly rather than through `user.hover`, which
 * reports `clientX/clientY` of 0 for every element: the coordinates *are* the
 * mechanism that tells travel from a re-dispatch, so a test that left them at
 * zero would be testing nothing.
 */
describe('the hover preview', () => {
  const clips = [
    makeClip({ id: 'a', previewText: 'first clip' }),
    makeClip({ id: 'b', previewText: 'second clip' }),
    makeClip({ id: 'c', previewText: 'third clip' }),
    makeClip({ id: 'd', previewText: 'fourth clip' }),
  ];

  function previewText(): string {
    const body = document.querySelector('.dibs-hub-preview .dibs-detail-body');
    if (!body) throw new Error('the preview pane is not open');
    return body.textContent ?? '';
  }

  /** Render, open the pane, and wait for it to be describing the selection. */
  async function withPreview(history = clips): Promise<UserEvent> {
    const user = await renderSurface(history);
    await user.keyboard('{Meta>}[KeyY]{/Meta}');
    await screen.findByLabelText('Preview');
    return user;
  }

  /** Real pointer travel onto a row, at coordinates it has not been at before. */
  function moveTo(index: number, y: number): void {
    fireEvent.mouseMove(screen.getAllByRole('option')[index]!, { clientX: 40, clientY: y });
  }

  const settled = () => new Promise((resolve) => setTimeout(resolve, HOVER_SETTLE_MS * 2));

  it('describes the hovered row, not the selected one', async () => {
    await withPreview();
    expect(previewText()).toContain('first clip');

    moveTo(2, 120);
    await waitFor(() => expect(previewText()).toContain('third clip'));
  });

  it('says that the pane is following the pointer rather than the selection', async () => {
    await withPreview();
    const pane = screen.getByLabelText('Preview');
    expect(pane).toHaveAttribute('data-from-hover', 'false');

    moveTo(2, 120);
    await waitFor(() => expect(pane).toHaveAttribute('data-from-hover', 'true'));
  });

  /**
   * The reason hover is a second cursor instead of moving the selection.
   *
   * Rows used to call `onSelect` from `onMouseMove`, which meant the row ↵ pasted
   * — and the row `hotkey.delete` deleted — was wherever the mouse happened to be
   * resting, not the row the user had chosen. A preview cursor cannot do that.
   */
  it('never moves the selection, so ↵ still pastes the row the user chose', async () => {
    const user = await withPreview();
    await user.keyboard('{ArrowDown}');
    expect(selectedRow()).toHaveTextContent('second clip');

    moveTo(3, 160);
    await waitFor(() => expect(previewText()).toContain('fourth clip'));

    // The highlight has not moved...
    expect(selectedRow()).toHaveTextContent('second clip');
    // ...and neither has what ↵ acts on.
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('paste_clip')).toHaveLength(1));
    expect(callsTo('paste_clip')[0]!.args).toMatchObject({ id: 'b' });
  });

  /**
   * Flicker. Getting from the search field to row four crosses rows two and
   * three; a pane that redrew its full content at each crossing would strobe.
   * Only the row the pointer comes to rest on wins.
   */
  it('ignores rows the pointer merely crossed on its way past', async () => {
    await withPreview();

    moveTo(1, 60);
    moveTo(2, 100);
    moveTo(3, 160);

    // Synchronously after the burst: nothing has settled, so the pane is still
    // describing the selection rather than any of the three rows just crossed.
    expect(previewText()).toContain('first clip');

    await waitFor(() => expect(previewText()).toContain('fourth clip'));
  });

  /**
   * The keyboard wins, twice over.
   *
   * `↓` hands the pane back immediately — no waiting out a settle timer — and the
   * `mousemove` the browser re-dispatches at unchanged coordinates when the list
   * scrolls beneath a stationary pointer is not travel and does not count.
   * Without the second half, holding `↓` would drag the preview back to the mouse
   * on every row.
   */
  it('is reclaimed by the keyboard, and not stolen back by a stationary pointer', async () => {
    const user = await withPreview();

    moveTo(3, 160);
    await waitFor(() => expect(previewText()).toContain('fourth clip'));

    await user.keyboard('{ArrowDown}');
    expect(previewText()).toContain('second clip');

    // The pointer has not moved; only what is underneath it has. A `mousemove` at
    // the coordinates it is already at must not re-hover.
    fireEvent.mouseMove(screen.getAllByRole('option')[0]!, { clientX: 40, clientY: 160 });
    await settled();
    expect(previewText()).toContain('second clip');
  });

  it('hands the pane back when the pointer leaves the list', async () => {
    await withPreview();
    moveTo(2, 120);
    await waitFor(() => expect(previewText()).toContain('third clip'));

    fireEvent.mouseLeave(screen.getByRole('listbox', { name: 'Clipboard history' }));
    await waitFor(() => expect(previewText()).toContain('first clip'));
  });

  /**
   * Hover is remembered as a clip id, not a row number.
   *
   * A remembered index would name a different clip the moment the list changed,
   * so the pane's content would change with the pointer completely still — which
   * is worse than losing the hover.
   */
  it('falls back to the selection when the hovered clip leaves the list', async () => {
    await withPreview();
    moveTo(2, 120);
    await waitFor(() => expect(previewText()).toContain('third clip'));

    emitMock('clip:removed', { id: 'c' });
    await waitFor(() => expect(previewText()).toContain('first clip'));
  });

  /**
   * The hover lets go when the list moves under a still pointer.
   *
   * ⌥P, ⌥R and ⌥S act on the hovered row — the one the preview describes. Nothing cleared the
   * hover when the rows moved and the pointer did not: a scroll, a copy landing above, a trip to
   * another tab, a hide and a reopen. The browser's re-dispatched `mousemove` is ignored on
   * purpose (it is not travel), so the hover went on naming a clip that was no longer under the
   * pointer, and the chord pinned, named or hid that one.
   */
  describe('when the list moves under a still pointer', () => {
    const fresh = () => [
      makeClip({ id: 'a', previewText: 'first clip' }),
      makeClip({ id: 'b', previewText: 'second clip' }),
      makeClip({ id: 'c', previewText: 'third clip' }),
      makeClip({ id: 'd', previewText: 'fourth clip' }),
    ];

    async function hoveringTheFourth(): Promise<UserEvent> {
      const user = await withPreview(fresh());
      moveTo(3, 160);
      await waitFor(() => expect(previewText()).toContain('fourth clip'));
      return user;
    }

    async function pinChordPins(): Promise<string> {
      const before = callsTo('toggle_pin').length;
      fireEvent.keyDown(searchField(), { key: 'π', code: 'KeyP', altKey: true });
      await waitFor(() => expect(callsTo('toggle_pin')).toHaveLength(before + 1));
      return String(callsTo('toggle_pin').at(-1)!.args.clipId);
    }

    it('lets go when a copy lands above the hovered row', async () => {
      await hoveringTheFourth();
      fake.clips = [makeClip({ id: 'new', previewText: 'just copied' }), ...fake.clips];
      act(() => emitMock('clip:added', fake.clips[0]!));
      await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(5));

      // Back to the selection — still the top of the list, which is now the new copy
      // (`cursor.ts`: the top stays the top).
      expect(previewText()).toContain('just copied');
      expect(await pinChordPins()).toBe('new');
    });

    it('lets go when the list scrolls under the pointer', async () => {
      await hoveringTheFourth();
      fireEvent.scroll(screen.getByRole('listbox', { name: 'Clipboard history' }));

      await waitFor(() => expect(previewText()).toContain('first clip'));
      expect(await pinChordPins()).toBe('a');
    });

    it('lets go on a trip to another tab', async () => {
      const user = await hoveringTheFourth();
      await user.keyboard('{Meta>}1{/Meta}');
      await user.keyboard('{Meta>}2{/Meta}');

      await waitFor(() => expect(previewText()).toContain('first clip'));
      expect(await pinChordPins()).toBe('a');
    });

    it('lets go when the window is hidden and shown again', async () => {
      await hoveringTheFourth();
      act(() => {
        emitMock('surface:hidden', { surface: 'clipboard' });
        emitMock('surface:shown', { surface: 'clipboard' });
      });

      await waitFor(() => expect(previewText()).toContain('first clip'));
      expect(await pinChordPins()).toBe('a');
    });
  });

  it('does the same from the pinned section, which shares the sequence', async () => {
    await withPreview([makeClip({ id: 'p', previewText: 'pinned clip', pinned: true }), ...clips]);
    expect(previewText()).toContain('pinned clip');

    // `getAllByRole('option')` spans both scroll areas — the pinned section is
    // first in document order — so the history rows are queried within their own
    // listbox rather than by a flat index.
    const history = screen.getByRole('listbox', { name: 'Clipboard history' });
    fireEvent.mouseMove(within(history).getAllByRole('option')[0]!, { clientX: 40, clientY: 100 });
    await waitFor(() => expect(previewText()).toContain('first clip'));

    const pins = screen.getByRole('region', { name: 'Pinned clips' });
    fireEvent.mouseMove(within(pins).getAllByRole('option')[0]!, { clientX: 40, clientY: 30 });
    await waitFor(() => expect(previewText()).toContain('pinned clip'));
  });
});

// ───────────────────────────────────────────────────────────────────────────
/**
 * Images — "for images, i don't see a thumbnail of them, also no preview when
 * selected, or hovered over."
 *
 * The row and the pane both draw `meta.thumbnail` when it is there. The
 * interesting half is when it is not: the capture pipeline only started writing
 * that key recently, so most existing image clips will never have one, and a
 * broken-image glyph would read as a broken app rather than as a missing
 * thumbnail.
 */
describe('image clips', () => {
  beforeEach(() => {
    // The pane opens by itself, because on an image the preview *chord* now opens the
    // full-size viewer instead. `previewAutoOpen` is a real shipped setting, so this is a
    // supported route rather than a test-only door.
    fake.settings['appearance.previewAutoOpen'] = true;
  });

  const withThumb = makeClip({
    id: 'shot',
    kind: 'image',
    previewText: 'Screenshot.png',
    meta: { width: 1512, height: 982, thumbnail: PIXEL },
  });
  const withoutThumb = makeClip({
    id: 'bare',
    kind: 'image',
    previewText: 'Old screenshot.png',
    meta: { width: 800, height: 600 },
  });

  /**
   * Open the preview *pane* on an image.
   *
   * Not via `hotkey.togglePreview` any more: on an image that chord now goes straight to
   * the full-size viewer, because "the current small previews are too small in most
   * cases" and a 400pt sidebar cannot show a screenshot of a screen. The pane is still
   * where an image appears when it opens by itself — on hover, or with
   * `appearance.previewAutoOpen` — so that is the route these tests take.
   */
  async function openPreview(_user: UserEvent): Promise<HTMLElement> {
    return screen.findByLabelText('Preview');
  }

  it('draws the thumbnail in the row', async () => {
    await renderSurface([withThumb]);
    const img = screen.getAllByRole('option')[0]!.querySelector('img.dibs-hub-thumb');
    expect(img).not.toBeNull();
    expect(img).toHaveAttribute('src', PIXEL);
  });

  /**
   * The pane asks for real pixels; the row's thumbnail is ~48px.
   *
   * Two commands on purpose: the thumbnail rides along in `meta_json` for every
   * row of every `list_clips`, so it is bounded, and blowing it up to pane width
   * would look like a bad preview. `get_clip_image` fetches the original for
   * exactly one clip.
   */
  it('fetches the full-resolution image for the preview', async () => {
    const FULL = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUg==';
    fake.clipImages = { shot: FULL };
    const user = await renderSurface([withThumb]);
    const pane = await openPreview(user);

    await waitFor(() =>
      expect(pane.querySelector('img.dibs-hub-preview-image')).toHaveAttribute('src', FULL),
    );
    expect(callsTo('get_clip_image')[0]!.args).toMatchObject({ clipId: 'shot' });
    // ...and it is no longer wearing the "this is only the thumbnail" cap.
    expect(pane.querySelector('img.dibs-hub-preview-image-thumb')).toBeNull();
  });

  // A build with no `get_clip_image` — every build before this week — still gets a
  // preview, just a small sharp one rather than a blurry upscale.
  it('falls back to the thumbnail, at thumbnail size, when there is no full image', async () => {
    fake.unimplemented.add('get_clip_image');
    const user = await renderSurface([withThumb]);
    const pane = await openPreview(user);

    const img = pane.querySelector('img.dibs-hub-preview-image')!;
    expect(img).toHaveAttribute('src', PIXEL);
    expect(img.className).toContain('dibs-hub-preview-image-thumb');
  });

  it('draws a placeholder rather than a broken image when there is none', async () => {
    await renderSurface([withoutThumb]);
    const row = screen.getAllByRole('option')[0]!;
    expect(row.querySelector('img')).toBeNull();
    expect(row.querySelector('.dibs-hub-thumb-empty')).not.toBeNull();
  });

  // Spec §10: never a silent blank. "Was never stored" and "would not decode"
  // have different answers, so the pane says which.
  it('explains an absent thumbnail in the preview instead of showing nothing', async () => {
    const user = await renderSurface([withoutThumb]);
    const pane = await openPreview(user);

    const note = within(pane).getByRole('img', { name: /No image data stored/ });
    expect(note).toHaveTextContent('No image data stored for this clip.');
    // The dimensions survived even though the pixels did not, so the pane can
    // still tell two screenshots apart.
    expect(note).toHaveTextContent('800 × 600');
    expect(note).toHaveTextContent('Paste the clip to get the original.');
  });

  it('falls back to the placeholder when a stored thumbnail will not decode', async () => {
    const user = await renderSurface([
      makeClip({
        id: 'bad',
        kind: 'image',
        previewText: 'Corrupt.png',
        meta: { thumbnail: 'data:image/png;base64,!!!' },
      }),
    ]);
    const pane = await openPreview(user);

    fireEvent.error(pane.querySelector('img.dibs-hub-preview-image')!);
    expect(await within(pane).findByText(/could not be decoded/)).toBeInTheDocument();
  });

  it('refuses a thumbnail that is not a data URL', async () => {
    // It reaches an `<img src>`, so a remote URL would let a clip's metadata make
    // a network request and leak which clips were looked at.
    await renderSurface([
      makeClip({ kind: 'image', meta: { thumbnail: 'https://example.invalid/leak.png' } }),
    ]);
    const row = screen.getAllByRole('option')[0]!;
    expect(row.querySelector('img')).toBeNull();
    expect(row.querySelector('.dibs-hub-thumb-empty')).not.toBeNull();
  });
});

// ───────────────────────────────────────────────────────────────────────────
/**
 * Naming a clip — "give them names, so if i have a token/apikey for example, i
 * want to be able to give it a name, not just favourite the item and then it is
 * there as some random text."
 *
 * The name lives in `meta.label`, never in `pinAlias`: that field is
 * contractually a *single character* invoked with ⌥<alias> (`contracts.rs`), and
 * a sentence in it would silently kill the ⌥-jump. See `clipLabel`.
 */
describe('naming a clip', () => {
  /**
   * Factories, not shared consts: `set_clip_label` writes `meta.label` on the
   * very object the fake serves, so a name set by one test would arrive in the
   * next one already applied — and half of these assert on its *absence*.
   */
  const token = () => makeClip({ id: 'tok', previewText: 'sk-live-8f2b91c04ad7e6' });
  const named = () =>
    makeClip({
      id: 'named',
      previewText: 'sk-live-8f2b91c04ad7e6',
      pinned: true,
      meta: { label: 'Prod deploy token' },
    });

  function nameField(): HTMLInputElement {
    return screen.getByLabelText('Name this clip') as HTMLInputElement;
  }

  it('opens an inline editor on the selected clip with hotkey.rename', async () => {
    const user = await renderSurface([token()]);
    await user.keyboard('{Alt>}[KeyR]{/Alt}');
    expect(nameField()).toBeInTheDocument();
    // On the row, not in a dialog — you name the clip while looking at it.
    expect(nameField().closest('[role="option"]')).not.toBeNull();
  });

  it('saves the name on ↵ and shows it on the row', async () => {
    const user = await renderSurface([token()]);
    await user.keyboard('{Alt>}[KeyR]{/Alt}');
    await user.type(nameField(), 'Prod deploy token{Enter}');

    await waitFor(() => expect(callsTo('set_clip_label')).toHaveLength(1));
    expect(callsTo('set_clip_label')[0]!.args).toEqual({ clipId: 'tok', id: 'tok', label: 'Prod deploy token' });
    expect(await screen.findByText('Named “Prod deploy token”.')).toBeInTheDocument();

    const row = screen.getAllByRole('option')[0]!;
    expect(row.querySelector('.dibs-hub-name')).toHaveTextContent('Prod deploy token');
  });

  // The whole point: the name is the headline, the raw text is still there but
  // secondary. Hiding the content would make two differently-named copies of one
  // token indistinguishable.
  it('shows the name prominently and the raw text secondarily', async () => {
    await renderSurface([named()]);
    const row = screen.getAllByRole('option')[0]!;
    expect(row.querySelector('.dibs-hub-name')).toHaveTextContent('Prod deploy token');
    expect(row.querySelector('.dibs-hub-name-sub')).toHaveTextContent('sk-live-8f2b91c04ad7e6');
  });

  it('titles the preview with the name and lists it in the metadata', async () => {
    const user = await renderSurface([named()]);
    await user.keyboard('{Meta>}[KeyY]{/Meta}');
    const pane = await screen.findByLabelText('Preview');

    expect(pane.querySelector('.dibs-detail-title')).toHaveTextContent('Prod deploy token');
    expect(within(pane).getByText('Name')).toBeInTheDocument();
    // The kind has not been lost, it has just stopped being the title.
    expect(within(pane).getByText('Kind')).toBeInTheDocument();
  });

  // A name you cannot search for is decoration. It is also the one string in a
  // clip the user wrote themselves, so it is the one they will type.
  it('is searchable, and the match is highlighted in the name', async () => {
    const user = await renderSurface([named(), makeClip({ previewText: 'unrelated' })]);
    await user.type(searchField(), 'deploy');

    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(1));
    const row = screen.getAllByRole('option')[0]!;
    const mark = within(row).getByText('deploy');
    expect(mark.tagName).toBe('MARK');
    expect(mark.closest('.dibs-hub-name')).not.toBeNull();
  });

  it('cancels on ⎋ without writing anything', async () => {
    const user = await renderSurface([token()]);
    await user.keyboard('{Alt>}[KeyR]{/Alt}');
    await user.type(nameField(), 'oops');
    await user.keyboard('{Escape}');

    await waitFor(() => expect(screen.queryByLabelText('Name this clip')).toBeNull());
    expect(callsTo('set_clip_label')).toHaveLength(0);
    // ⎋ cancelled the rename; it did *not* also take the window down.
    expect(callsTo('hide_surface')).toHaveLength(0);
  });

  it('clears the name when the field is emptied', async () => {
    const user = await renderSurface([named()]);
    await user.keyboard('{Alt>}[KeyR]{/Alt}');
    await user.clear(nameField());
    await user.keyboard('{Enter}');

    await waitFor(() => expect(callsTo('set_clip_label')).toHaveLength(1));
    expect(callsTo('set_clip_label')[0]!.args).toEqual({ clipId: 'named', id: 'named', label: null });
    expect(await screen.findByText('Name cleared.')).toBeInTheDocument();
  });

  /**
   * The host keymap has to stand down, exactly as it does for the ⌘K overlay. It
   * claims ↵, ⎋, `hotkey.pin`, `hotkey.delete` and every bare ⌥<letter> — which
   * is most of what typing a name needs.
   */
  it('keeps the panel chords out of the field while it is open', async () => {
    const user = await renderSurface([token()]);
    await user.keyboard('{Alt>}[KeyR]{/Alt}');

    await user.keyboard('{Alt>}[KeyP]{/Alt}');
    await user.keyboard('{Alt>}[Backspace]{/Alt}');
    await user.keyboard('{Meta>}[KeyY]{/Meta}');

    expect(callsTo('toggle_pin')).toHaveLength(0);
    expect(callsTo('delete_clip')).toHaveLength(0);
    expect(document.querySelector('.dibs-hub-preview')).toBeNull();
    expect(nameField()).toBeInTheDocument();
  });

  it('gives the search field its focus back afterwards', async () => {
    const user = await renderSurface([token()]);
    await user.keyboard('{Alt>}[KeyR]{/Alt}');
    expect(document.activeElement).toBe(nameField());

    await user.keyboard('{Escape}');
    await waitFor(() => expect(document.activeElement).toBe(searchField()));
    // Otherwise the keymap works and the typing goes nowhere.
    await user.keyboard('{ArrowDown}');
    expect(selectedRow()).toBeInTheDocument();
  });

  it('starts a rename from the row control too', async () => {
    const user = await renderSurface([token()]);
    const row = screen.getAllByRole('option')[0]!;

    await user.click(within(row).getByRole('button', { name: /^Name this clip/ }));
    expect(nameField()).toBeInTheDocument();
    // The row pastes on click; the control inside it must not.
    expect(callsTo('paste_clip')).toHaveLength(0);
  });

  // Spec §10. A rename that looks saved and is gone after the next reload is
  // worse than one that visibly could not be saved.
  it('reports a missing set_clip_label rather than pretending it worked', async () => {
    fake.unimplemented.add('set_clip_label');
    const user = await renderSurface([token()]);
    await user.keyboard('{Alt>}[KeyR]{/Alt}');
    await user.type(nameField(), 'Prod deploy token{Enter}');

    expect(
      await screen.findByText(/Could not name this clip: unhandled command 'set_clip_label'/),
    ).toBeInTheDocument();
    expect(screen.getAllByRole('option')[0]!.querySelector('.dibs-hub-name')).toBeNull();
  });

  /**
   * A rename cannot outlive its clip. The keymap is unsubscribed while the field
   * is open, so a field that vanished with its row would leave a panel that had
   * silently stopped responding to the keyboard.
   */
  it('closes itself if the clip is deleted underneath it', async () => {
    const user = await renderSurface([token(), UNRELATED]);
    await user.keyboard('{Alt>}[KeyR]{/Alt}');

    emitMock('clip:removed', { id: 'tok' });
    await waitFor(() => expect(screen.queryByLabelText('Name this clip')).toBeNull());

    // ...and the keymap is back.
    await escapeDropsTheChip(user);
    await user.keyboard('{Escape}');
    await waitFor(() => expect(callsTo('hide_surface')).toHaveLength(1));
  });

  /**
   * `pinAlias` is a single character invoked with ⌥<alias>, so it cannot hold a
   * name — but a backend that put one there anyway should still render it, rather
   * than dropping the user's name on the floor.
   */
  it('renders a name a backend stored in pinAlias, without breaking ⌥-jumps', async () => {
    const user = await renderSurface([
      makeClip({ id: 'long', previewText: 'secret', pinned: true, pinAlias: 'Staging key' }),
      makeClip({ id: 'short', previewText: 'other', pinned: true, pinAlias: 'b' }),
    ]);
    expect(screen.getAllByRole('option')[0]!.querySelector('.dibs-hub-name')).toHaveTextContent(
      'Staging key',
    );
    // A word is not a chord, so it gets no ⌥ badge — and the real single-letter
    // alias still fires.
    expect(screen.queryByText('⌥STAGING KEY')).toBeNull();
    await user.keyboard('{Alt>}[KeyB]{/Alt}');
    await waitFor(() => expect(callsTo('paste_clip')).toHaveLength(1));
    expect(callsTo('paste_clip')[0]!.args).toMatchObject({ id: 'short' });
  });

  /**
   * A hide is not a decision about the name.
   *
   * The field commits on blur, which is right for a click elsewhere in the panel (Finder does
   * the same). But the window going away blurs it too — the panel resigns key before Rust
   * sends `surface:hidden` — and that saved whatever was half typed. Naming pins, so a
   * dismissed rename pinned the clip under a fragment of a name. Now a blur with the window
   * itself unfocused saves nothing, and the hide closes the field: cancelled.
   */
  it('saves nothing when the window goes away mid-name', async () => {
    const user = await renderSurface([token()]);
    await user.keyboard('{Alt>}[KeyR]{/Alt}');
    await user.type(nameField(), 'Prod dep');

    const hasFocus = vi.spyOn(document, 'hasFocus').mockReturnValue(false);
    fireEvent.blur(nameField());
    act(() => emitMock('surface:hidden', { surface: 'clipboard' }));
    hasFocus.mockRestore();

    await waitFor(() => expect(screen.queryByLabelText('Name this clip')).toBeNull());
    expect(callsTo('set_clip_label')).toHaveLength(0);
    expect(callsTo('toggle_pin')).toHaveLength(0);
  });

  it('says on the next show that the name being typed was not saved', async () => {
    // The hide cancelled the rename without a word, so a name half typed was just gone when
    // the panel came back.
    const user = await renderSurface([token()]);
    await user.keyboard('{Alt>}[KeyR]{/Alt}');
    await user.type(nameField(), 'Prod dep');

    const hasFocus = vi.spyOn(document, 'hasFocus').mockReturnValue(false);
    fireEvent.blur(nameField());
    act(() => emitMock('surface:hidden', { surface: 'clipboard' }));
    hasFocus.mockRestore();
    await waitFor(() => expect(screen.queryByLabelText('Name this clip')).toBeNull());

    act(() => emitMock('surface:shown', { surface: 'clipboard' }));
    expect(
      await screen.findByText('The name you were typing, “Prod dep”, was not saved.'),
    ).toBeInTheDocument();
    expect(callsTo('set_clip_label')).toHaveLength(0);
  });

  it('says nothing about a rename the window hid before anything was typed', async () => {
    const user = await renderSurface([token()]);
    await user.keyboard('{Alt>}[KeyR]{/Alt}');
    expect(nameField()).toBeInTheDocument();

    act(() => emitMock('surface:hidden', { surface: 'clipboard' }));
    await waitFor(() => expect(screen.queryByLabelText('Name this clip')).toBeNull());
    act(() => emitMock('surface:shown', { surface: 'clipboard' }));

    await act(() => new Promise((resolve) => setTimeout(resolve, 20)));
    expect(screen.queryByText(/was not saved/)).toBeNull();
  });

  it('still saves the name on a click elsewhere in the panel', async () => {
    const user = await renderSurface([token()]);
    await user.keyboard('{Alt>}[KeyR]{/Alt}');
    await user.type(nameField(), 'Prod deploy token');

    // The window still has focus; only the field lost it.
    fireEvent.blur(nameField());

    await waitFor(() => expect(callsTo('set_clip_label')).toHaveLength(1));
    expect(callsTo('set_clip_label')[0]!.args).toMatchObject({ label: 'Prod deploy token' });
  });
});

// ───────────────────────────────────────────────────────────────────────────
/**
 * The footer, at the width the panel actually ships at.
 *
 * The geometry half of "the bottom is cut off" is a stylesheet fix and is
 * documented where it lives (`clipboard.css`, "The window box") — jsdom applies
 * no CSS, so there is no layout here to measure and a regex over the stylesheet
 * text would break on whitespace rather than on behaviour.
 *
 * What *is* checkable here is the other half. Every hint used to be hidden below
 * 520px, i.e. at the shipped 450px width — so in the app as it runs, nothing on
 * screen ever said that pinning or naming a clip was possible, which is a large
 * part of why the user reported being unable to favourite anything. Only the two
 * longest hints are dropped now, and this pins down which.
 */
describe('the footer at panel width', () => {
  function hint(label: string): HTMLElement {
    const found = [...document.querySelectorAll<HTMLElement>('.dibs-hub-hint')].find((el) =>
      (el.textContent ?? '').includes(label),
    );
    if (!found) throw new Error(`no footer hint for ${label}`);
    return found;
  }

  it('keeps paste, pin, name and actions at 450px', async () => {
    await renderSurface([RETRY]);
    for (const label of ['paste', 'pin', 'name', 'actions']) {
      expect(hint(label)).not.toHaveAttribute('data-optional');
    }
  });

  it('drops only the longest hint at 450px', async () => {
    await renderSurface([RETRY]);
    expect(hint('preview')).toHaveAttribute('data-optional');
  });

  it('names the configured chord for each, not a hardcoded one', async () => {
    fake.settings['hotkey.rename'] = 'Cmd+Shift+R';
    await renderSurface([RETRY]);
    expect(hint('name')).toHaveTextContent('⇧⌘R');
  });
});

// ───────────────────────────────────────────────────────────────────────────
/**
 * The footer action bar — "there should be some menu items at the bottom of the
 * main pane... Preferences, About, Clear, Quit".
 *
 * Every one of those four used to be reachable only through the menu bar item,
 * which can be invisible for three reasons the app cannot detect. So the bar is a
 * second route to all four, and it is deliberately *not* gated on
 * `appearance.showFooter` — that preference turns off counts and hints, and must
 * not double as the switch that removes the only way to reach Preferences.
 *
 * Two things here are load-bearing rather than cosmetic:
 *
 * 1. **Clear asks first, and the safe answer is the default.** Naming a clip pins
 *    it (`store::clips::set_label` sets `pinned` in the same transaction), so the
 *    pinned set is in practice the set of credentials the user saved on purpose.
 *    A confirmation that quietly destroyed those would be the worst bug this
 *    panel could have, so `keepPinned: true` is what the focused button sends and
 *    `keepPinned: false` needs its own, differently-worded press.
 * 2. **The host keymap stands down while a sheet is open**, exactly as it does
 *    for the ⌘K overlay and the rename field. With it live, ↵ on a focused
 *    "Clear unpinned" would paste a clip and ⎋ would dismiss the sheet *and* hide
 *    the window.
 */
describe('the footer action bar', () => {
  function bar(): HTMLElement {
    const el = document.querySelector('.dibs-hub-actionbar');
    if (!el) throw new Error('the footer action bar is not rendered');
    return el as HTMLElement;
  }

  function action(name: string): HTMLElement {
    return within(bar()).getByRole('button', { name });
  }

  /**
   * A key at whatever currently has focus.
   *
   * Not `userEvent`: several of these assertions are about focus *moving* inside
   * a `keydown` handler, and userEvent runs focus emulation of its own around
   * ⇥ in particular. A raw bubbling event is what the browser actually delivers.
   */
  function press(init: KeyboardEventInit): void {
    fireEvent.keyDown(document.activeElement ?? document.body, init);
  }

  it('offers the four controls, named literally', async () => {
    await renderSurface([RETRY]);
    for (const name of ['Settings', 'About', 'Clear…', 'Quit']) {
      expect(action(name)).toBeInTheDocument();
    }
  });

  // `appearance.showFooter` is a density preference. A user who cannot find
  // Preferences cannot turn it back on, either.
  it('is still there when appearance.showFooter is off', async () => {
    fake.settings['appearance.showFooter'] = false;
    await renderSurface([RETRY]);
    expect(screen.queryByText('1 item')).not.toBeInTheDocument();
    expect(action('Settings')).toBeInTheDocument();
    expect(action('Quit')).toBeInTheDocument();
  });

  // ── Preferences and Quit: one implementation each, two routes ────────────

  // Settings is a pane of this window now, not a window of its own — so these assert a
  // rendered pane rather than an IPC call. That is the whole point of the change: the
  // two ways raising a window could fail invisibly were the two bugs the user reported,
  // and there is no longer a call that can fail at all.
  it('opens Settings in this window from the button, which is the mouse half of ⌘,', async () => {
    const user = await renderSurface([RETRY]);
    await user.click(action('Settings'));

    expect(await screen.findByRole('heading', { name: 'Settings' })).toBeInTheDocument();
    // No round trip. A window that had to be raised is what used to open behind the
    // panel that raised it.
    expect(callsTo('open_settings')).toHaveLength(0);
  });

  it('opens Settings from ⌘, through that same implementation', async () => {
    await renderSurface([RETRY]);
    expect(intercepts({ key: ',', code: 'Comma', metaKey: true })).toBe(true);
    expect(await screen.findByRole('heading', { name: 'Settings' })).toBeInTheDocument();
  });

  it('closes the Settings pane with ⎋, without hiding the window', async () => {
    // ⎋ has to be handled by the hub's own listener here: the mode keymap is
    // unsubscribed while a pane is up, so without that branch the pane would be
    // unclosable from the keyboard.
    const user = await renderSurface([RETRY]);
    await user.click(action('Settings'));
    await screen.findByRole('heading', { name: 'Settings' });

    expect(intercepts({ key: 'Escape', code: 'Escape' })).toBe(true);

    await waitFor(() =>
      expect(screen.queryByRole('heading', { name: 'Settings' })).not.toBeInTheDocument(),
    );
    expect(callsTo('hide_surface')).toHaveLength(0);
  });

  it('quits from the button and from ⌘Q', async () => {
    const user = await renderSurface([RETRY]);
    await user.click(action('Quit'));
    await waitFor(() => expect(callsTo('quit_app')).toHaveLength(1));

    expect(intercepts({ key: 'q', code: 'KeyQ', metaKey: true })).toBe(true);
    await waitFor(() => expect(callsTo('quit_app')).toHaveLength(2));
  });

  it('leaves ⇧⌘Q alone, because that is the system’s log-out chord', async () => {
    await renderSurface([RETRY]);
    expect(intercepts({ key: 'q', code: 'KeyQ', metaKey: true, shiftKey: true })).toBe(false);
    expect(callsTo('quit_app')).toHaveLength(0);
  });

  // ── About ───────────────────────────────────────────────────────────────

  it('says the version plainly and the count as a sentence', async () => {
    const user = await renderSurface([RETRY, UNRELATED]);
    await user.click(action('About'));
    const dialog = await screen.findByRole('dialog');

    // Verbatim from the build: this is the line a user reads back in a bug report.
    expect(await within(dialog).findByText('Version 0.1.0')).toBeInTheDocument();
    expect(within(dialog).getByText('2 clips kept.')).toBeInTheDocument();
    // The line that explained the name before 0.5.1 went with it: Dibs is not named after a bird.
    expect(within(dialog).queryByText(/keeps what it finds/i)).toBeNull();
  });

  /**
   * The count is `app_info`'s, not the panel's.
   *
   * In exact mode the query goes to the backend, so the panel's own list is the
   * *matches* — two clips in the store, one on screen. A count taken from there
   * would quietly mean "clips matching your current search".
   */
  it('counts what the store holds, not what the search is showing', async () => {
    fake.settings['clipboard.searchMode'] = 'exact';
    const user = await renderSurface([RETRY, UNRELATED]);
    await user.type(searchField(), 'quarterly');
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(1));

    await user.click(action('About'));
    const dialog = await screen.findByRole('dialog');
    expect(await within(dialog).findByText('2 clips kept.')).toBeInTheDocument();
  });

  it('names itself and explains the gap when app_info is missing', async () => {
    fake.unimplemented.add('app_info');
    const user = await renderSurface([RETRY]);
    await user.click(action('About'));
    const dialog = await screen.findByRole('dialog');

    expect(within(dialog).getByRole('heading')).toHaveTextContent('Dibs');
    expect(await within(dialog).findByText(/Could not read the version/)).toBeInTheDocument();
    expect(within(dialog).getByText(/unhandled command 'app_info'/)).toBeInTheDocument();
  });

  it('welcomes an empty history rather than reporting a zero', async () => {
    const user = await renderSurface([]);
    await user.click(action('About'));
    const dialog = await screen.findByRole('dialog');
    expect(await within(dialog).findByText(/Nothing kept yet/)).toBeInTheDocument();
  });

  // ── Clear ───────────────────────────────────────────────────────────────

  it('never clears without asking first', async () => {
    const user = await renderSurface([RETRY, UNRELATED]);
    await user.click(action('Clear…'));

    expect(await screen.findByRole('dialog')).toBeInTheDocument();
    expect(callsTo('clear_history')).toHaveLength(0);
    expect(screen.getAllByRole('option')).toHaveLength(2);
  });

  /**
   * The assertion that matters most in this file.
   *
   * The focused button — the one ↵ presses — sends `keepPinned: true`, so the
   * default outcome of a Clear leaves every named credential where it was.
   */
  it('defaults to keeping pinned and named clips', async () => {
    const token = makeClip({
      id: 'tok',
      previewText: 'sk-live-8f2b91c04ad7e6',
      pinned: true,
      meta: { label: 'Prod deploy token' },
    });
    const user = await renderSurface([token, RETRY]);
    await user.click(action('Clear…'));
    const dialog = await screen.findByRole('dialog');

    const safe = within(dialog).getByRole('button', { name: 'Clear unpinned' });
    expect(document.activeElement).toBe(safe);

    await user.click(safe);
    await waitFor(() => expect(callsTo('clear_history')).toHaveLength(1));
    expect(callsTo('clear_history')[0]!.args).toEqual({ keepPinned: true });

    // The named token survived; the ordinary clip did not. Waited on by row count
    // rather than by the name, which was already on screen before the clear.
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(1));
    expect(screen.getByText('Prod deploy token')).toBeInTheDocument();
    expect(screen.queryByText(/retry function/)).not.toBeInTheDocument();
  });

  it('destroys the pins only when that is chosen explicitly', async () => {
    const token = makeClip({
      id: 'tok',
      previewText: 'sk-live-8f2b91c04ad7e6',
      pinned: true,
      meta: { label: 'Prod deploy token' },
    });
    const user = await renderSurface([token, RETRY]);
    await user.click(action('Clear…'));
    const dialog = await screen.findByRole('dialog');

    await user.click(within(dialog).getByRole('button', { name: /pins and board clips included/ }));
    await waitFor(() => expect(callsTo('clear_history')).toHaveLength(1));
    expect(callsTo('clear_history')[0]!.args).toEqual({ keepPinned: false });
    expect(await screen.findByText('Nothing copied yet')).toBeInTheDocument();
  });

  it('cancels on ⎋ without clearing, and without taking the window down', async () => {
    const user = await renderSurface([RETRY]);
    await user.click(action('Clear…'));
    await screen.findByRole('dialog');

    await user.keyboard('{Escape}');
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(callsTo('clear_history')).toHaveLength(0);
    expect(callsTo('hide_surface')).toHaveLength(0);
  });

  it('cancels from the Cancel button too', async () => {
    const user = await renderSurface([RETRY]);
    await user.click(action('Clear…'));
    const dialog = await screen.findByRole('dialog');

    await user.click(within(dialog).getByRole('button', { name: 'Cancel' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(callsTo('clear_history')).toHaveLength(0);
  });

  it('reports the store’s own count of what it removed, and how to put it back', async () => {
    // The count is still the store's. What changed with DIBS-M55 is the second sentence:
    // a clear is held, so the report names the undo and its horizon (§1.2).
    const user = await renderSurface([RETRY, UNRELATED]);
    await user.click(action('Clear…'));
    const dialog = await screen.findByRole('dialog');
    await user.click(within(dialog).getByRole('button', { name: 'Clear unpinned' }));
    expect(
      await screen.findByText('Cleared 2 clips. ⌘Z puts them back for 7 days.'),
    ).toBeInTheDocument();
  });

  it('says so when there was nothing to clear', async () => {
    const user = await renderSurface([]);
    await user.click(action('Clear…'));
    const dialog = await screen.findByRole('dialog');
    await user.click(within(dialog).getByRole('button', { name: 'Clear unpinned' }));
    expect(await screen.findByText('Nothing to clear.')).toBeInTheDocument();
  });

  /**
   * §10, and the reason this is a toast rather than an optimistic empty list: a
   * user who believes a secret is gone when it is still on disk is worse off than
   * one who can see that the clear failed.
   */
  it('reports a clear the store refused, and keeps the list', async () => {
    fake.failures.set('clear_history', 'database is locked');
    const user = await renderSurface([RETRY]);
    await user.click(action('Clear…'));
    const dialog = await screen.findByRole('dialog');
    await user.click(within(dialog).getByRole('button', { name: 'Clear unpinned' }));

    expect(await screen.findByText('Clear failed: database is locked')).toBeInTheDocument();
    expect(screen.getAllByRole('option')).toHaveLength(1);
  });

  // ── The suspended host keymap ───────────────────────────────────────────

  it('suspends the host keymap while a sheet is open', async () => {
    const user = await renderSurface([RETRY, UNRELATED]);
    await user.click(action('Clear…'));
    await screen.findByRole('dialog');

    await user.keyboard('{Alt>}[Backspace]{/Alt}');
    await user.keyboard('{Alt>}[KeyP]{/Alt}');
    await user.keyboard(`{Meta>}2{/Meta}`);
    await user.keyboard('{ArrowRight}');

    expect(callsTo('delete_clip')).toHaveLength(0);
    expect(callsTo('toggle_pin')).toHaveLength(0);
    expect(callsTo('paste_clip')).toHaveLength(0);
    expect(document.querySelector('.dibs-actions-root[data-variant="overlay"]')).toBeNull();
    // Still up: none of those reached the host, and none of them closed it.
    expect(screen.getByRole('dialog')).toBeInTheDocument();
  });

  /**
   * Space is what presses a focused
   * button — the browser does not care that a modifier is held. So a user who
   * reached for their preview chord with the Clear confirmation open would have
   * pressed whichever button had focus, which is "Clear unpinned". This is the
   * test that keeps that from being how a history gets destroyed.
   */
  it('does not let a modified Space press the button that has focus', async () => {
    const user = await renderSurface([RETRY]);
    await user.click(action('Clear…'));
    await screen.findByRole('dialog');

    await user.keyboard('{Meta>}[KeyY]{/Meta}');

    expect(callsTo('clear_history')).toHaveLength(0);
    expect(document.querySelector('.dibs-hub-preview')).toBeNull();
    expect(screen.getByRole('dialog')).toBeInTheDocument();
  });

  it('does not let a modified Space in the bar quit the app either', async () => {
    const user = await renderSurface([RETRY]);
    action('Quit').focus();

    await user.keyboard('{Meta>}[KeyY]{/Meta}');
    expect(callsTo('quit_app')).toHaveLength(0);
  });

  it('gives the keymap and the search field back when the sheet closes', async () => {
    const user = await renderSurface([RETRY]);
    await user.click(action('About'));
    const dialog = await screen.findByRole('dialog');

    await user.click(within(dialog).getByRole('button', { name: 'Close' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    // Otherwise focus lands on <body> and the keymap works while typing goes
    // nowhere.
    expect(document.activeElement).toBe(searchField());

    await escapeDropsTheChip(user);
    await user.keyboard('{Escape}');
    await waitFor(() => expect(callsTo('hide_surface')).toHaveLength(1));
  });

  /**
   * ⇥ is `hotkey.stack.mark` out here. A sheet that let it walk focus out would
   * leave a modal on screen with focus behind it, in a panel whose keymap is
   * unsubscribed — a window that has stopped answering the keyboard for no
   * visible reason.
   */
  it('keeps ⇥ inside the sheet', async () => {
    const user = await renderSurface([RETRY]);
    await user.click(action('Clear…'));
    const dialog = await screen.findByRole('dialog');
    expect(document.activeElement).toBe(
      within(dialog).getByRole('button', { name: 'Clear unpinned' }),
    );

    // The two recovery controls follow the default: whole-history erase, then shell-only reset.
    press({ key: 'Tab', code: 'Tab' });
    expect(document.activeElement).toBe(
      within(dialog).getByRole('button', { name: /^Erase everything now/ }),
    );
    press({ key: 'Tab', code: 'Tab' });
    expect(document.activeElement).toBe(
      within(dialog).getByRole('button', { name: 'Reset shell history…' }),
    );
    press({ key: 'Tab', code: 'Tab' });
    expect(document.activeElement).toBe(within(dialog).getByRole('button', { name: 'Cancel' }));
    expect(callsTo('stack_mark')).toHaveLength(0);
  });

  // ── Reaching the bar from the keyboard ──────────────────────────────────

  /**
   * ⇧⇥, and it costs nothing: plain ⇥ is the mark chord, and ⇧⇥ has no
   * text-editing meaning. What it did before was hand focus to no visible control
   * and leave the panel unable to type.
   */
  it('is reached with ⇧⇥ and handed back on ⎋', async () => {
    await renderSurface([RETRY]);
    expect(document.activeElement).toBe(searchField());

    expect(intercepts({ key: 'Tab', code: 'Tab', shiftKey: true })).toBe(true);
    expect(document.activeElement).toBe(action('Settings'));
    expect(callsTo('stack_mark')).toHaveLength(0);

    press({ key: 'Escape' });
    expect(document.activeElement).toBe(searchField());
  });

  it('walks the bar with the arrow keys rather than opening the ⌘K overlay', async () => {
    await renderSurface([RETRY]);
    expect(intercepts({ key: 'Tab', code: 'Tab', shiftKey: true })).toBe(true);

    press({ key: 'ArrowRight' });
    expect(document.activeElement).toBe(action('About'));
    press({ key: 'ArrowRight' });
    expect(document.activeElement).toBe(action('Clear…'));
    press({ key: 'ArrowLeft' });
    expect(document.activeElement).toBe(action('About'));

    // → opens the actions overlay when the search field has focus. Inside the bar
    // it is navigation, and nothing else.
    expect(document.querySelector('.dibs-actions-root[data-variant="overlay"]')).toBeNull();
  });

  // Otherwise the bar is a place where the keyboard silently stops working.
  it('returns to the search field the moment the user types', async () => {
    await renderSurface([RETRY]);
    expect(intercepts({ key: 'Tab', code: 'Tab', shiftKey: true })).toBe(true);

    press({ key: 'a', code: 'KeyA' });
    expect(document.activeElement).toBe(searchField());
  });

  // ↵ on a focused button has to press that button. With the host keymap live it
  // would paste the selected clip instead.
  it('activates the focused control with ↵ rather than pasting a clip', async () => {
    const user = await renderSurface([RETRY]);
    expect(intercepts({ key: 'Tab', code: 'Tab', shiftKey: true })).toBe(true);
    expect(document.activeElement).toBe(action('Settings'));

    await user.keyboard('{Enter}');
    expect(await screen.findByRole('heading', { name: 'Settings' })).toBeInTheDocument();
    expect(callsTo('paste_clip')).toHaveLength(0);
  });
});

// ───────────────────────────────────────────────────────────────────────────
/**
 * A composition whose `compositionend` never arrives.
 *
 * `DIBS-430` #2 is the half that is deliberate: while a composition is open the field
 * must issue no request, and committing it must issue exactly one. That gate is held
 * by two signals — the DOM's `isComposing` on each `input`, and a ref set by
 * `compositionstart` — and **both of them reduce to the ref being set, so neither
 * covers a lost `compositionend`.**
 *
 * The path is not hypothetical. A ⌘ or ⌥ chord reaches the app while a composition is
 * open *by design* — `isImeKeystroke`'s *"a composition owns the bare keys, and a chord
 * with ⌘ or ⌥ held is still ours"* (`src/ui/ime.ts`), `DIBS-430` #2's own clause — and
 * `close()` hides the webview rather than unmounting it. So the flag survived the hide
 * set, and after that **every keystroke updated the field and none ever updated the
 * query: the user typed and the list never changed again.**
 *
 * **The first fix for that was wrong and these tests are what pins the second one.** It
 * put the recovery in the field's `onChange`: one non-composing `input` kept the gate, a
 * second cleared it. An auditor measured that against this component and found a DOM
 * under-reporting `isComposing` — the exact failure the second signal exists to cover —
 * made it issue a request on every keystroke after the second. **The fix for a latch
 * cannot live on the event whose unreliability caused the latch.** The recovery is on
 * reopen and on blur instead; the first test here is the regression that caught it.
 */
describe('a composition whose end is lost', () => {
  const clips = [
    makeClip({ id: 'a', previewText: 'alpha one' }),
    makeClip({ id: 'b', previewText: 'beta two' }),
  ];

  /** Queries the field has actually asked the store for. */
  function queries(): unknown[] {
    return callsTo('list_clips').map((c) => c.args.query);
  }

  /**
   * Past the 60 ms debounce in `useClips`, so each keystroke can produce its OWN
   * request.
   *
   * This spacing is the whole test. Fired back to back, four inputs coalesce into one
   * debounced query and the assertion below passes against an implementation that
   * searches on every keystroke — which is how the first version of this test passed
   * against the very code it was written to refute. The auditor who found that
   * regression spaced its keystrokes 150 ms apart and saw four requests; a synchronous
   * loop sees none, whatever the gate does.
   */
  const pastDebounce = () => new Promise((resolve) => setTimeout(resolve, 100));

  it('issues no request however many inputs under-report isComposing', async () => {
    await renderSurface(clips);
    const field = searchField();
    const before = queries().length;

    // `isComposing` is absent on a synthetic `change`, so every one of these is an
    // input that fails to report the composition it is part of. That is the DOM the
    // second signal exists to cover, and the NUMBER of them must not matter — the
    // three-state version this replaced started searching at the third.
    fireEvent.compositionStart(field);
    for (const value of ['a', 'al', 'alp', 'alph']) {
      fireEvent.change(field, { target: { value } });
      await pastDebounce();
    }

    expect(field.value).toBe('alph');
    expect(queries()).toHaveLength(before);
  });

  it('issues exactly one request when the composition commits', async () => {
    await renderSurface(clips);
    const field = searchField();
    const before = queries().length;

    fireEvent.compositionStart(field);
    fireEvent.change(field, { target: { value: 'alp' } });
    fireEvent.compositionEnd(field, { target: { value: 'alp' } });

    await waitFor(() => expect(queries()).toContain('alp'));
    expect(queries()).toHaveLength(before + 1);
  });

  it('searches again after the panel is reopened, rather than latching for ever', async () => {
    await renderSurface(clips);
    const field = searchField();

    // Open a composition and never end it — the chord that hides the panel is what
    // eats the `compositionend`.
    fireEvent.compositionStart(field);
    fireEvent.change(field, { target: { value: 'alp' } });
    expect(queries()).not.toContain('alp');

    // The panel comes back. A composition cannot still be open in a panel being shown.
    emitMock('surface:shown', { surface: 'clipboard' });

    fireEvent.change(field, { target: { value: 'alph' } });
    await waitFor(() => expect(queries()).toContain('alph'));
  });

  it('searches again after the field loses focus, which is the cheaper escape', async () => {
    await renderSurface(clips);
    const field = searchField();

    fireEvent.compositionStart(field);
    fireEvent.change(field, { target: { value: 'alp' } });
    expect(queries()).not.toContain('alp');

    fireEvent.blur(field);

    fireEvent.change(field, { target: { value: 'alph' } });
    await waitFor(() => expect(queries()).toContain('alph'));
  });
});

// ───────────────────────────────────────────────────────────────────────────
/**
 * The red line the user could not get rid of.
 *
 * *"this text in red is showing at the bottom of the modal the whole time —
 * 'Paste failed: accessibility permission not granted' — and i can't get rid of
 * it."*
 *
 * **Five** defects stacked in one line, and the harness hid every one of them: a
 * refusal reported as a failure (this block), a state whose only remedy did not exist
 * and a stale toast that returned on every reopen (`getting rid of an error toast`), an
 * info timer that restarted on every parent render (`Toast.test.tsx`), and the
 * secure-input refusal arriving inside a `platform call failed:` envelope with no
 * banner to back it up (below). The brief traced three; this header said three for one
 * round, which is the restated-number trap it warns about.
 *
 * Note what every test below has in common: `fake.failures.set('paste_clip', …)`. The double
 * used to **resolve** `paste_clip` whatever `fake.accessibilityGranted` said, while
 * `ipc::commands::paste_clip` writes the board and then propagates
 * `state.paster.paste()`'s error with `?` — so with the default
 * `behavior.pasteAutomatically: true` the real command **rejects** where the
 * double succeeded. That is why `tells the user the paste turned into a copy`
 * passed above and the user still read "Paste failed": the test exercised the
 * `.then` branch, production takes `.catch`. These tests were written to state
 * production's behaviour explicitly so they were true either way, and they still do.
 *
 * **The double now refuses where Rust does** (`testing.ts`'s `fakePasteRefusal`, and the
 * same in `src/ipc/mock.ts`, held to each other by `src/ipc/mock.test.ts`'s *"both refuse
 * the keystroke where Rust does"*). So the banner tests above take `.catch` too, and the
 * `.then` branch — the one production reaches only with paste-back switched off — has the
 * test at the end of this block to itself instead of getting it by accident.
 */
describe('a refused paste-back is not a failed paste', () => {
  /** What the real command rejects with: `PlatformError::AccessibilityDenied`'s `Display`. */
  const DENIED = 'accessibility permission not granted';

  function toast(): HTMLElement | null {
    return document.querySelector('.dibs-toast');
  }

  /**
   * Design §10, first row of the table: *"Accessibility not granted → Visible
   * banner + degraded copy-only mode. Never a silent no-op."* A banner **and** a
   * degraded copy — not a third thing that calls the copy a failure. The board
   * write happens before the keystroke is attempted (`commands.rs`:
   * `clipboard.write` … then `paster.paste()`), so the clip really is on the
   * clipboard when this rejection arrives: "Paste failed" is not merely unhelpful,
   * it is **false**.
   */
  it('reports the copy that did happen, not the keystroke that did not', async () => {
    fake.accessibilityGranted = false;
    fake.failures.set('paste_clip', DENIED);
    const user = await renderSurface([RETRY]);
    await screen.findByText(/Paste-back is off/);

    await user.keyboard('{Enter}');

    expect(await screen.findByText(/Copied — press ⌘V/)).toBeInTheDocument();
    expect(screen.queryByText(/Paste failed/)).not.toBeInTheDocument();
  });

  /**
   * The contradiction the user had on screen at the same time, which is the
   * finding whichever way the fix goes: the banner promised *"↵ copies the clip"*
   * two inches above a red line saying the paste failed. One of the two was lying
   * and the user had no way to know which.
   */
  it('never claims the paste failed while the banner promises ↵ copies', async () => {
    fake.accessibilityGranted = false;
    fake.failures.set('paste_clip', DENIED);
    const user = await renderSurface([RETRY]);
    // `.closest`, because `/Paste-back is off/` matches the `<strong>` lead and the
    // promise being checked is in the sentence *after* it.
    const banner = (await screen.findByText(/Paste-back is off/)).closest('.dibs-hub-banner');
    expect(banner?.textContent).toContain('copies the clip');

    await user.keyboard('{Enter}');
    await screen.findByText(/Copied — press ⌘V/);

    expect(toast()).not.toHaveAttribute('data-variant', 'error');
  });

  /** The layout reason, which no permission fixes — the message names the layout (§1.1). */
  it('names the layout when that is the reason, rather than reporting a failure', async () => {
    fake.layoutWithoutV = 'Turkmen';
    fake.failures.set(
      'paste_clip',
      'no key on the Turkmen keyboard layout types "v", so Dibs cannot press ⌘V for you — ' +
        "the clip is on the clipboard; paste it from the app's Edit menu",
    );
    const user = await renderSurface([RETRY]);
    await screen.findByText(/Paste-back is off on the Turkmen keyboard layout/);

    await user.keyboard('{Enter}');

    expect(await screen.findByText(/Copied —.*Turkmen/)).toBeInTheDocument();
    expect(screen.queryByText(/Paste failed/)).not.toBeInTheDocument();
  });

  /**
   * Secure keyboard entry used to be a third post-write refusal, with its own toast. It was
   * retired on 2026-10-26 — secure keyboard entry does not stop a synthetic ⌘V, so the paster
   * posts it as usual — and Rust no longer sends that sentence. Should anything like it
   * arrive, it gets no special wording: it is an ordinary failure, reported as one, never
   * swallowed (§10).
   */
  it('gives the retired secure-input sentence no special treatment', async () => {
    fake.failures.set(
      'paste_clip',
      'platform call failed: secure keyboard entry is enabled, so Dibs will not synthesise a ⌘V',
    );
    const user = await renderSurface([RETRY]);

    await user.keyboard('{Enter}');

    expect(await screen.findByText(/Paste failed/)).toBeInTheDocument();
  });

  /**
   * Both refusals keep `info`: each has a `DegradedBanner` on screen saying the same thing
   * and staying there, so their toast is a confirmation rather than the whole account —
   * and red next to a banner promising that ↵ copies the clip is the contradiction the
   * user reported.
   */
  it('leaves the two refusals a banner already explains as info', async () => {
    fake.accessibilityGranted = false;
    fake.failures.set('paste_clip', DENIED);
    const user = await renderSurface([RETRY]);
    await screen.findByText(/Paste-back is off/);

    await user.keyboard('{Enter}');

    await screen.findByText(/Copied — press ⌘V/);
    expect(toast()).toHaveAttribute('data-variant', 'info');
  });

  /**
   * The guard that keeps the fix honest. §10 is *"never a silent no-op"*, and the
   * fix above must narrow the error class rather than empty it: a clip whose blob
   * is gone is a real failure, the board was **not** written, and it stays red
   * with its real message.
   */
  it('still reports a real failure as a failure, in red, with the real message', async () => {
    fake.failures.set('paste_clip', 'clip retry has no readable content');
    const user = await renderSurface([RETRY]);

    await user.keyboard('{Enter}');

    expect(
      await screen.findByText(/Paste failed: clip retry has no readable content/),
    ).toBeInTheDocument();
    expect(toast()).toHaveAttribute('data-variant', 'error');
  });

  /**
   * The `.then` branch, which a lenient double used to reach on every denied-grant ↵ and
   * which production reaches only one way: `behavior.pasteAutomatically` off, so
   * `paste_clip` copies, tries no ⌘V, and resolves. Readiness still knows paste-back cannot
   * work, so ↵ was a copy and the toast must say which kind — the same two sentences the
   * `.catch` branch produces, because the user cannot see which branch ran.
   */
  it('says the same thing when paste-back is switched off and nothing was refused', async () => {
    fake.settings['behavior.pasteAutomatically'] = false;
    fake.accessibilityGranted = false;
    const user = await renderSurface([RETRY]);
    await screen.findByText(/Paste-back is off/);

    await user.keyboard('{Enter}');

    expect(await screen.findByText(/Copied — press ⌘V/)).toBeInTheDocument();
    expect(screen.queryByText(/Paste failed/)).not.toBeInTheDocument();
    // Resolved, not refused: the double reached its `.then`-producing arm, which is the
    // premise of this test.
    expect(fake.pastes).toHaveLength(1);
    expect(fake.pastes[0]!.surfaceHidden).toBe(true);
  });
});

// ───────────────────────────────────────────────────────────────────────────
/**
 * *"and i can't get rid of it."*
 *
 * The class, not the instance. An error toast sets no timeout — deliberately, so
 * the only explanation the user gets does not vanish while they are reading it —
 * and before this it had no dismissal of any kind: `Toast` rendered a bare `<div>`
 * with no close button, no `onClick` and no key handler, so `onDismiss` was
 * unreachable for `variant="error"` while the prop's doc comment read *"Errors
 * persist until dismissed"*. A state whose only remedy does not exist.
 *
 * Why the keyboard route is here and not in `Toast`: the toast's close button is a
 * `<button>`, but `DIBS-M75` measures the panel's reach under plain ⇥ as **a closed
 * set of two islands** — all four `case 'Tab':` arms return early — so nothing
 * inside the toast is tab-reachable. The route has to be a `panel` route, which
 * means the document-level capture keymap, which is `onHubKeyDown`.
 */
describe('getting rid of an error toast', () => {
  function toast(): HTMLElement | null {
    return document.querySelector('.dibs-toast');
  }

  /** Put a genuine, non-degraded error toast on screen. */
  async function withErrorToast(): Promise<UserEvent> {
    fake.failures.set('paste_clip', 'disk full');
    const user = await renderSurface([RETRY]);
    await user.keyboard('{Enter}');
    await screen.findByText(/Paste failed: disk full/);
    return user;
  }

  it('is dismissable with the pointer', async () => {
    const user = await withErrorToast();

    await user.click(screen.getByRole('button', { name: /dismiss/i }));

    expect(toast()).toBeNull();
  });

  /**
   * ⎋ is **layered**, which is the pattern Ask already uses for it
   * (`AskSurface`'s keymap: overlay, then key prompt, then a streaming turn, then
   * the composer, then hide). Layering it costs one extra press only while an error
   * toast is actually up, and it is the only route of the five `DIBS-M75` kinds
   * that reaches this control from the keyboard. Taken in `onHubKeyDown` — the
   * capture-phase document listener — because that one site covers all four mode
   * keymaps, each of which maps ⎋ to `close()`; the `settingsPane` gate directly
   * above it is the established precedent for exactly this.
   */
  it('is dismissable with ⎋, which does not also close the panel', async () => {
    const user = await withErrorToast();

    await user.keyboard('{Escape}');

    expect(toast()).toBeNull();
    expect(callsTo('hide_surface')).toHaveLength(0);
  });

  /** And the layer is one deep: the next ⎋ is the panel's again. */
  it('gives ⎋ straight back to the panel once the toast is gone', async () => {
    const user = await withErrorToast();

    await user.keyboard('{Escape}');
    expect(callsTo('hide_surface')).toHaveLength(0);

    await escapeDropsTheChip(user);
    await user.keyboard('{Escape}');
    await waitFor(() => expect(callsTo('hide_surface')).toHaveLength(1));
  });

  // ── The precedence, which the first version of this gate had backwards ──
  /**
   * **⎋ acts on the frontmost thing on screen, and the toast is the bottom layer.**
   *
   * The first fix put this gate before the `!modalOpen` check and had it call
   * `stopPropagation()`. `ActionsPanel` listens on `document` in the **bubble** phase
   * and `onHubKeyDown` is **capture**, so the stop flag ended the dispatch before the
   * overlay's own listener ran: with an error toast up, ⎋ stopped closing the ⌘K/→
   * Actions overlay. And the overlay is `z-index: 20` (`actions.css`) while
   * `.dibs-toast` has no z-index (`tokens.css`), so the toast was *behind* it — the key
   * press produced **no visible change at all**. A fix for a state the user could not
   * get out of had shipped a key that silently did nothing, which is worse than one
   * that never works, because the user cannot learn it.
   *
   * The condition is `modeKeymapLive`: this layer may only displace the one meaning of
   * ⎋ it was ever aimed at, `close()`. These three tests are the three configurations
   * where something else owns the key — a modal, Ask, and the note editor — and in all
   * three the toast keeps its pointer route and waits its turn.
   */
  describe('and the ⎋ that is not the toast’s', () => {
    function actionsOverlay(): HTMLElement | null {
      return document.querySelector('.dibs-actions-root[data-variant="overlay"]');
    }

    it('leaves the ⌘K overlay its own ⎋, which is painted in front of the toast', async () => {
      const user = await withErrorToast();

      await user.keyboard('{ArrowRight}');
      await waitFor(() => expect(actionsOverlay()).not.toBeNull());
      await screen.findByLabelText('Search actions');

      await user.keyboard('{Escape}');

      // One press, one effect, and it is the one the user can see.
      await waitFor(() => expect(actionsOverlay()).toBeNull());
      expect(toast()).not.toBeNull();
      expect(callsTo('hide_surface')).toHaveLength(0);
    });

    /** And then the toast's turn comes, so no press is wasted and none is lost. */
    it('gets the toast on the next ⎋, and the panel on the one after', async () => {
      const user = await withErrorToast();
      await user.keyboard('{ArrowRight}');
      await screen.findByLabelText('Search actions');

      await user.keyboard('{Escape}');
      await waitFor(() => expect(actionsOverlay()).toBeNull());

      await user.keyboard('{Escape}');
      await waitFor(() => expect(toast()).toBeNull());
      expect(callsTo('hide_surface')).toHaveLength(0);

      await escapeDropsTheChip(user);
      await user.keyboard('{Escape}');
      await waitFor(() => expect(callsTo('hide_surface')).toHaveLength(1));
    });

    /**
     * Ask claims ⎋ unconditionally and layers it on state this listener cannot see —
     * an overlay, a key prompt, a **streaming turn**, then the composer, then hide
     * (`AskSurface`). `ClipboardSurface.tsx` calls taking it from Ask "a data-losing
     * surprise" seven lines below the gate, and the first version of the gate did
     * exactly that whenever an error toast happened to be up.
     *
     * The chord resolves `CmdOrCtrl` to Control here, because jsdom reports a
     * non-Apple platform — the same derivation `askFromWindow.test.tsx` uses.
     */
    it('leaves ⎋ to Ask, whose layers this capture listener cannot see', async () => {
      // Premise: a user who has turned Ask AI on (`ai.enabled` ships off), with a provider.
      fake.settings['ai.enabled'] = true;
      withAiProvider();
      const user = await withErrorToast();

      await user.keyboard('{Control>}{Shift>}A{/Shift}{/Control}');
      await waitFor(() => expect(document.querySelector('.dibs-hub-root')).toHaveAttribute('data-mode', 'ask'));
      const composer = (await screen.findByLabelText('Ask AI')) as HTMLTextAreaElement;
      await user.type(composer, 'why is the sky blue');

      await user.keyboard('{Escape}');

      // Ask's own ⎋ cleared its composer. The toast is still on screen with its close
      // button, which is the route that is correct here.
      await waitFor(() => expect(composer.value).toBe(''));
      expect(toast()).not.toBeNull();
    });

    /**
     * **The case `!modalOpen` would have missed**, which is why the condition is
     * `modeKeymapLive` and not `!modalOpen` — the other proposed fix. An open note is
     * **not** in `modalOpen`, and `NoteEditor`'s ⎋ is a React handler on its own
     * subtree, which a document-capture `stopPropagation()` reaches first and cancels.
     * ⎋ there means "back to the list, keeping what you typed"; ⎋ meaning "clear a
     * toast about a clip" instead would leave a half-written note on screen with its
     * only exit silently eaten.
     */
    it('leaves ⎋ to the note editor, which is not in modalOpen', async () => {
      const user = await withErrorToast();

      // ⌘4 is Notes, ⌘N opens a new note — the same route `notes.test.tsx` uses.
      await user.keyboard('{Meta>}4{/Meta}');
      await waitFor(() => expect(callsTo('list_notes').length).toBeGreaterThan(0));
      await user.keyboard('{Meta>}n{/Meta}');
      await waitFor(() => expect(document.activeElement).toBe(screen.getByLabelText('Note')));
      await user.type(screen.getByLabelText('Note'), 'still here');

      await user.keyboard('{Escape}');

      // The editor went back to the list. The toast did not move, and the window
      // stayed up.
      await waitFor(() => expect(screen.queryByLabelText('Note')).not.toBeInTheDocument());
      expect(toast()).not.toBeNull();
      expect(callsTo('hide_surface')).toHaveLength(0);
    });
  });

  /**
   * An *info* toast must not eat ⎋ — it is already leaving on its own, and a
   * confirmation the user did not need to read must never cost them a keypress.
   */
  it('does not let an info toast take ⎋ from the panel', async () => {
    const user = await renderSurface([RETRY]);
    await user.keyboard('{Control>}p{/Control}');
    const pinned = toast();
    if (pinned !== null) expect(pinned).not.toHaveAttribute('data-variant', 'error');

    // The panel got it: the Clips chip went, then the window.
    await escapeDropsTheChip(user);
    await user.keyboard('{Escape}');

    await waitFor(() => expect(callsTo('hide_surface')).toHaveLength(1));
  });

  /**
   * **A second report with the same words is a second report.**
   *
   * `Toast`'s timer resets when its `message` changes, because `message` is the only
   * identity its props carry — so two consecutive `notify('Pinned.')` calls (pin one
   * clip, then another) looked to the primitive exactly like a re-render of the first.
   * The effect did not re-run, and the second confirmation lived out whatever was left
   * of the first's 2.5 seconds; at 2.4s in it flashed. The earlier comment on that
   * effect asserted the opposite — *"a replaced toast earns a full duration"* — which
   * is true only when the text differs.
   *
   * A fresh `key` per report is the fix, and **what it is asserted by is the DOM node**:
   * a new key makes React unmount and remount, which is what starts a new timer, and a
   * remount is observable in one comparison. `Toast.test.tsx` owns the timer half of
   * the claim with fake timers; measuring 2.5 real seconds here would be the same claim
   * measured worse.
   */
  it('gives a repeated identical confirmation a life of its own', async () => {
    const user = await renderSurface([
      makeClip({ id: 'first', previewText: 'first clip' }),
      makeClip({ id: 'second', previewText: 'second clip' }),
    ]);
    const rows = screen.getAllByRole('option');

    await user.click(within(rows[0]!).getByRole('button', { name: /^Pin this clip/ }));
    const first = await waitFor(() => {
      const live = toast();
      expect(live).toHaveTextContent('Pinned.');
      return live!;
    });

    await user.click(
      within(screen.getAllByRole('option').at(-1)!).getByRole('button', { name: /^Pin this clip/ }),
    );

    // Same sentence, different report — so a different element, with its own timer.
    await waitFor(() => expect(callsTo('toggle_pin')).toHaveLength(2));
    const second = await waitFor(() => {
      const live = toast();
      expect(live).toHaveTextContent('Pinned.');
      return live!;
    });
    expect(second).not.toBe(first);
    expect(first).not.toBeInTheDocument();
  });

  /**
   * THE mechanism behind *"the whole time"*. `close()` calls `hide_surface` and
   * nothing else — the panel is hidden, never unmounted, so React state survives a
   * hide. The `surface:shown` handler resets four cursors and the composition flag
   * and left the toast alone, so a stale red line came back on every single
   * reopen. A report about an action is stale the moment the panel is reopened.
   */
  it('does not come back when the panel is reopened', async () => {
    await withErrorToast();

    emitMock('surface:shown', { surface: 'clipboard' });

    await waitFor(() => expect(toast()).toBeNull());
  });

  /**
   * And it clears when the state that caused it changes. Granting Accessibility in
   * System Settings while the panel is open already re-drives the banner
   * (`usePasteReadiness` listens for `perm:accessibility-changed`); a toast about
   * paste-back that outlives the grant is an explanation that has become false.
   */
  it('clears when the permission that caused it is granted', async () => {
    fake.accessibilityGranted = false;
    fake.failures.set('paste_clip', 'accessibility permission not granted');
    const user = await renderSurface([RETRY]);
    await screen.findByText(/Paste-back is off/);
    await user.keyboard('{Enter}');
    await screen.findByText(/Copied — press ⌘V/);

    fake.accessibilityGranted = true;
    emitMock('perm:accessibility-changed', { granted: true });

    await waitFor(() => expect(toast()).toBeNull());
  });
});

// ── the history's census, when the history is longer than a page ──────────────
//
// `clipboard.historySize` caps the fetch, and since it defaults to unlimited the cap
// is `MAX_FETCH`, 5,000. A history past that used to read as a page: "5,000 items",
// every search "N items of 5,000", and a title-row size summed over the newest
// 5,000 clips' flavours. A limit of 3 over a store of 5 stands in for it.
describe('a history longer than the page', () => {
  const FIVE = ['one', 'two', 'three', 'four', 'five'].map((id) =>
    makeClip({ id, previewText: `${id} clip` }),
  );

  it('is counted from the store, not from the page', async () => {
    // With no query the footer is the history's count: the list pages in as it is
    // scrolled, and "3 items" over a store of 5 would say the history is the page.
    fake.settings['clipboard.historySize'] = 3;
    await renderSurface(FIVE);
    await waitFor(() => expect(document.querySelector('.dibs-hub-count')).toHaveTextContent(/^5 items$/));
  });

  it('is sized by the store, not by the page', async () => {
    fake.settings['clipboard.historySize'] = 3;
    await renderSurface(FIVE);
    const whole = FIVE.reduce((sum, clip) => sum + clipByteSize(clip), 0);
    const page = FIVE.slice(0, 3).reduce((sum, clip) => sum + clipByteSize(clip), 0);
    expect(formatBytes(whole)).not.toBe(formatBytes(page));
    await waitFor(() =>
      expect(document.querySelector('.dibs-hub-title .dibs-hub-meta')).toHaveTextContent(formatBytes(whole)),
    );
  });
});

// ── paging ───────────────────────────────────────────────────────────────────
//
// A keystroke asks for one page, not `MAX_FETCH`: at 5,000 rows a 3-character
// search cost 1.2 s over a million clips and every keystroke shipped 5,000 rows
// over IPC (the verifier, 2026-10-14). The list pages in as it is scrolled.
describe('a history paged in as it is scrolled', () => {
  const MANY = Array.from({ length: PAGE * 2 + 50 }, (_, i) =>
    makeClip({ id: `c${String(i).padStart(4, '0')}`, previewText: `clip number ${i}` }),
  );

  it('asks for one page per keystroke, not for everything the panel may hold', async () => {
    await renderSurface(MANY);
    const first = callsTo('list_clips')[0]!;
    expect(first.args.limit).toBe(PAGE);
    expect(screen.getAllByRole('option').length).toBeLessThan(PAGE);
  });

  it('asks for the next page as the list is scrolled toward its end', async () => {
    await renderSurface(MANY);
    await waitFor(() => expect(callsTo('app_info').length).toBeGreaterThan(0));
    const before = callsTo('list_clips').length;
    const list = screen.getByRole('listbox', { name: 'Clipboard history' });
    fireEvent.scroll(list, { target: { scrollTop: (PAGE - 10) * textMetrics(15).rowHeight } });
    await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(before));
    expect(callsTo('list_clips').at(-1)!.args.limit).toBe(PAGE * 2);
  });

  it('counts the history, and sizes the set by it, while only a page is loaded', async () => {
    await renderSurface(MANY);
    await waitFor(() =>
      expect(document.querySelector('.dibs-hub-count')).toHaveTextContent(
        `${MANY.length.toLocaleString()} items`,
      ),
    );
    expect(screen.getAllByRole('option')[0]).toHaveAttribute('aria-setsize', String(MANY.length));
  });

  // A page that came back all pins drew nothing in the history list, and only the
  // history list asks for the next page — so with a page's worth of pins the unpinned
  // history never loaded at all, under a footer counting it (the verifier, round 3).
  const PINS = Array.from({ length: PAGE + 20 }, (_, i) =>
    makeClip({ id: `p${String(i).padStart(4, '0')}`, previewText: `pinned ${i}`, pinned: true }),
  );
  const LOOSE = Array.from({ length: 50 }, (_, i) =>
    makeClip({ id: `u${String(i).padStart(4, '0')}`, previewText: `unpinned ${i}` }),
  );
  const unpinnedShown = () =>
    within(screen.getByRole('listbox', { name: 'Clipboard history' })).queryAllByRole('option');

  it('still loads the history when the first page is all pins', async () => {
    await renderSurface([...PINS, ...LOOSE]);
    await waitFor(() => expect(callsTo('list_clips').at(-1)!.args.limit).toBe(PAGE * 2));
    await waitFor(() => expect(unpinnedShown().length).toBeGreaterThan(0));
  });

  // The query is set in one change, not typed: the pinned section is not windowed, so each
  // keystroke drew all 220 pins again, and this was the test that ran past vitest's old 5 s timeout
  // under load (0.9 s idle, 5.2 s under 96 busy loops on the EC2 builder, 2026-10-29). The paging
  // is the claim, not the typing.
  it('still reaches the unpinned matches of a search whose first page is all pins', async () => {
    fake.settings['clipboard.searchMode'] = 'exact';
    await renderSurface([...PINS, ...LOOSE]);
    fireEvent.change(searchField(), { target: { value: 'pinned' } });
    await waitFor(() =>
      expect(callsTo('list_clips').at(-1)!.args).toMatchObject({ query: 'pinned', limit: PAGE * 2 }),
    );
    await waitFor(() => expect(unpinnedShown().length).toBeGreaterThan(0));
  });

  it('says a search that filled its page has at least that many, not exactly', async () => {
    fake.settings['clipboard.searchMode'] = 'exact';
    await renderSurface(MANY);
    fireEvent.change(searchField(), { target: { value: 'clip number' } });
    await waitFor(() =>
      expect(document.querySelector('.dibs-hub-count')).toHaveTextContent(
        `${PAGE}+ items of ${MANY.length.toLocaleString()}`,
      ),
    );
    expect(screen.getAllByRole('option')[0]).toHaveAttribute('aria-setsize', '-1');
  });
});

// ── a removal nobody asked for reaches the screen ───────────────────────────
describe('the byte budget trimming the history', () => {
  it('says so in the panel, and leads to the setting that would stop it', async () => {
    const user = await renderSurface([RETRY]);
    await act(async () => {
      emitMock('history:trimmed', { removed: 32, budgetBytes: 2 * 1024 ** 3, stillOver: true });
    });
    expect(await screen.findByRole('status')).toHaveTextContent('Removing the oldest clips to get back under 2 GiB');

    await user.click(screen.getByRole('button', { name: 'Storage settings' }));
    expect(await screen.findByRole('heading', { name: 'Settings' })).toBeInTheDocument();
    expect(screen.getByRole('tab', { name: 'Storage' })).toHaveAttribute('aria-selected', 'true');
  });
});
