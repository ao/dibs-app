/**
 * A delete you can take back (`DIBS-M55`), as the assembled panel shows it.
 *
 * The window itself — that a deleted clip keeps its row and its files, that the purge erases
 * both, that a hidden clip is never held — is asserted in `src-tauri/src/store/trash.rs`. This
 * file asserts the half only the surface can show: that the user is told how to undo, that the
 * row comes back where it was without the list being refetched, and that ⌘Z shares the search
 * field without stealing its typing.
 */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent, { type UserEvent } from '@testing-library/user-event';
import type { Clip } from '@dibs/api';
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { ClipboardSurface } from './ClipboardSurface';
import { DESTRUCTIVE_CONFIRMATION_MIN_AGE_MS } from '../../ui/DestructiveConfirmation';
import { callsTo, defaultFakeSettings, emitMock, fake, makeClip, resetFake } from './testing';

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
});

const ONE = makeClip({ id: 'one', previewText: 'first clip' });
const TWO = makeClip({ id: 'two', previewText: 'second clip' });
const THREE = makeClip({ id: 'three', previewText: 'third clip' });

async function renderSurface(clips: Clip[], mode: 'clips' | 'all' = 'clips'): Promise<UserEvent> {
  fake.clips = clips.map((c) => ({ ...c }));
  const user = userEvent.setup();
  render(<ClipboardSurface initialMode={mode} />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  if (clips.length > 0) await screen.findAllByRole('option');
  return user;
}

function rowTexts(): string[] {
  return screen.queryAllByRole('option').map((row) => row.textContent ?? '');
}

function searchField(): HTMLInputElement {
  return (screen.queryByLabelText('Search clipboard history') ??
    screen.getByLabelText('Search everything')) as HTMLInputElement;
}

/** ⌘Z, dispatched on the field so `defaultPrevented` says whether the panel took it. */
function pressUndo(extra: KeyboardEventInit = {}): boolean {
  const event = new KeyboardEvent('keydown', {
    bubbles: true,
    cancelable: true,
    code: 'KeyZ',
    key: 'z',
    metaKey: true,
    ...extra,
  });
  searchField().dispatchEvent(event);
  return event.defaultPrevented;
}

/** Enter begun after the shared destructive-decision reading interval, without sleeping. */
function pressDecidedEnter(target: Element): boolean {
  const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'Enter', code: 'Enter' });
  Object.defineProperty(event, 'timeStamp', {
    value: performance.now() + DESTRUCTIVE_CONFIRMATION_MIN_AGE_MS,
  });
  const accepted = fireEvent(target, event);
  fireEvent.click(target);
  return accepted;
}

async function deleteSelected(user: UserEvent) {
  const before = callsTo('delete_clip').length;
  await user.keyboard('{Alt>}[Backspace]{/Alt}');
  await waitFor(() => expect(callsTo('delete_clip')).toHaveLength(before + 1));
}

