/**
 * The editor's three new powers, at the keyboard: undo, find, and task checkboxes.
 *
 * `NoteEditor` is rendered directly rather than through the hub, because none of these claims
 * are about which mode is showing — `notes.test.tsx` already owns that, and it owns the one
 * claim that has to go through the hub (that leaving the mode saves). What is left is what a
 * key does to the text, which is best asserted against the component that owns the key.
 *
 * The ⎋ test is the one to keep: ⎋ in this app is layered, and a layer that fires too early
 * takes the whole window down. That has already happened once here, from Settings, so a find
 * bar that closes the note out from under a half-finished search is a regression with a
 * precedent.
 */
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { UserEvent } from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import type { Note } from '@dibs/api';
import { NoteEditor } from './NoteEditor';
import { NoteChangedElsewhere } from './notesIpc';

function aNote(over: Partial<Note> = {}): Note {
  return {
    id: 'n1',
    title: '',
    body: '',
    createdAt: '2026-09-17T10:00:00.000Z',
    updatedAt: '2026-09-17T10:00:00.000Z',
    pinned: false,
    pinAlias: null,
    ...over,
  };
}

interface Mounted {
  readonly user: UserEvent;
  readonly onClose: ReturnType<typeof vi.fn>;
  readonly onDelete: ReturnType<typeof vi.fn>;
  readonly onSave: ReturnType<typeof vi.fn>;
}

function mount(over: Partial<Note> = {}): Mounted {
  const user = userEvent.setup();
  const onClose = vi.fn();
  const onDelete = vi.fn();
  const onSave = vi.fn((id: string, title: string, body: string) =>
    Promise.resolve(aNote({ id, title, body })),
  );
  render(
    <NoteEditor
      note={aNote(over)}
      onSave={onSave}
      onClose={onClose}
      onDelete={onDelete}
      onTogglePin={vi.fn()}
      onError={vi.fn()}
    />,
  );
  return { user, onClose, onDelete, onSave };
}

function body(): HTMLTextAreaElement {
  return screen.getByLabelText('Note') as HTMLTextAreaElement;
}

function caret(): [number, number] {
  const field = body();
  return [field.selectionStart, field.selectionEnd];
}

function findField(): HTMLInputElement {
  return screen.getByLabelText('Find in this note') as HTMLInputElement;
}

function marks(): HTMLElement[] {
  return Array.from(document.querySelectorAll('.dibs-hub-notemark'));
}

const CMD_Z = '{Meta>}z{/Meta}';
const CMD_SHIFT_Z = '{Meta>}{Shift>}z{/Shift}{/Meta}';

describe('⌘Z in a note', () => {
  it('takes back a phrase in far fewer presses than it had letters', async () => {
    // Coalescing, from the outside. The exact seams are pinned in `noteHistory.test.ts`; what
    // matters here is that ⌘Z is usable at all — one entry per keystroke would make taking
    // back a sentence forty presses, which is the same as having no undo.
    const { user } = mount();
    await waitFor(() => expect(document.activeElement).toBe(body()));
    const typed = 'deploy at four';
    await user.type(body(), typed);

    let presses = 0;
    while (body().value !== '' && presses < typed.length) {
      await user.keyboard(CMD_Z);
      presses += 1;
    }

    expect(body().value).toBe('');
    expect(presses).toBeLessThan(typed.length);
  });

  it('survives the note being saved under it', async () => {
    // The regression this catches is the whole reason the history is explicit. A textarea's
    // native undo stack is reset by every programmatic write to `value`, and this editor
    // autosaves and re-renders — so leaving ⌘Z to the field means it works until the first
    // save and then silently stops.
    const { user, onSave } = mount();
    await waitFor(() => expect(document.activeElement).toBe(body()));
    await user.type(body(), 'first pass');

    await waitFor(() => expect(onSave).toHaveBeenCalled());
    expect(await screen.findByText('Saved')).toBeInTheDocument();

    await user.keyboard(CMD_Z);
    expect(body().value).not.toBe('first pass');
  });

  it('⇧⌘Z puts back what ⌘Z took away', async () => {
    const { user } = mount();
    await waitFor(() => expect(document.activeElement).toBe(body()));
    await user.type(body(), 'hello');
    while (body().value !== '') await user.keyboard(CMD_Z);

    await user.keyboard(CMD_SHIFT_Z);

    expect(body().value.length).toBeGreaterThan(0);
    expect('hello'.startsWith(body().value)).toBe(true);
  });

  it('does nothing at all rather than emptying the note it was opened on', async () => {
    // The oldest entry is the note as it arrived, so ⌘Z can reach it and never go past it.
    const { user } = mount({ body: 'already written' });
    await waitFor(() => expect(document.activeElement).toBe(body()));

    await user.keyboard(CMD_Z);
    await user.keyboard(CMD_Z);

    expect(body().value).toBe('already written');
  });
});

