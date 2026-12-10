/**
 * The hub's half of stickies: ⌥⌘S on a note row and in the editor, a stickied note opening in its
 * sticky rather than in a second editor, the `>` rows, and the Help sheet naming the key.
 */
import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { UserEvent } from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { Note } from '@dibs/api';

vi.mock('../../ipc/client', () => import('../clipboard/testing'));

import { ClipboardSurface } from '../clipboard/ClipboardSurface';
import { callsTo, defaultFakeSettings, emitMock, fake, resetFake } from '../clipboard/testing';
import { helpKeys } from '../clipboard/keymap/rowChords';
import { dibsCommands } from '../clipboard/dibsCommands';

function aNote(id: string, title: string, body = ''): Note {
  return {
    id,
    title,
    body,
    createdAt: '2026-10-30T10:00:00.000Z',
    updatedAt: '2026-10-30T10:00:00.000Z',
    pinned: false,
    pinAlias: null,
  };
}

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
  fake.notes = [aNote('n1', 'Groceries', 'milk'), aNote('n2', 'Call the bank')];
});

async function renderNotes(): Promise<UserEvent> {
  const user = userEvent.setup();
  render(<ClipboardSurface />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  await user.keyboard('{Meta>}4{/Meta}');
  await waitFor(() => expect(screen.queryAllByRole('option').length).toBe(2));
  return user;
}

describe('making a sticky from the hub', () => {
  it('⌥⌘S on the selected note row makes it a sticky and puts the hub away', async () => {
    const user = await renderNotes();
    const hidesBefore = callsTo('hide_surface').length;
    await user.keyboard('{Alt>}{Meta>}s{/Meta}{/Alt}');
    await waitFor(() => expect(callsTo('sticky_make')).toHaveLength(1));
    expect(callsTo('sticky_make')[0]!.args).toEqual({ noteId: fake.notes[0]!.id });
    await waitFor(() => expect(callsTo('hide_surface').length).toBe(hidesBefore + 1));
  });

  it('the editor’s Make sticky writes the pending save first, then closes the editor', async () => {
    const user = await renderNotes();
    await user.keyboard('{Enter}');
    const body = (await screen.findByLabelText('Note')) as HTMLTextAreaElement;
    await user.type(body, ' and bread');
    await user.click(screen.getByRole('button', { name: 'Make sticky' }));
    await waitFor(() => expect(callsTo('sticky_make')).toHaveLength(1));
    const order = fake.calls.map((call) => call.cmd).filter((cmd) => cmd === 'update_note' || cmd === 'sticky_make');
    expect(order.at(-1)).toBe('sticky_make');
    expect(callsTo('update_note').at(-1)!.args).toMatchObject({ body: expect.stringContaining('and bread') });
    await waitFor(() => expect(screen.queryByLabelText('Note')).not.toBeInTheDocument());
  });

  it('a note that is a sticky opens in its sticky, not in a second editor', async () => {
    fake.stickies.add(fake.notes[0]!.id);
    const user = await renderNotes();
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('sticky_focus_if_open')).toHaveLength(1));
    await waitFor(() => expect(callsTo('hide_surface').length).toBeGreaterThan(0));
    expect(screen.queryByLabelText('Note')).not.toBeInTheDocument();
    expect(callsTo('get_note')).toHaveLength(0);
  });

  it('a note that is not a sticky opens in the editor as before', async () => {
    const user = await renderNotes();
    await user.keyboard('{Enter}');
    expect(await screen.findByLabelText('Note')).toBeInTheDocument();
  });
});

describe('what the hub says', () => {
  /** The re-check's open item 6: a toast names the note the user acted on. */
  it('names the note when it could not be made a sticky', async () => {
    const user = await renderNotes();
    fake.failures.set('sticky_make', 'the disk is full');
    await user.keyboard('{Alt>}{Meta>}s{/Meta}{/Alt}');
    expect(await screen.findByText('Could not make “Groceries” a sticky: the disk is full')).toBeInTheDocument();
  });

  it('names the note from the editor’s button too', async () => {
    const user = await renderNotes();
    await user.keyboard('{Enter}');
    await screen.findByLabelText('Note');
    fake.failures.set('sticky_make', 'the disk is full');
    await user.click(screen.getByRole('button', { name: 'Make sticky' }));
    expect(await screen.findByText('Could not make “Groceries” a sticky: the disk is full')).toBeInTheDocument();
  });
});

describe('two editors of one note', () => {
  /**
   * The re-check's lost edit, from the hub's side: the note was written elsewhere (a sticky, Ask,
   * another Mac) after the notes view opened it, and the notes view's save would have undone it.
   * Refused, and said in the editor with the note's name; the typing stays on screen.
   */
  it('the notes view is told, in its editor, when the note was saved elsewhere first', async () => {
    const user = await renderNotes();
    await user.keyboard('{Enter}');
    const body = (await screen.findByLabelText('Note')) as HTMLTextAreaElement;
    const held = fake.notes[0]!;
    held.body = 'milk, from the sticky';
    held.updatedAt = '2026-10-30T11:00:00.000Z';
    await user.type(body, ' and bread');
    expect(await screen.findByText(/“Groceries” was changed somewhere else after you started typing here/, {}, { timeout: 3000 })).toBeInTheDocument();
    expect(body.value).toBe('milk and bread');
    expect(held.body).toBe('milk, from the sticky');
    expect(callsTo('update_note').at(-1)!.args).toMatchObject({ base: '2026-10-30T10:00:00.000Z' });
  });
});