describe('after a delete', () => {
  it('drops the row, says how to undo it, and Undo puts the same row back in place without a refetch', async () => {
    // DIBS-M55 criterion 11. The no-refetch clause is DIBS-098 criterion 1 applied to the
    // inverse verb: `clip:removed` drops one row, and nothing used to add one back.
    const user = await renderSurface([ONE, TWO, THREE]);
    await user.keyboard('{ArrowDown}');
    await deleteSelected(user);

    await waitFor(() => expect(rowTexts().some((t) => t.includes('second clip'))).toBe(false));
    const toast = await screen.findByRole('status');
    expect(toast).toHaveTextContent('Deleted. ⌘Z puts it back for 7 days.');
    // Move off the gap the delete left, so the restored row being selected below is the
    // panel choosing it rather than the selection index happening to point there.
    await user.keyboard('{ArrowUp}');
    const listCalls = callsTo('list_clips').length;

    await user.click(within(toast).getByRole('button', { name: 'Undo' }));

    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(3));
    expect(rowTexts().map((t) => t.match(/(first|second|third) clip/)?.[0])).toEqual([
      'first clip',
      'second clip',
      'third clip',
    ]);
    expect(callsTo('undo_delete')).toHaveLength(1);
    expect(callsTo('list_clips')).toHaveLength(listCalls);
    expect(await screen.findByText('Put back 1 clip.')).toBeInTheDocument();
    // The restored row is the selected one, so the user can see what came back.
    const selected = screen
      .getAllByRole('option')
      .find((row) => row.getAttribute('aria-selected') === 'true');
    expect(selected).toHaveTextContent('second clip');
  });

  it('⌘Z from the empty field does what the Undo button does', async () => {
    const user = await renderSurface([ONE, TWO]);
    await deleteSelected(user);
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(1));

    expect(pressUndo()).toBe(true);

    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(2));
    expect(callsTo('undo_delete')).toHaveLength(1);
  });

  it('⌘Z right after deleting from a filtered list undoes the delete, not the typing', async () => {
    // The delete is the newer action, and a filtered list is exactly where a user deletes
    // the wrong row. The field keeps its text.
    const user = await renderSurface([ONE, TWO]);
    await user.type(searchField(), 'clip');
    await waitFor(() => expect(callsTo('list_clips').at(-1)?.args.query).toBe('clip'));
    await deleteSelected(user);

    expect(pressUndo()).toBe(true);

    await waitFor(() => expect(callsTo('undo_delete')).toHaveLength(1));
    expect(searchField()).toHaveValue('clip');
  });

  it('asks the store before erasing a hidden clip and says the deletion cannot be undone', async () => {
    // A hidden clip bypasses the delete window and is erased at once. Rust must answer that the
    // warning is required before the irreversible IPC is retried with explicit consent.
    const hidden = makeClip({
      id: 'tok',
      previewText: 'prod token',
      pinned: true,
      meta: { label: 'prod token', secret: true },
    });
    const user = await renderSurface([hidden]);

    await user.keyboard('{Alt>}[Backspace]{/Alt}');

    const sheet = await screen.findByRole('dialog');
    expect(sheet).toHaveTextContent('This cannot be undone.');
    expect(callsTo('delete_clip')).toHaveLength(1);
    expect(callsTo('delete_clip')[0]!.args).not.toHaveProperty('hiddenConfirmed');

    const erase = within(sheet).getByRole('button', { name: 'Delete hidden clip for good' });
    pressDecidedEnter(erase);

    await waitFor(() => expect(callsTo('delete_clip')).toHaveLength(2));
    expect(callsTo('delete_clip')[1]!.args).toMatchObject({ hiddenConfirmed: true });
    const toast = await screen.findByRole('status');
    expect(toast).toHaveTextContent('Deleted for good — hidden clips are not kept.');
    expect(within(toast).queryByRole('button', { name: 'Undo' })).toBeNull();
  });

  it('asks before erasing a clip that sync hid after its visible row was drawn', async () => {
    // R8G-8: the rendered row is deliberately stale. The authoritative store has hidden this
    // clip, so the first delete must change nothing and return the irreversible question.
    const visible = makeClip({ id: 'tok', previewText: 'prod token' });
    const user = await renderSurface([visible]);
    fake.clips = [
      makeClip({
        id: 'tok',
        previewText: 'prod token',
        pinned: true,
        meta: { label: 'prod token', secret: true },
      }),
    ];

    await user.keyboard('{Alt>}[Backspace]{/Alt}');

    const sheet = await screen.findByRole('dialog', { name: 'Delete hidden clip?' });
    expect(callsTo('delete_clip')).toHaveLength(1);
    expect(callsTo('delete_clip')[0]!.args).not.toHaveProperty('hiddenConfirmed');
    expect(fake.clips.map((clip) => clip.id)).toEqual(['tok']);

    const erase = within(sheet).getByRole('button', { name: 'Delete hidden clip for good' });
    pressDecidedEnter(erase);

    await waitFor(() => expect(callsTo('delete_clip')).toHaveLength(2));
    expect(callsTo('delete_clip')[1]!.args).toMatchObject({ clipId: 'tok', hiddenConfirmed: true });
    expect(fake.clips).toHaveLength(0);
  });

  it('names the window the setting holds rather than a number in the copy', async () => {
    fake.settings = { ...defaultFakeSettings(), 'clipboard.keepDeletedForDays': 30 };
    const user = await renderSurface([ONE]);
    await deleteSelected(user);
    expect(await screen.findByRole('status')).toHaveTextContent('for 30 days');
  });
});