describe('⌘F in a note', () => {
  const NOTE = 'token one\ntoken two\ntoken three';

  async function opened(): Promise<Mounted> {
    const mounted = mount({ body: NOTE });
    await waitFor(() => expect(document.activeElement).toBe(body()));
    await mounted.user.keyboard('{Meta>}f{/Meta}');
    await waitFor(() => expect(findField()).toHaveFocus());
    await mounted.user.type(findField(), 'token');
    return mounted;
  }

  it('counts the matches, because a count is the whole feedback loop', async () => {
    // A hit can be off screen, and without a total the user cannot tell "there are no more"
    // from "the key stopped working".
    await opened();
    expect(screen.getByText('1 of 3')).toBeInTheDocument();
    expect(marks()).toHaveLength(3);
  });

  it('marks the current hit apart from the others', async () => {
    await opened();
    expect(marks()[0]).toHaveAttribute('data-current');
    expect(marks()[1]).not.toHaveAttribute('data-current');
  });

  it('selects the current hit in the text, so ⎋ leaves the caret on it', async () => {
    await opened();
    expect(caret()).toEqual([0, 5]);
  });

  it('↵ and ⇧↵ step through the hits and wrap, and never type into the note', async () => {
    // A find bar that inserts a newline into the text you were searching is a data-losing
    // surprise, and ↵ is the key most likely to cause it.
    const { user } = await opened();

    await user.keyboard('{Enter}');
    expect(screen.getByText('2 of 3')).toBeInTheDocument();
    await user.keyboard('{Enter}');
    await user.keyboard('{Enter}');
    expect(screen.getByText('1 of 3')).toBeInTheDocument();

    await user.keyboard('{Shift>}{Enter}{/Shift}');
    expect(screen.getByText('3 of 3')).toBeInTheDocument();
    expect(body().value).toBe(NOTE);
  });

  it('⌘G steps too, so the hands can stay in the text', async () => {
    const { user } = await opened();
    await user.keyboard('{Meta>}g{/Meta}');
    expect(screen.getByText('2 of 3')).toBeInTheDocument();
    await user.keyboard('{Meta>}{Shift>}g{/Shift}{/Meta}');
    expect(screen.getByText('1 of 3')).toBeInTheDocument();
  });

  it('says so when there is nothing, rather than showing an empty bar', async () => {
    const { user } = await opened();
    await user.clear(findField());
    await user.type(findField(), 'zzz');
    expect(screen.getByText('No matches')).toBeInTheDocument();
    expect(marks()).toHaveLength(0);
  });

  it('⎋ closes the find bar and leaves the note open', async () => {
    // **The layering claim.** ⎋ here has to close one thing at a time; the version of this
    // that fires the outermost layer first is the bug that closed the whole window from
    // Settings, arrived at from inside a note.
    const { user, onClose } = await opened();

    await user.keyboard('{Escape}');

    expect(screen.queryByLabelText('Find in this note')).not.toBeInTheDocument();
    expect(onClose).not.toHaveBeenCalled();
    expect(body()).toBeInTheDocument();
    // The caret is on the hit that was found, which is what ⎋ out of a find bar means.
    expect(caret()).toEqual([0, 5]);

    // And the next ⎋ does leave, so nothing has been made unreachable.
    await user.keyboard('{Escape}');
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it('⌘⌫ clears the query rather than destroying the note', async () => {
    // In a macOS text field ⌘⌫ means "clear this line". The editor binds it to *delete this
    // note*, so without this guard a user emptying a mistyped query with the chord their
    // hands already know would have deleted the note they were searching.
    const { user, onDelete } = await opened();

    await user.keyboard('{Meta>}{Backspace}{/Meta}');

    expect(onDelete).not.toHaveBeenCalled();
    expect(body()).toBeInTheDocument();
  });

  it('but ⌘⌫ in the text still deletes the note, so the guard stays narrow', async () => {
    // The other half of the claim above: the chord is suppressed in the find field, not
    // weakened everywhere.
    const { user, onDelete } = mount({ body: 'x' });
    await waitFor(() => expect(document.activeElement).toBe(body()));

    await user.keyboard('{Meta>}{Backspace}{/Meta}');

    expect(onDelete).toHaveBeenCalledWith('n1', expect.any(String));
  });

  it('seeds itself from the selection, so finding the word under the caret is one chord', async () => {
    const { user } = mount({ body: 'alpha beta gamma beta' });
    await waitFor(() => expect(document.activeElement).toBe(body()));
    body().setSelectionRange(6, 10);

    await user.keyboard('{Meta>}f{/Meta}');

    expect(await screen.findByLabelText('Find in this note')).toHaveValue('beta');
    expect(screen.getByText('1 of 2')).toBeInTheDocument();
  });
});

describe('task checkboxes', () => {
  it('⌘L turns the line under the caret into a task, and again ticks it', async () => {
    const { user } = mount({ body: 'buy milk' });
    await waitFor(() => expect(document.activeElement).toBe(body()));

    await user.keyboard('{Meta>}l{/Meta}');
    expect(body().value).toBe('- [ ] buy milk');

    await user.keyboard('{Meta>}l{/Meta}');
    expect(body().value).toBe('- [x] buy milk');
  });

  it('⌘Z undoes exactly one toggle, not the toggle and the typing around it', async () => {
    const { user } = mount({ body: 'buy milk' });
    await waitFor(() => expect(document.activeElement).toBe(body()));
    await user.keyboard('{Meta>}l{/Meta}');
    await user.keyboard('{Meta>}l{/Meta}');

    await user.keyboard(CMD_Z);

    expect(body().value).toBe('- [ ] buy milk');
  });

  it('leaves the other lines of the note alone', async () => {
    // The claim that makes a checkbox a text edit rather than a document rewrite.
    const { user } = mount({ body: 'header\nbuy milk\nfooter' });
    await waitFor(() => expect(document.activeElement).toBe(body()));
    body().setSelectionRange(9, 9);

    await user.keyboard('{Meta>}l{/Meta}');

    expect(body().value).toBe('header\n- [ ] buy milk\nfooter');
  });

  it('is a real control in the read view, and clicking it rewrites that line', async () => {
    // A `<textarea>` cannot contain a checkbox, which is the entire reason the read view
    // exists. `getByRole('checkbox')` is the assertion that it is a real one: a styled span
    // would neither be found here nor announced as checked.
    const { user, onSave } = mount({ body: '- [ ] ship it\nand notes' });
    await waitFor(() => expect(document.activeElement).toBe(body()));
    await user.keyboard('{Meta>}e{/Meta}');

    const box = await screen.findByRole('checkbox', { name: 'ship it' });
    expect(box).not.toBeChecked();
    await user.click(box);

    expect(await screen.findByRole('checkbox', { name: 'ship it' })).toBeChecked();
    // And it autosaves like any other edit — no new command, no new storage.
    // The fourth argument is the copy it was saved over (`base`, the note's `updatedAt`).
    await waitFor(() => expect(onSave).toHaveBeenCalledWith('n1', '', '- [x] ship it\nand notes', expect.any(String)));
  });
});

describe('the read view', () => {
  it('⌘E shows it and ⌘E puts the text back, with the caret where it was', async () => {
    const { user } = mount({ body: 'first\nsecond' });
    await waitFor(() => expect(document.activeElement).toBe(body()));
    body().setSelectionRange(3, 3);

    await user.keyboard('{Meta>}e{/Meta}');
    expect(screen.queryByLabelText('Note')).not.toBeInTheDocument();

    // The keymap still reaches this editor with the textarea gone — the read pane holds
    // focus for exactly that reason.
    await user.keyboard('{Meta>}e{/Meta}');
    await waitFor(() => expect(screen.getByLabelText('Note')).toBeInTheDocument());
    expect(caret()).toEqual([3, 3]);
  });

  it('⎋ leaves the read view rather than the note', async () => {
    const { user, onClose } = mount({ body: 'something' });
    await waitFor(() => expect(document.activeElement).toBe(body()));
    await user.keyboard('{Meta>}e{/Meta}');

    await user.keyboard('{Escape}');

    await waitFor(() => expect(screen.getByLabelText('Note')).toBeInTheDocument());
    expect(onClose).not.toHaveBeenCalled();
  });

  it('gives a #-heading emphasis without putting it in the panel’s outline', async () => {
    // Sized rather than promoted to an `<h1>`: a note's first line is not this window's
    // top-level heading, and a screen reader would repeat that claim if it were.
    const { user } = mount({ body: '# Runbook\nstep one' });
    await waitFor(() => expect(document.activeElement).toBe(body()));
    await user.keyboard('{Meta>}e{/Meta}');

    const heading = await screen.findByText('Runbook');
    expect(heading).toHaveAttribute('data-level', '1');
    expect(document.querySelector('.dibs-hub-noteread h1')).toBeNull();
  });

  it('clicking a line hands the text back with the caret on that line', async () => {
    const { user } = mount({ body: 'first\nsecond' });
    await waitFor(() => expect(document.activeElement).toBe(body()));
    await user.keyboard('{Meta>}e{/Meta}');

    await user.click(await screen.findByText('second'));

    await waitFor(() => expect(screen.getByLabelText('Note')).toBeInTheDocument());
    expect(caret()).toEqual([6, 6]);
  });
});

describe('inline Markdown while typing', () => {
  it('↵ continues a list, and ↵ on an empty item ends it', async () => {
    const { user } = mount({ body: '- one' });
    await waitFor(() => expect(document.activeElement).toBe(body()));

    await user.keyboard('{Enter}');
    expect(body().value).toBe('- one\n- ');

    await user.keyboard('{Enter}');
    expect(body().value).toBe('- one\n');
  });

  it('↵ outside a list is still a newline', async () => {
    // The default has to stay the default: a note is prose most of the time.
    const { user } = mount({ body: 'prose' });
    await waitFor(() => expect(document.activeElement).toBe(body()));

    await user.keyboard('{Enter}more');

    expect(body().value).toBe('prose\nmore');
  });

  it('⌘B wraps the selection and keeps it selected', async () => {
    const { user } = mount({ body: 'make me bold' });
    await waitFor(() => expect(document.activeElement).toBe(body()));
    body().setSelectionRange(8, 12);

    await user.keyboard('{Meta>}b{/Meta}');

    expect(body().value).toBe('make me **bold**');
    expect(caret()).toEqual([10, 14]);
  });

  it('⌘I wraps in one asterisk, and a second press takes it off', async () => {
    const { user } = mount({ body: 'stress this' });
    await waitFor(() => expect(document.activeElement).toBe(body()));
    body().setSelectionRange(0, 6);

    await user.keyboard('{Meta>}i{/Meta}');
    expect(body().value).toBe('*stress* this');

    await user.keyboard('{Meta>}i{/Meta}');
    expect(body().value).toBe('stress this');
  });
});

/**
 * A note written in Japanese, Chinese or Korean.
 *
 * A note is the longest thing a user types in their own language here, and the editor gives
 * meaning to the two keys a composition ends on: ↵ inside a list starts the next item, and ⎋
 * leaves the note. WebKit runs the input method before it dispatches the DOM `keydown`, so the
 * ↵ that accepts 会議 and the ⎋ that dismisses the candidate window arrive *after*
 * `compositionend`, with `isComposing` false and `keyCode` 229 the only sign the input method
 * took them (see `isImeKeystroke`). Reading only `isComposing`, the editor added a bullet under
 * every accepted candidate in a list and closed the note on every dismissed one.
 *
 * Each key is sent in both shapes it arrives in, then the user's own key as the control — so
 * the claim is "the input method's key does nothing", not "the editor stopped listening".
 */
describe('a composition in a note', () => {
  const COMPOSING = { isComposing: true, keyCode: 229 } as const;
  const JUST_ENDED = { isComposing: false, keyCode: 229 } as const;

  it('does not start a list item on the ↵ that accepts a candidate, and does on the next', async () => {
    mount({ body: '- 会議' });
    await waitFor(() => expect(document.activeElement).toBe(body()));

    fireEvent.keyDown(body(), { key: 'Enter', code: 'Enter', ...COMPOSING });
    fireEvent.keyDown(body(), { key: 'Enter', code: 'Enter', ...JUST_ENDED });
    expect(body().value).toBe('- 会議');

    fireEvent.keyDown(body(), { key: 'Enter', code: 'Enter', keyCode: 13 });
    await waitFor(() => expect(body().value).toBe('- 会議\n- '));
  });

  it('stays open on the ⎋ that dismisses the candidates, and closes on the next', async () => {
    const { onClose } = mount({ body: '会議' });
    await waitFor(() => expect(document.activeElement).toBe(body()));

    fireEvent.keyDown(body(), { key: 'Escape', code: 'Escape', ...COMPOSING });
    fireEvent.keyDown(body(), { key: 'Escape', code: 'Escape', ...JUST_ENDED });
    expect(onClose).not.toHaveBeenCalled();

    fireEvent.keyDown(body(), { key: 'Escape', code: 'Escape', keyCode: 27 });
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});

describe('⌘⌫ deletes the note, and what was typed goes with it', () => {
  /**
   * The ff1 re-check: a host that answers whether the delete happened (the hub's, a promise) keeps
   * the draft until it has. Refused, the words typed since the last autosave are still there and
   * are saved; deleted, nothing is.
   */
  it('keeps the draft while the delete is asked, saves it when the delete is refused, and nothing when it is done', async () => {
    const user = userEvent.setup();
    let answer!: (deleted: boolean) => void;
    const onDelete = vi.fn(() => new Promise<boolean>((resolve) => (answer = resolve)));
    const onSave = vi.fn((id: string, title: string, text: string) => Promise.resolve(aNote({ id, title, body: text })));
    const flushRef: { current: (() => Promise<string | null>) | null } = { current: null };
    render(
      <NoteEditor note={aNote()} onSave={onSave} onClose={vi.fn()} onDelete={onDelete} onTogglePin={vi.fn()} onError={vi.fn()} flushRef={flushRef} />,
    );
    await waitFor(() => expect(document.activeElement).toBe(body()));
    await user.type(body(), 'a draft');
    await user.keyboard('{Meta>}{Backspace}{/Meta}');
    expect(onDelete).toHaveBeenCalledWith('n1', 'a draft');
    // While the delete is with Rust nothing is written — a save landing after the delete is the
    // bug final #1 fixed — not even when the host asks (a hide, a quit).
    await act(async () => {
      await flushRef.current?.();
    });
    expect(onSave).not.toHaveBeenCalled();
    await act(async () => {
      answer(false);
      await Promise.resolve();
    });
    await waitFor(() => expect(onSave).toHaveBeenCalledWith('n1', '', 'a draft', expect.any(String)));
    expect(body().value).toBe('a draft');
  });

  it('writes nothing on the way out: no save of a note being deleted, so no "That note was deleted" and no "saved" after "removed" (final #1)', async () => {
    // The unmount flush used to save the draft typed since the last autosave — after the delete,
    // since the delete is sent first — so a note deleted within 400 ms of typing answered "That
    // note was deleted, so the change was not saved." to the user who deleted it, and, had the two
    // crossed off the main thread, sync heard "saved" after "removed".
    const user = userEvent.setup();
    const onDelete = vi.fn();
    const onSave = vi.fn((id: string, title: string, text: string) => Promise.resolve(aNote({ id, title, body: text })));
    const onError = vi.fn();
    const { unmount } = render(
      <NoteEditor note={aNote()} onSave={onSave} onClose={vi.fn()} onDelete={onDelete} onTogglePin={vi.fn()} onError={onError} />,
    );
    await waitFor(() => expect(document.activeElement).toBe(body()));
    await user.type(body(), 'a secret');
    await user.keyboard('{Meta>}{Backspace}{/Meta}');
    expect(onDelete).toHaveBeenCalledWith('n1', expect.any(String));
    // The unmount's flush runs as the editor goes, and the autosave's timer goes with it.
    unmount();
    await Promise.resolve();
    expect(onSave).not.toHaveBeenCalled();
    expect(onError).not.toHaveBeenCalled();
  });
});

/**
 * The re-check of st040 (PROBE-3): ⎋, a mode switch or opening another note unmounts the editor
 * with a refused save still unresolved. The typing cannot be written over the other change without
 * the user's say, so it is not — but it is said, never dropped without a word.
 */
describe('leaving the editor with a refused save on screen', () => {
  it('says the typing was not kept (PROBE-3)', async () => {
    const user = userEvent.setup();
    const onError = vi.fn();
    const onSave = vi.fn(() => Promise.reject(new NoteChangedElsewhere(aNote({ body: 'bread', updatedAt: '2026-09-17T11:00:00.000Z' }))));
    const { unmount } = render(
      <NoteEditor note={aNote()} onSave={onSave} onClose={vi.fn()} onDelete={vi.fn()} onTogglePin={vi.fn()} onError={onError} />,
    );
    await user.type(screen.getByLabelText('Note'), 'milk');
    await screen.findByRole('button', { name: 'Keep mine' }, { timeout: 3000 });
    act(() => unmount());
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(onError).toHaveBeenCalledWith(expect.stringContaining('what you typed was not saved'));
  });

  it('hands a host that can keep it the words it could not write', async () => {
    const user = userEvent.setup();
    const onLeftUnsaved = vi.fn();
    const onSave = vi.fn(() => Promise.reject(new NoteChangedElsewhere(aNote({ body: 'bread', updatedAt: '2026-09-17T11:00:00.000Z' }))));
    const { unmount } = render(
      <NoteEditor
        note={aNote()}
        onSave={onSave}
        onClose={vi.fn()}
        onDelete={vi.fn()}
        onTogglePin={vi.fn()}
        onError={vi.fn()}
        onLeftUnsaved={onLeftUnsaved}
      />,
    );
    await user.type(screen.getByLabelText('Note'), 'milk');
    await screen.findByRole('button', { name: 'Keep mine' }, { timeout: 3000 });
    act(() => unmount());
    expect(onLeftUnsaved).toHaveBeenCalledWith(expect.objectContaining({ body: 'milk' }));
  });
});

/** The re-check of st040 (#13): Keep mine shows what it writes over, and ⌘Z brings it back. */
describe('Keep mine', () => {
  it('shows the other change before it is written over, and puts it in the undo ring', async () => {
    const user = userEvent.setup();
    const other = aNote({ body: 'bread', updatedAt: '2026-09-17T11:00:00.000Z' });
    const onSave = vi
      .fn()
      .mockImplementationOnce(() => Promise.reject(new NoteChangedElsewhere(other)))
      .mockImplementation((id: string, title: string, text: string) => Promise.resolve(aNote({ id, title, body: text, updatedAt: '2026-09-17T12:00:00.000Z' })));
    render(<NoteEditor note={aNote()} onSave={onSave} onClose={vi.fn()} onDelete={vi.fn()} onTogglePin={vi.fn()} onError={vi.fn()} />);
    await user.type(screen.getByLabelText('Note'), 'milk');
    await screen.findByRole('button', { name: 'Keep mine' }, { timeout: 3000 });
    await user.click(screen.getByRole('button', { name: 'Show the other change' }));
    expect(screen.getByLabelText('The other change')).toHaveTextContent('bread');
    await user.click(screen.getByRole('button', { name: 'Keep mine' }));
    await waitFor(() => expect(onSave).toHaveBeenLastCalledWith('n1', '', 'milk', '2026-09-17T11:00:00.000Z'));
    fireEvent.keyDown(screen.getByLabelText('Note'), { key: 'z', code: 'KeyZ', metaKey: true });
    await waitFor(() => expect((screen.getByLabelText('Note') as HTMLTextAreaElement).value).toBe('bread'));
  });
});

describe('Make sticky in the editor', () => {
  // Catches the editor drawing its ▤ button or its ⌥⌘S hint for a host that offers no sticky —
  // the hub passes none while Stickies are off — which would be a button that does nothing.
  it('the editor draws no Make sticky while the host offers none', () => {
    mount();
    expect(screen.queryByRole('button', { name: 'Make sticky' })).toBeNull();
    expect(document.body.textContent).not.toMatch(/sticky/i);
  });

  it('draws it when the host offers one', () => {
    render(
      <NoteEditor
        note={aNote()}
        onSave={vi.fn(() => Promise.resolve(aNote()))}
        onClose={vi.fn()}
        onDelete={vi.fn()}
        onTogglePin={vi.fn()}
        onError={vi.fn()}
        onMakeSticky={vi.fn()}
      />,
    );
    expect(screen.getByRole('button', { name: 'Make sticky' })).toBeInTheDocument();
  });
});
