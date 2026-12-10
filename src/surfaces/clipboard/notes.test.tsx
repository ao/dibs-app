/**
 * Notes mode — the list, the editor, and the autosave that makes leaving safe.
 *
 * Its own file rather than more of `hub.test.tsx`, because the interesting claims
 * here are not about which mode is showing. They are about **not losing what the
 * user typed**: a note is the first thing in Dibs that exists only because someone
 * wrote it, so every exit route has to save, and there is no Save button to blame
 * when one does not.
 *
 * The exits, all four asserted below: ⌘↵, ⎋, a mode chord, and the note being
 * deleted from underneath. The first three must keep the text; the fourth must say
 * so rather than pretend to have saved.
 */
import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { UserEvent } from '@testing-library/user-event';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { ClipboardSurface } from './ClipboardSurface';
import { callsTo, defaultFakeSettings, emitMock, fake, resetFake } from './testing';

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
});

/** Render the hub and switch to Notes. */
async function renderNotes(): Promise<UserEvent> {
  const user = userEvent.setup();
  render(<ClipboardSurface />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  await user.keyboard('{Meta>}4{/Meta}');
  await waitFor(() => expect(callsTo('list_notes').length).toBeGreaterThan(0));
  return user;
}

function body(): HTMLTextAreaElement {
  return screen.getByLabelText('Note') as HTMLTextAreaElement;
}

function titleField(): HTMLInputElement {
  return screen.getByLabelText('Note title') as HTMLInputElement;
}

function rows(): HTMLElement[] {
  return screen.queryAllByRole('option');
}

/** The last `update_note` payload, which is what "did it save" actually means. */
function lastSave(): Record<string, unknown> | null {
  const calls = callsTo('update_note');
  return calls.length === 0 ? null : (calls[calls.length - 1]!.args as Record<string, unknown>);
}

describe('the notes list', () => {
  it('is reached with ⌘4 and asks Rust for every note, not just matches', async () => {
    // Unlike Apps mode, which shows nothing until you type: a list of installed
    // bundles is noise, and a list of what you have written is the mode. This is
    // also the one place in the window that opens *full* rather than empty.
    await renderNotes();
    expect(document.querySelector('.dibs-hub-root')!.getAttribute('data-mode')).toBe('notes');
    expect(callsTo('list_notes')[0]!.args).toMatchObject({ query: '' });
  });

  it('invites you to write something when there is nothing there', async () => {
    await renderNotes();
    expect(await screen.findByText('No notes yet')).toBeInTheDocument();
    // The only empty state in the window with a button in it: this is the one mode
    // where what to do next is create rather than copy.
    expect(screen.getByRole('button', { name: 'New note' })).toBeInTheDocument();
  });

  it('shows a note by its first line when it has no title', async () => {
    fake.notes = [
      {
        id: 'n1',
        title: '',
        body: 'rotate the prod token\nthen restart the worker',
        createdAt: '2026-09-16T10:00:00.000Z',
        updatedAt: '2026-09-16T10:00:00.000Z',
        pinned: false,
        pinAlias: null,
      },
    ];
    await renderNotes();

    // Not "Untitled": a row with no text is a row you cannot see, click, or tell
    // apart from a rendering bug.
    expect(await screen.findByText('rotate the prod token then restart the worker')).toBeInTheDocument();
  });

  it('finds a note by text from the middle of its body', async () => {
    fake.notes = [
      {
        id: 'n1',
        title: 'Runbook',
        body: 'step one: drain the queue',
        createdAt: '2026-09-16T10:00:00.000Z',
        updatedAt: '2026-09-16T10:00:00.000Z',
        pinned: false,
        pinAlias: null,
      },
      {
        id: 'n2',
        title: 'Shopping',
        body: 'oat milk',
        createdAt: '2026-09-16T10:00:00.000Z',
        updatedAt: '2026-09-16T10:00:01.000Z',
        pinned: false,
        pinAlias: null,
      },
    ];
    const user = await renderNotes();
    await waitFor(() => expect(rows()).toHaveLength(2));

    await user.keyboard('drain');

    // Matched in Rust, not here: a note's searchable text is its body, and the rows
    // carry only a preview. The whole word's query is waited for first, not the one row: 'd'
    // already finds this note alone, and on a loaded runner the debounce can fire between
    // keystrokes, so the row count was reached while 'drain' was still waiting to be asked
    // (the 0.5.1 release gate's record step, 2026-12-10: the last query was 'd').
    await waitFor(() => expect(callsTo('list_notes').at(-1)!.args).toMatchObject({ query: 'drain' }));
    await waitFor(() => expect(rows()).toHaveLength(1));
  });
});

describe('writing a note', () => {
  it('⌘N creates one and drops you straight into the body', async () => {
    const user = await renderNotes();
    await user.keyboard('{Meta>}n{/Meta}');

    await waitFor(() => expect(callsTo('create_note')).toHaveLength(1));
    // Focus in the body, not the title: "press the key and start typing" is the
    // premise, and a caret in the title would silently turn the first sentence into
    // a name.
    await waitFor(() => expect(document.activeElement).toBe(body()));
  });

  it('saves without being asked, and again on the way out', async () => {
    const user = await renderNotes();
    await user.keyboard('{Meta>}n{/Meta}');
    await waitFor(() => expect(document.activeElement).toBe(body()));

    await user.type(body(), 'deploy at four');
    // Debounced: a burst of typing is one write, not one per letter.
    await waitFor(() => expect(lastSave()).toMatchObject({ body: 'deploy at four' }));

    const saves = callsTo('update_note').length;
    expect(saves).toBeLessThan('deploy at four'.length);
  });

  it('⌥N names it — and is not swallowed by the tilde dead key', async () => {
    // The reported bug, one level up from `isImeKeystroke`: ⌥N on a US Mac layout is
    // the tilde dead key, so a keymap that bails on `isComposing` sends the chord to
    // the field and the user gets a `˜` instead of a rename.
    const user = await renderNotes();
    await user.keyboard('{Meta>}n{/Meta}');
    await waitFor(() => expect(document.activeElement).toBe(body()));

    await user.keyboard('{Alt>}n{/Alt}');

    await waitFor(() => expect(document.activeElement).toBe(titleField()));
    expect(body().value).toBe('');
  });

  it('⌘↵ leaves the editor with the text kept', async () => {
    const user = await renderNotes();
    await user.keyboard('{Meta>}n{/Meta}');
    await waitFor(() => expect(document.activeElement).toBe(body()));
    await user.type(body(), 'keep me');

    await user.keyboard('{Meta>}{Enter}{/Meta}');

    await waitFor(() => expect(screen.queryByLabelText('Note')).not.toBeInTheDocument());
    expect(lastSave()).toMatchObject({ body: 'keep me' });
  });

  it('⎋ goes back to the list rather than hiding the window', async () => {
    // Deliberately different from every other mode, where ⎋ dismisses the panel: the
    // editor is a second screen inside the mode, and ⎋ on a half-written note has to
    // mean "back", not "gone".
    const user = await renderNotes();
    await user.keyboard('{Meta>}n{/Meta}');
    await waitFor(() => expect(document.activeElement).toBe(body()));
    await user.type(body(), 'still here');

    await user.keyboard('{Escape}');

    await waitFor(() => expect(screen.queryByLabelText('Note')).not.toBeInTheDocument());
    expect(callsTo('hide_surface')).toHaveLength(0);
    expect(lastSave()).toMatchObject({ body: 'still here' });
  });

  it('a mode chord out of a half-written note still saves it', async () => {
    // The exit nobody thinks to test, and the one most likely to lose data: the user
    // presses ⌘1 to check a clip. Unmounting the editor flushes the pending write,
    // which is why leaving is safe without the editor knowing where you went.
    const user = await renderNotes();
    await user.keyboard('{Meta>}n{/Meta}');
    await waitFor(() => expect(document.activeElement).toBe(body()));
    await user.type(body(), 'unfinished thought');

    await user.keyboard('{Meta>}1{/Meta}');

    await waitFor(() => expect(lastSave()).toMatchObject({ body: 'unfinished thought' }));
    expect(document.querySelector('.dibs-hub-root')!.getAttribute('data-mode')).toBe('all');
  });

  it('⌘Q a moment after typing still saves the last words', async () => {
    // The autosave waits 400 ms after the last keystroke, and quitting ends the process — so a
    // ⌘Q inside that window took the tail of the note with it. The save has to be on its way
    // before the quit is asked for.
    const user = await renderNotes();
    await user.keyboard('{Meta>}n{/Meta}');
    await waitFor(() => expect(document.activeElement).toBe(body()));
    await user.type(body(), 'the last words');

    await user.keyboard('{Meta>}[KeyQ]{/Meta}');

    await waitFor(() => expect(callsTo('quit_app')).toHaveLength(1));
    const order = fake.calls.map((call) => call.cmd);
    expect(order.lastIndexOf('update_note')).toBeGreaterThanOrEqual(0);
    expect(order.lastIndexOf('update_note')).toBeLessThan(order.indexOf('quit_app'));
    expect(lastSave()).toMatchObject({ body: 'the last words' });
  });

  it('does not quit over a note it could not save, and says why', async () => {
    const user = await renderNotes();
    await user.keyboard('{Meta>}n{/Meta}');
    await waitFor(() => expect(document.activeElement).toBe(body()));
    fake.failures.set('update_note', 'disk is full');
    await user.type(body(), 'do not lose me');

    await user.keyboard('{Meta>}[KeyQ]{/Meta}');

    expect(await screen.findByText(/Could not save this note: disk is full/)).toBeInTheDocument();
    expect(callsTo('quit_app')).toHaveLength(0);

    // And the way out it names: the next ⌘Q quits without the note, as "Don't Save" would.
    await user.keyboard('{Meta>}[KeyQ]{/Meta}');
    await waitFor(() => expect(callsTo('quit_app')).toHaveLength(1));
  });

  it('asks again when the next ⌘Q is not an answer to the refusal', async () => {
    // A refusal armed "quit again" until some quit went through, so a ⌘Q long after it, over a
    // note that again would not save, quit without a word and took the note with it.
    const user = await renderNotes();
    await user.keyboard('{Meta>}n{/Meta}');
    await waitFor(() => expect(document.activeElement).toBe(body()));
    fake.failures.set('update_note', 'disk is full');
    await user.type(body(), 'do not lose me');
    await user.keyboard('{Meta>}[KeyQ]{/Meta}');
    expect(await screen.findByText(/Dibs did not quit/)).toBeInTheDocument();

    const now = Date.now.bind(Date);
    const later = vi.spyOn(Date, 'now').mockImplementation(() => now() + 11_000);
    try {
      const saves = callsTo('update_note').length;
      await user.keyboard('{Meta>}[KeyQ]{/Meta}');
      await waitFor(() => expect(callsTo('update_note')).toHaveLength(saves + 1));
      await act(() => new Promise((resolve) => setTimeout(resolve, 50)));
      expect(callsTo('quit_app')).toHaveLength(0);

      // And a ⌘Q that does answer this refusal still quits.
      await user.keyboard('{Meta>}[KeyQ]{/Meta}');
      await waitFor(() => expect(callsTo('quit_app')).toHaveLength(1));
    } finally {
      later.mockRestore();
    }
  });

  it('a held ⌘Q is one quit: its repeat does not answer the refusal its press drew', async () => {
    const user = await renderNotes();
    await user.keyboard('{Meta>}n{/Meta}');
    await waitFor(() => expect(document.activeElement).toBe(body()));
    fake.failures.set('update_note', 'disk is full');
    await user.type(body(), 'do not lose me');

    // The press and three auto-repeats, spaced as macOS spaces them.
    for (let i = 0; i <= 3; i += 1) {
      const event = new KeyboardEvent('keydown', {
        key: 'q',
        code: 'KeyQ',
        metaKey: true,
        bubbles: true,
        cancelable: true,
        repeat: i > 0,
      });
      await act(async () => {
        body().dispatchEvent(event);
        await new Promise((resolve) => setTimeout(resolve, 35));
      });
    }

    expect(await screen.findByText(/Dibs did not quit/)).toBeInTheDocument();
    expect(callsTo('quit_app')).toHaveLength(0);
  });

  it('saves at once when the window is hidden', async () => {
    // The webview outlives a hide, but a quit from the menu bar can follow one inside the
    // autosave's 400 ms, so the hide is where the pending text is written.
    const user = await renderNotes();
    await user.keyboard('{Meta>}n{/Meta}');
    await waitFor(() => expect(document.activeElement).toBe(body()));
    await user.type(body(), 'hidden away');

    act(() => emitMock('surface:hidden', { surface: 'clipboard' }));
    // Sent in turn (`notesIpc`, final hunt 040 #1): once the note commands asked before it have
    // answered — none are waiting here — which is a few microtask turns, never a timer.
    await act(async () => {
      for (let turn = 0; turn < 5; turn += 1) await Promise.resolve();
    });

    // At once is within the hide itself, before the autosave's 400 ms could come round — said
    // without a clock. It was a 200 ms waitFor: a wall-clock bound, which a loaded machine can
    // miss and no test here may rely on.
    expect(lastSave()).toMatchObject({ body: 'hidden away' });
  });

  /**
   * The ff1 re-check: ⌘⌫ dropped what was typed since the last autosave before the delete had
   * answered, and closed the editor. A delete that then failed lost those words with the note
   * still there. Kept until the delete succeeds, and the failure said, naming the note.
   */
  it('keeps what was typed when ⌘⌫’s delete fails, says so, and saves it', async () => {
    const user = await renderNotes();
    await user.keyboard('{Meta>}n{/Meta}');
    await waitFor(() => expect(document.activeElement).toBe(body()));
    fake.failures.set('delete_note', 'the disk is full');
    await user.type(body(), 'call the bank');
    await user.keyboard('{Meta>}{Backspace}{/Meta}');
    expect(await screen.findByText('Could not delete “call the bank”: the disk is full')).toBeInTheDocument();
    expect(body().value).toBe('call the bank');
    await waitFor(() => expect(lastSave()).toMatchObject({ body: 'call the bank' }));
  });

  it('a delete that succeeds closes the editor and saves nothing after it', async () => {
    const user = await renderNotes();
    await user.keyboard('{Meta>}n{/Meta}');
    await waitFor(() => expect(document.activeElement).toBe(body()));
    await user.type(body(), 'gone');
    await user.keyboard('{Meta>}{Backspace}{/Meta}');
    await waitFor(() => expect(screen.queryByLabelText('Note')).not.toBeInTheDocument());
    const order = fake.calls.map((call) => call.cmd).filter((cmd) => cmd === 'update_note' || cmd === 'delete_note');
    expect(order.at(-1)).toBe('delete_note');
    expect(fake.notes).toHaveLength(0);
  });

  it('says so when the note was deleted from under the editor', async () => {
    const user = await renderNotes();
    await user.keyboard('{Meta>}n{/Meta}');
    await waitFor(() => expect(document.activeElement).toBe(body()));

    // Another surface deleted it. `update_note` answers `null`, which is a race
    // rather than a failure — but silence would look like a successful save of a note
    // that no longer exists.
    fake.notes = [];
    await user.type(body(), 'into the void');

    expect(await screen.findByText(/was deleted, so the change was not saved/)).toBeInTheDocument();
  });
});