describe('⌘Z and the search field', () => {
  it('leaves ⌘Z to the field while the user is typing in it', async () => {
    // Stealing the field's own text undo would regress the one control the panel is.
    const user = await renderSurface([ONE, TWO]);
    await user.type(searchField(), 'fir');

    expect(pressUndo()).toBe(false);
    expect(callsTo('undo_delete')).toHaveLength(0);
  });

  it('says so when there is nothing to put back, rather than doing nothing', async () => {
    await renderSurface([ONE]);
    expect(pressUndo()).toBe(true);
    expect(await screen.findByText('Nothing deleted to put back.')).toBeInTheDocument();
  });

  it('leaves ⌘⇧Z alone — redo is the field’s', async () => {
    const user = await renderSurface([ONE, TWO]);
    await deleteSelected(user);
    const event = new KeyboardEvent('keydown', {
      bubbles: true,
      cancelable: true,
      code: 'KeyZ',
      key: 'z',
      metaKey: true,
      shiftKey: true,
    });
    searchField().dispatchEvent(event);
    expect(event.defaultPrevented).toBe(false);
    expect(callsTo('undo_delete')).toHaveLength(0);
  });
});

describe('the window outlives the panel', () => {
  it('puts a clip deleted before the panel was torn down back after it is drawn again', async () => {
    // The stack is the store's, not the component's: closing the window, or restarting the
    // app, must not cost the user the undo the toast promised.
    const user = await renderSurface([ONE, TWO]);
    await deleteSelected(user);
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(1));
    cleanup();

    await renderSurface(fake.clips);
    expect(screen.getAllByRole('option')).toHaveLength(1);
    expect(pressUndo()).toBe(true);

    // No remembered place in a fresh panel, so this one is a refetch — and still correct.
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(2));
  });

  it('walks back through several deletes, the latest first', async () => {
    const user = await renderSurface([ONE, TWO, THREE]);
    await deleteSelected(user); // one
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(2));
    await deleteSelected(user); // two
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(1));

    pressUndo();
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(2));
    expect(rowTexts().some((t) => t.includes('second clip'))).toBe(true);
    expect(rowTexts().some((t) => t.includes('first clip'))).toBe(false);

    pressUndo();
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(3));
  });
});