describe('where the keys are written down', () => {
  it('the Help sheet lists ⌥⌘S on a note row', () => {
    const accels = {
      preview: 'Space',
      pin: 'Alt+P',
      rename: 'Alt+R',
      secret: 'Alt+S',
      openSource: 'Alt+O',
      pasteAs: 'Alt+Enter',
      remove: 'Alt+Backspace',
      actions: 'CmdOrCtrl+K',
    };
    const note = helpKeys(accels).find((group) => group.kind === 'note');
    expect(note?.keys).toEqual([{ id: 'note.makeSticky', keys: '⌥⌘S', label: 'make it a sticky' }]);
  });

  it('the > commands offer New sticky and Show or hide stickies', () => {
    const ids = dibsCommands({ aiEnabled: true, tabsShown: true, shellEnabled: false }).map((c) => c.id);
    expect(ids).toEqual(expect.arrayContaining(['sticky:new', 'stickies:toggle']));
    // Quit stays last.
    expect(ids.at(-1)).toBe('quit');
  });
});

describe('with Stickies off (`stickies.enabled`)', () => {
  const accels = {
    preview: 'Space',
    pin: 'Alt+P',
    rename: 'Alt+R',
    secret: 'Alt+S',
    openSource: 'Alt+O',
    pasteAs: 'Alt+Enter',
    remove: 'Alt+Backspace',
    actions: 'CmdOrCtrl+K',
  };

  // Catches ⌥⌘S reaching `sticky_make` with the switch off — a door the switch was meant to close —
  // and the sheet still naming it, which teaches a key that does nothing (AGENTS.md §1.1).
  it('⌥⌘S on a note does nothing while stickies are off, and the ? sheet does not list it', async () => {
    fake.settings['stickies.enabled'] = false;
    const user = await renderNotes();
    const hidesBefore = callsTo('hide_surface').length;
    await user.keyboard('{Alt>}{Meta>}s{/Meta}{/Alt}');
    // The press asked nothing of Rust and put nothing away. No wall-clock wait (bug class 9): with no
    // editor open there is no save to flush, so a press that got past the switch has sent
    // `sticky_make` within microtasks, which the keyboard's own ticks have drained by now. Asked here,
    // before the control: a press still in flight would swallow the control's (`makeStickyFromHub`'s
    // guard) and then pass for it below.
    expect(callsTo('sticky_make')).toEqual([]);
    expect(callsTo('hide_surface')).toHaveLength(hidesBefore);
    // The control: switched on, the same press makes the sticky and puts the hub away, so the nothing
    // above is the switch's doing, not a press that never landed.
    act(() => emitMock('settings:changed', { key: 'stickies.enabled', value: true }));
    await user.keyboard('{Alt>}{Meta>}s{/Meta}{/Alt}');
    await waitFor(() => expect(callsTo('hide_surface').length).toBe(hidesBefore + 1));
    expect(callsTo('sticky_make')).toHaveLength(1);
    act(() => emitMock('settings:changed', { key: 'stickies.enabled', value: false }));

    expect(helpKeys(accels, { stickies: false }).find((group) => group.kind === 'note')).toBeUndefined();
    expect(helpKeys(accels, { stickies: true }).find((group) => group.kind === 'note')?.keys.map((k) => k.id)).toEqual(['note.makeSticky']);

    // The sheet the user opens, not only the table it is drawn from.
    await user.keyboard('{Meta>}1{/Meta}');
    const field = document.querySelector<HTMLInputElement>('input.dibs-search')!;
    await user.type(field, '?');
    await screen.findByText('One kind only');
    expect(screen.queryByText('make it a sticky')).toBeNull();
  });

  // Catches the editor offering ▤ Make sticky while the hub offers no sticky.
  it('the editor has no Make sticky while stickies are off', async () => {
    fake.settings['stickies.enabled'] = false;
    const user = await renderNotes();
    await user.keyboard('{Enter}');
    await screen.findByLabelText('Note');
    expect(screen.queryByRole('button', { name: 'Make sticky' })).toBeNull();
  });

  // The control: the same sheet with the switch on names the key.
  it('the ? sheet lists ⌥⌘S on a note while stickies are on', async () => {
    const user = await renderNotes();
    await user.keyboard('{Meta>}1{/Meta}');
    const field = document.querySelector<HTMLInputElement>('input.dibs-search')!;
    await user.type(field, '?');
    await screen.findByText('One kind only');
    expect(screen.getByText('make it a sticky')).toBeInTheDocument();
  });
});