describe('after a clear', () => {
  it('says the clear can be taken back, and one ⌘Z brings the whole of it back', async () => {
    const user = await renderSurface([ONE, TWO, makeClip({ id: 'p', previewText: 'kept', pinned: true })]);
    await user.click(screen.getByRole('button', { name: /^Clear/ }));
    const dialog = await screen.findByRole('dialog');
    await user.click(within(dialog).getByRole('button', { name: 'Clear unpinned' }));

    const toast = await screen.findByText('Cleared 2 clips. ⌘Z puts them back for 7 days.');
    expect(within(toast).getByRole('button', { name: 'Undo' })).toBeInTheDocument();
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(1));

    expect(pressUndo()).toBe(true);
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(3));
    expect(await screen.findByText('Put back 2 clips.')).toBeInTheDocument();
  });

  it('reloads the list when a ⌘Z puts back more than a page, which the reply answers with a count', async () => {
    // A ⌘Z of a Clear of 100,000 clips answered with every one of them — 54.6 MB of JSON — and
    // merged them into the list one by one (the verifier). More than a page back is now the
    // count alone (`store::trash::UNDO_PAGE`), and the list's first page is fetched again.
    const many = Array.from({ length: 250 }, (_, i) =>
      makeClip({ id: `c${i}`, previewText: `clip ${i}`, lastCopiedAt: `2026-09-14T10:${String(Math.floor(i / 60)).padStart(2, '0')}:${String(i % 60).padStart(2, '0')}Z` }),
    );
    const user = await renderSurface(many);
    await user.click(screen.getByRole('button', { name: /^Clear/ }));
    const dialog = await screen.findByRole('dialog');
    await user.click(within(dialog).getByRole('button', { name: 'Clear unpinned' }));
    await screen.findByText(/^Cleared 250 clips\./);
    // Settled: the Clear's own refetch is in, and the list is empty.
    await waitFor(() => expect(screen.queryAllByRole('option')).toHaveLength(0));
    await new Promise((r) => setTimeout(r, 50));
    const listed = callsTo('list_clips').length;

    expect(pressUndo()).toBe(true);

    expect(await screen.findByText('Put back 250 clips.')).toBeInTheDocument();
    await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(listed));
    await waitFor(() => expect(screen.getAllByRole('option').length).toBeGreaterThan(0));
  });

  it('states the window in the sheet, from the setting, and no longer says it cannot be undone', async () => {
    // DIBS-099 criterion 12: "cannot be undone" became false the day the window landed, and a
    // hard-coded "7 days" would pass this at 7 and lie to every user who chose 30.
    fake.settings = { ...defaultFakeSettings(), 'clipboard.keepDeletedForDays': 30 };
    const user = await renderSurface([ONE]);
    await user.click(screen.getByRole('button', { name: /^Clear/ }));
    const dialog = await screen.findByRole('dialog');

    expect(dialog).toHaveTextContent('30 days');
    expect(dialog).not.toHaveTextContent('7 days');
    // "Cannot be undone" now appears once, on the erase choice, whose whole point it is; the
    // clear itself can be undone and none of its own sentences may say otherwise.
    expect(dialog.querySelector('.dibs-hub-sheet-body')).not.toHaveTextContent(/cannot be undone/i);
    const saying = within(dialog).getAllByText(/cannot be undone/i);
    expect(saying).toHaveLength(1);
    expect(saying[0]).toHaveAttribute('data-erase');
    expect(dialog).toHaveTextContent('Hidden clips are erased at once');
  });
});

describe('⌘Z in All mode', () => {
  it('puts back a clip deleted from the mixed list', async () => {
    // The mixed list claims ⌘Z through its own keymap (`onMixedKeyDown`); nothing tested it,
    // so deleting that claim left every test green.
    const user = await renderSurface([ONE, TWO, THREE], 'all');
    const before = screen.getAllByRole('option').length;
    await deleteSelected(user);
    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(before - 1));

    expect(pressUndo()).toBe(true);

    await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(before));
    expect(callsTo('undo_delete')).toHaveLength(1);
  });
});

describe('who owns ⌘Z after a delete', () => {
  it('gives ⌘Z back to the field once the user types, even while an input method holds the query', async () => {
    // The query is held still during a composition (DIBS-430), so a flag cleared by a query
    // change stayed set: ⌘Z after typing Japanese restored a clip instead of undoing the text.
    // Every `input` clears it now. The ⌘Z here carries no composing flag, so only the reset
    // decides it.
    const user = await renderSurface([ONE, TWO]);
    await deleteSelected(user);
    const field = searchField();
    fireEvent.compositionStart(field);
    fireEvent.change(field, { target: { value: 'にほ' }, nativeEvent: { isComposing: true } });

    expect(pressUndo()).toBe(false);
    expect(callsTo('undo_delete')).toHaveLength(0);
  });

  it('never claims ⌘Z while a composition is open', async () => {
    const user = await renderSurface([ONE, TWO]);
    await deleteSelected(user);

    expect(pressUndo({ isComposing: true })).toBe(false);
    expect(pressUndo({ keyCode: 229 } as KeyboardEventInit)).toBe(false);
    expect(callsTo('undo_delete')).toHaveLength(0);
  });

  it('keeps walking back through the window after a restore, until the user types', async () => {
    // A ⌘Z that put something back is the newest thing the user did, so the next one goes on
    // back through the window even over a filtered list; typing makes the field's undo win.
    const user = await renderSurface([ONE, TWO, THREE]);
    await deleteSelected(user);
    await user.type(searchField(), 'clip');
    await waitFor(() => expect(callsTo('list_clips').at(-1)?.args.query).toBe('clip'));
    await deleteSelected(user);

    expect(pressUndo()).toBe(true);
    await waitFor(() => expect(callsTo('undo_delete')).toHaveLength(1));
    expect(pressUndo()).toBe(true);
    await waitFor(() => expect(callsTo('undo_delete')).toHaveLength(2));

    await user.type(searchField(), 's');
    expect(pressUndo()).toBe(false);
    expect(callsTo('undo_delete')).toHaveLength(2);
  });

  it('treats the toast’s Undo, pressed after typing, as the newest thing the user did', async () => {
    // Typing after the delete gave ⌘Z to the field; then the Undo button put the clip back.
    // That restore is newer than the typing, so the next ⌘Z walks on back through the window.
    const user = await renderSurface([ONE, TWO, THREE]);
    await deleteSelected(user);
    await deleteSelected(user);
    await user.type(searchField(), 'c');
    const toast = await screen.findByRole('status');
    await user.click(within(toast).getByRole('button', { name: 'Undo' }));
    await waitFor(() => expect(callsTo('undo_delete')).toHaveLength(1));

    expect(pressUndo()).toBe(true);
    await waitFor(() => expect(callsTo('undo_delete')).toHaveLength(2));
  });
});

describe('the footer names ⌘Z while the window holds something', () => {
  it('appears after a delete and goes when the window is empty again', async () => {
    // DIBS-M55 criterion 11, after the toast has gone: without it nothing on screen says the
    // deleted clips can still come back.
    const user = await renderSurface([ONE, TWO]);
    expect(screen.queryByText(/put back the last delete/)).toBeNull();

    await deleteSelected(user);
    expect(await screen.findByText('put back the last delete', { exact: false })).toBeInTheDocument();

    pressUndo();
    await waitFor(() => expect(screen.queryByText(/put back the last delete/)).toBeNull());
  });
});

describe('a ⌘Z past the history’s limits', () => {
  it('says how many stayed deleted, and its button opens Storage', async () => {
    // The store put back only what fits (`store::trash::fitting`). A toast that said "Put back"
    // and nothing else would hide the rest until the user went looking.
    const user = await renderSurface([ONE, TWO]);
    await user.click(screen.getByRole('button', { name: /^Clear/ }));
    await user.click(within(await screen.findByRole('dialog')).getByRole('button', { name: 'Clear unpinned' }));
    await waitFor(() => expect(screen.queryAllByRole('option')).toHaveLength(0));
    fake.undoRoom = 0;

    expect(pressUndo()).toBe(true);

    const toast = await screen.findByText(/^Nothing put back: 2 clips/);
    expect(toast).toHaveTextContent('Settings › Storage');
    await user.click(within(toast).getByRole('button', { name: 'Storage settings' }));
    expect(await screen.findByRole('tab', { name: 'Storage', selected: true })).toBeInTheDocument();
  });
});

describe('erasing everything now', () => {
  it('is a separate, named choice that leaves nothing for ⌘Z to bring back', async () => {
    // The laptop-handover case: a clear is held for days and anyone at the keyboard can ⌘Z it
    // back, so the sheet offers the one verb that cannot be undone, and says what it destroys.
    const pinned = makeClip({ id: 'p', previewText: 'kept', pinned: true });
    const user = await renderSurface([ONE, TWO, pinned]);
    await deleteSelected(user);
    await user.click(screen.getByRole('button', { name: /^Clear/ }));
    const dialog = await screen.findByRole('dialog');
    const erase = within(dialog).getByRole('button', { name: /^Erase everything now/ });
    expect(erase).toHaveAccessibleName('Erase everything now — cannot be undone');
    expect(erase).toHaveAccessibleDescription(/pinned and named ones too/);
    expect(erase).toHaveAccessibleDescription(/Every saved shell command and its output is permanently removed/);
    expect(erase).toHaveAccessibleDescription(/Any command Dibs is still running is stopped and does not resume/);
    expect(erase).not.toHaveAttribute('data-default');

    await user.click(erase);
    // It asks again, naming what it will destroy, before it destroys anything.
    const again = await screen.findByRole('dialog', { name: 'Erase 2 clips and 1 deleted item?' });
    expect(again).toHaveTextContent('This cannot be undone.');
    expect(again).toHaveTextContent('Every saved shell command and its output is permanently removed.');
    expect(again).toHaveTextContent('Any command Dibs is still running is stopped and does not resume.');
    expect(callsTo('erase_history')).toHaveLength(0);
    await user.click(within(again).getByRole('button', { name: 'Erase for good' }));

    expect(callsTo('erase_history')).toHaveLength(1);
    expect(callsTo('clear_history')).toHaveLength(0);
    expect(await screen.findByText('Erased 3 clips for good.')).toBeInTheDocument();
    pressUndo();
    expect(await screen.findByText('Nothing deleted to put back.')).toBeInTheDocument();
  });

  it('cannot be reached by ⇥ then ↵ from the sheet’s default: the second step opens on Cancel', async () => {
    // The erase row is the default button's ⇥ neighbour, so ⇥ ↵ from a sheet that opened on
    // "Clear unpinned" used to erase everything. The second step's default is Cancel, and ↵
    // there closes the sheet with nothing erased.
    const user = await renderSurface([ONE, TWO]);
    await user.click(screen.getByRole('button', { name: /^Clear/ }));
    const dialog = await screen.findByRole('dialog');
    expect(document.activeElement).toBe(within(dialog).getByRole('button', { name: 'Clear unpinned' }));

    await user.keyboard('{Tab}');
    expect(document.activeElement).toHaveAccessibleName('Erase everything now — cannot be undone');
    await user.keyboard('{Enter}');
    const again = await screen.findByRole('dialog', { name: /^Erase / });
    await waitFor(() =>
      expect(document.activeElement).toBe(within(again).getByRole('button', { name: 'Cancel' })),
    );
    await user.keyboard('{Enter}');

    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(callsTo('erase_history')).toHaveLength(0);
    expect(callsTo('clear_history')).toHaveLength(0);
  });

  it('erases from the keyboard only by stepping past Cancel on purpose', async () => {
    const user = await renderSurface([ONE, TWO]);
    await user.click(screen.getByRole('button', { name: /^Clear/ }));
    await screen.findByRole('dialog');
    await user.keyboard('{Tab}{Enter}');
    const again = await screen.findByRole('dialog', { name: /^Erase / });
    await waitFor(() =>
      expect(document.activeElement).toBe(within(again).getByRole('button', { name: 'Cancel' })),
    );

    await user.keyboard('{Tab}');
    expect(document.activeElement).toHaveAccessibleName('Erase for good');
    pressDecidedEnter(document.activeElement!);

    await waitFor(() => expect(callsTo('erase_history')).toHaveLength(1));
  });
});

describe('the tray’s Clear history…', () => {
  it('opens the Clear sheet, which the tray cannot draw', async () => {
    // Rust shows the panel and sends `tray:clear-requested`; nothing listened, so the menu
    // item opened the panel and did nothing more.
    await renderSurface([ONE]);
    act(() => emitMock('tray:clear-requested', null));
    expect(await screen.findByRole('dialog', { name: 'Clear the history?' })).toBeInTheDocument();
  });

  it('closes Settings first, so the question is not asked underneath it', async () => {
    // Settings is drawn at z-index 40 and a sheet at 25. Raised under an open pane, the
    // confirmation was out of sight while its "Clear unpinned" held the keyboard — so the next
    // ↵ or Space cleared the history without the user ever seeing the question.
    const user = await renderSurface([ONE]);
    await user.keyboard('{Meta>},{/Meta}');
    await screen.findByLabelText('Search settings');

    act(() => emitMock('tray:clear-requested', null));

    const dialog = await screen.findByRole('dialog', { name: 'Clear the history?' });
    expect(screen.queryByLabelText('Search settings')).toBeNull();
    expect(dialog.contains(document.activeElement)).toBe(true);
  });

  it('is closed by a pane asked for over it, rather than left focused underneath', async () => {
    // The other order: the sheet is up, and Settings… in the menu bar raises the pane over it.
    // The sheet's focused button stayed live beneath a pane that covered it.
    await renderSurface([ONE]);
    act(() => emitMock('tray:clear-requested', null));
    await screen.findByRole('dialog', { name: 'Clear the history?' });

    act(() => emitMock('surface:shown', { surface: 'clipboard', pane: 'settings' }));

    await screen.findByLabelText('Search settings');
    expect(screen.queryByRole('dialog', { name: 'Clear the history?' })).toBeNull();
  });
});

describe('a quit Rust refused', () => {
  it('reaches the screen with its reason', async () => {
    // The tray cannot draw it, so it opens the panel and sends the sentence here.
    await renderSurface([ONE]);
    act(() => emitMock('app:quit-refused', 'Dibs did not quit, because the history could not be erased.'));
    expect(
      await screen.findByText('Dibs did not quit, because the history could not be erased.'),
    ).toBeInTheDocument();
  });
});

describe('an erase on quit that was cut short', () => {
  it('is said once, when the panel first opens after the launch that finished it', async () => {
    // At logout macOS can end Dibs part-way through "Clear history when Dibs quits"; the
    // next launch finishes the erase before capture starts (`trash::finish_pending_forget`).
    // Without a word on screen the user would see an empty history and not know why — or,
    // before that fix, a full one.
    fake.forgetNotice = 3;
    await renderSurface([]);

    expect(await screen.findByText(/finished clearing the history/i)).toBeInTheDocument();
    expect(screen.getByText(/3 clips/)).toBeInTheDocument();
    expect(fake.forgetNotice, 'the notice was not taken, so it would be said again').toBeNull();
  });

  it('says nothing on an ordinary launch', async () => {
    await renderSurface([ONE]);
    await waitFor(() => expect(callsTo('forget_notice').length).toBe(1));
    expect(screen.queryByText(/finished clearing the history/i)).not.toBeInTheDocument();
  });
});

describe('a Clear that was cut short', () => {
  it('is said once, when the panel first opens after the launch that finished it', async () => {
    // A Clear killed between its chunks is finished at the next launch, under its own stamp
    // (`trash::finish_pending_clear`). The history is what the user asked for, but a launch
    // that clears clips with no word would look like Dibs acting on its own.
    fake.clearNotice = 1200;
    await renderSurface([]);

    expect(await screen.findByText(/A Clear was cut short/)).toBeInTheDocument();
    expect(screen.getByText(/1,?200 more clips cleared/)).toBeInTheDocument();
    expect(fake.clearNotice, 'the notice was not taken, so it would be said again').toBeNull();
  });

  it('says nothing on an ordinary launch', async () => {
    await renderSurface([ONE]);
    await waitFor(() => expect(callsTo('clear_notice').length).toBe(1));
    expect(screen.queryByText(/A Clear was cut short/)).not.toBeInTheDocument();
  });
});

