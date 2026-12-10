/**
 * Boards in the field, as scenarios (design §3, §9) — the real panel over the harness's boards
 * (`src/ipc/mockBoards.ts`), which keeps what Rust keeps: clips by hash, nothing deleted with a
 * board, a deleted board waiting for ⌘Z.
 *
 * Eviction, the delete window and the hidden flag are Rust's and are asserted there
 * (`store/boards.rs`, `store/clips.rs`); these hold the keys and what each sends.
 */
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { UserEvent } from '@testing-library/user-event';
import type { Clip } from '@dibs/api';
import type { BoardSummary } from '@dibs/api/generated/BoardSummary';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../../ipc/client', () => import('../testing'));

import { ClipboardSurface } from '../ClipboardSurface';
import { mockBoards } from '../../../ipc/mockBoards';
import { callsTo, defaultFakeSettings, emitMock, fake, holdCommand, invoke as invokeFake, makeClip, resetFake } from '../testing';

beforeEach(() => {
  resetFake();
  fake.settings = { ...defaultFakeSettings(), 'hotkey.addToBoard': 'Alt+B' };
});

const CLIPS: Clip[] = [
  makeClip({ id: 'one', hash: 'h-one', previewText: 'first clip' }),
  makeClip({ id: 'two', hash: 'h-two', previewText: 'second clip' }),
];

/** A hidden clip: Rust has replaced its preview with its name (`clips::set_secret`), and pinned it. */
const HIDDEN = makeClip({ id: 'hidden', hash: 'h-hidden', previewText: 'Prod token', pinned: true, meta: { secret: true, label: 'Prod token' } });

async function renderHub(clips: readonly Clip[] = CLIPS): Promise<UserEvent> {
  fake.clips = clips.map((clip) => ({ ...clip }));
  const user = userEvent.setup();
  render(<ClipboardSurface />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  await screen.findAllByRole('option');
  return user;
}

const field = () => document.querySelector<HTMLInputElement>('input.dibs-search')!;
const chip = () => document.querySelector('.dibs-hub-scopechip .dibs-hub-scopelabel')?.textContent ?? null;
const rowTitles = () => screen.queryAllByRole('option').map((row) => row.textContent ?? '');
const toast = () => document.querySelector('.dibs-toast')?.textContent ?? '';

/** `@boa` and ⇥: the Boards chip, as a user reaches it. */
async function boardsChip(user: UserEvent): Promise<void> {
  await user.type(field(), '@boa');
  await waitFor(() => expect(rowTitles()[0]).toContain('@boards'));
  await user.keyboard('{Tab}');
  expect(chip()).toBe('Boards');
}

/** Put the cursor's clip on a new board named `name`, by `hotkey.addToBoard`. */
async function addToNewBoard(user: UserEvent, name: string): Promise<void> {
  await user.keyboard('{Alt>}b{/Alt}');
  const find = await screen.findByLabelText('Find a board, or name a new one');
  await user.type(find, name);
  await waitFor(() =>
    expect(within(screen.getByRole('listbox', { name: 'Boards' })).getAllByRole('option').some((o) => o.textContent?.includes('New board'))).toBe(true),
  );
  await user.keyboard('{Enter}');
  await waitFor(() => expect(toast()).toContain(`Added to ${name}`));
}

describe('Scenario: a board is made from the Boards chip', () => {
  it('Given no boards, When I reach @boards and type "Acme" and press ↵, Then the board is made and opened, and says how to fill it', async () => {
    const user = await renderHub();
    await boardsChip(user);
    await waitFor(() => expect(rowTitles().at(-1)).toContain('New board…'));
    await user.type(field(), 'Acme');
    await waitFor(() => expect(rowTitles().at(-1)).toContain('New board'));
    await user.keyboard('{Enter}');
    await waitFor(() => expect(chip()).toBe('Boards › Acme'));
    await waitFor(() => expect(rowTitles()[0]).toContain('Acme is empty'));
    expect(callsTo('board_create')[0]!.args).toEqual({ name: 'Acme' });
  });
});

describe('Scenario: "Add to board…" puts a clip on a board, making it if need be', () => {
  it('When I press the add-to-board key on a clip and name a new board "Rec", Then the clip is added to Rec — by its id', async () => {
    const user = await renderHub();
    await addToNewBoard(user, 'Rec');
    const add = callsTo('board_add')[0]!.args;
    expect(add.clipIds).toEqual(['one']);
  });
});

describe('Scenario: inside a board, ⌥⌫ takes a clip off the board and leaves it in the history', () => {
  it('When I open Rec and press ⌥⌫ on its clip, Then it is off the board but not deleted, and ⌘Z puts it back', async () => {
    const user = await renderHub();
    await addToNewBoard(user, 'Rec');
    await boardsChip(user);
    await waitFor(() => expect(rowTitles()[0]).toContain('Rec'));
    await user.keyboard('{Enter}');
    await waitFor(() => expect(chip()).toBe('Boards › Rec'));
    await waitFor(() => expect(rowTitles()[0]).toContain('first clip'));
    await user.keyboard('{Alt>}{Backspace}{/Alt}');
    await waitFor(() => expect(toast()).toContain('Removed from Rec'));
    expect(callsTo('board_remove')).toHaveLength(1);
    expect(callsTo('delete_clip')).toHaveLength(0);
    expect(fake.clips.some((c) => c.id === 'one')).toBe(true);
    await user.keyboard('{Meta>}z{/Meta}');
    await waitFor(() => expect(callsTo('board_restore_member')).toHaveLength(1));
    await waitFor(() => expect(rowTitles()[0]).toContain('first clip'));
  });
});

describe('Scenario: the keys inside a board', () => {
  it('⌥⌘↓ moves a clip down; ⌘↑ goes back to the boards; ⌫ in the empty field does too', async () => {
    const user = await renderHub();
    await addToNewBoard(user, 'Rec');
    // A second clip on Rec: the cursor on "second clip", the same key, the board by name.
    await user.keyboard('{ArrowDown}');
    await user.keyboard('{Alt>}b{/Alt}');
    const find = await screen.findByLabelText('Find a board, or name a new one');
    await user.type(find, 'Rec');
    await waitFor(() => expect(within(screen.getByRole('listbox', { name: 'Boards' })).getAllByRole('option')[0]!.textContent).toContain('Rec'));
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('board_add')).toHaveLength(2));

    await boardsChip(user);
    await user.keyboard('{Enter}');
    await waitFor(() => expect(chip()).toBe('Boards › Rec'));
    await waitFor(() => expect(rowTitles().slice(0, 2)).toEqual([expect.stringContaining('second clip'), expect.stringContaining('first clip')]));
    await user.keyboard('{Alt>}{Meta>}{ArrowDown}{/Meta}{/Alt}');
    await waitFor(() => expect(callsTo('board_move_clip')[0]!.args.direction).toBe('down'));
    await waitFor(() => expect(rowTitles()[0]).toContain('first clip'));

    await user.keyboard('{Meta>}{ArrowUp}{/Meta}');
    await waitFor(() => expect(chip()).toBe('Boards'));
    await user.keyboard('{Enter}');
    await waitFor(() => expect(chip()).toBe('Boards › Rec'));
    await user.keyboard('{Backspace}');
    await waitFor(() => expect(chip()).toBe('Boards'));
  });
});

describe('Scenario: deleting a board deletes no clip, and ⌘Z brings it back whole', () => {
  it('When I press ⌥⌫ on Rec, Then it goes with a toast that its clips stay, and ⌘Z brings it back', async () => {
    const user = await renderHub();
    await addToNewBoard(user, 'Rec');
    await boardsChip(user);
    await waitFor(() => expect(rowTitles()[0]).toContain('Rec'));
    await user.keyboard('{Alt>}{Backspace}{/Alt}');
    await waitFor(() => expect(toast()).toContain('Deleted Rec'));
    expect(toast()).toContain('stays in your history');
    expect(fake.clips.some((c) => c.id === 'one')).toBe(true);
    await user.keyboard('{Meta>}z{/Meta}');
    await waitFor(() => expect(callsTo('board_undo_delete')).toHaveLength(1));
    await waitFor(() => expect(rowTitles()[0]).toContain('Rec'));
    expect(rowTitles()[0]).toContain('1 clip');
  });
});

describe('Scenario: a board is found in All by its name, and its clips are not', () => {
  it('When I type "Re" in All, Then a Boards section shows Rec, and ↵ opens it', async () => {
    const user = await renderHub();
    await addToNewBoard(user, 'Recipes');
    await user.type(field(), 'Re');
    // The list for "Re", not the one before it: the Boards section is drawn from the boards at
    // once, while the clips answer a search, so for a moment the last query's two clips sat above
    // it. The ↓s were counted against that list and pressed on the next, and the cursor went past
    // the board to Ask (5 of 7 runs under 96 busy loops on the EC2 builder, 2026-10-29). That the
    // board's clips are not found is this scenario's own claim.
    await waitFor(() => {
      expect(screen.getByRole('group', { name: 'Boards' })).toBeInTheDocument();
      expect(screen.getAllByRole('option').map((o) => o.getAttribute('data-type'))).not.toContain('clip');
    });
    const boardRow = screen.getAllByRole('option').findIndex((o) => o.getAttribute('data-type') === 'board');
    expect(boardRow).toBeGreaterThanOrEqual(0);
    // ↓ to it, then ↵.
    for (let i = 0; i < boardRow; i++) await user.keyboard('{ArrowDown}');
    await user.keyboard('{Enter}');
    await waitFor(() => expect(chip()).toBe('Boards › Recipes'));
  });
});

describe('Scenario: a hidden clip on a board shows its name, never its contents', () => {
  it('Given the hidden clip on a board, Then the board’s row and its list draw "Prod token" and nothing else of it', async () => {
    // Pinned, so it heads the list and the cursor starts on it.
    const user = await renderHub([HIDDEN, ...CLIPS]);
    await addToNewBoard(user, 'Keys');
    expect(callsTo('board_add')[0]!.args.clipIds).toEqual(['hidden']);
    await boardsChip(user);
    await waitFor(() => expect(rowTitles()[0]).toContain('Keys'));
    expect(rowTitles()[0]).toContain('Prod token');
  });
});

/** The footer's hints, as read: "↵ open", "⌥⌫ delete board". */
const hints = () =>
  [...document.querySelectorAll('.dibs-hub-footer .dibs-hub-hint')].map((hint) => (hint.textContent ?? '').replace(/\s+/gu, ' ').trim());

describe('Scenario: the footer says what the keys do on a board, and inside one', () => {
  it('On a board row it says ↵ open, → open, ⌥⌫ delete board; on a clip inside the board, ⌥⌫ remove from board', async () => {
    const user = await renderHub();
    await addToNewBoard(user, 'Rec');
    await boardsChip(user);
    await waitFor(() => expect(rowTitles()[0]).toContain('Rec'));
    expect(hints()).toEqual(expect.arrayContaining(['↵ open', '→ open', '⌥⌫ delete board']));
    expect(hints()).not.toContain('↵ paste');
    expect(hints()).not.toContain('→ actions');

    await user.keyboard('{Enter}');
    await waitFor(() => expect(rowTitles()[0]).toContain('first clip'));
    expect(hints()).toContain('⌥⌫ remove from board');
    expect(hints()).not.toContain('⌥⌫ delete');
  });
});

// ── Bug hunt 040 (boards & snippets), the fixes ────────────────────────────────────────────

/** Clips `c0` … `c{n-1}`, newest first, as the history lists them. */
function history(n: number, text = (i: number) => `history ${i}`): Clip[] {
  return Array.from({ length: n }, (_, i) => makeClip({ id: `c${i}`, hash: `h${i}`, previewText: text(i) }));
}

/** A board made in the harness before the panel opens, holding `clipIds` — the first on top. */
function seedBoard(name: string, clipIds: readonly string[]): BoardSummary {
  const deps = { clips: () => fake.clips };
  const board = mockBoards('board_create', { name }, deps) as BoardSummary;
  if (clipIds.length > 0) mockBoards('board_add', { boardId: board.id, clipIds }, deps);
  return board;
}

/** `@boards`, and ↵ on the board named `name` — the only board, or the first. */
async function openBoard(user: UserEvent, name: string, firstRow: string): Promise<void> {
  await boardsChip(user);
  await waitFor(() => expect(rowTitles()[0]).toContain(name));
  await user.keyboard('{Enter}');
  await waitFor(() => expect(chip()).toBe(`Boards › ${name}`));
  await waitFor(() => expect(rowTitles()[0]).toContain(firstRow));
}

const settle = () => act(() => new Promise((done) => setTimeout(done, 60)));

/** The panel's own list, without the ⌘K overlay's. */
const overlay = () => document.querySelector<HTMLElement>('.dibs-actions-root[data-variant="overlay"]');

/** → on the row under the cursor, ↓ to the verb titled `title`, and ↵. */
async function runVerb(user: UserEvent, title: string): Promise<void> {
  await user.keyboard('{ArrowRight}');
  await waitFor(() => expect(overlay()).not.toBeNull());
  const panel = overlay()!;
  await within(panel).findByText(title);
  const verbs = within(panel).getAllByRole('option');
  const at = verbs.findIndex((option) => (option.textContent ?? '').includes(title));
  expect(at).toBeGreaterThanOrEqual(0);
  for (let i = 0; i < at; i += 1) await user.keyboard('{ArrowDown}');
  await waitFor(() => expect(within(panel).getAllByRole('option')[at]).toHaveAttribute('aria-selected', 'true'));
  await user.keyboard('{Enter}');
}

describe('Scenario: a clip on a board, older than the newest 200, is the board’s to act on (#1)', () => {
  it('Given 230 clips and the oldest alone on "Old", When I open Old and press ⌥R on it, Then the name field stays up', async () => {
    fake.clips = history(230, (i) => `clip number ${i}`);
    seedBoard('Old', ['c229']);
    const user = await renderHub(fake.clips);
    await openBoard(user, 'Old', 'clip number 229');
    await user.keyboard('{Alt>}r{/Alt}');
    await screen.findByLabelText('Name this clip');
    await settle();
    // It used to close the moment it opened: the clip was in no list the panel looked it up in.
    expect(screen.queryByLabelText('Name this clip')).not.toBeNull();
  });
});

describe('Scenario: ⌘6–⌘9 inside a board count the board’s clips, and paste nothing where no clip is drawn (#2)', () => {
  it('Given a board of two and a history of eight, When I press ⌘6 in the board, under ; and in the boards list, Then nothing is pasted', async () => {
    fake.clips = history(8);
    seedBoard('Two', ['c0', 'c1']);
    const user = await renderHub(fake.clips);
    await openBoard(user, 'Two', 'history 0');
    await user.keyboard('{Meta>}6{/Meta}');
    await settle();
    expect(callsTo('paste_clip')).toHaveLength(0);

    await user.keyboard('{Meta>}{ArrowUp}{/Meta}');
    await waitFor(() => expect(chip()).toBe('Boards'));
    await user.keyboard('{Meta>}6{/Meta}');
    await settle();
    expect(callsTo('paste_clip')).toHaveLength(0);
  });

  it('Given a board of seven in its own order, When I press ⌘6 in it, Then its sixth clip is pasted — not the history’s', async () => {
    fake.clips = history(8);
    seedBoard('Seven', ['c7', 'c6', 'c5', 'c4', 'c3', 'c2', 'c1']);
    const user = await renderHub(fake.clips);
    await openBoard(user, 'Seven', 'history 7');
    await user.keyboard('{Meta>}6{/Meta}');
    await waitFor(() => expect(callsTo('paste_clip')).toHaveLength(1));
    expect(callsTo('paste_clip')[0]!.args.id).toBe('c2');
  });
});

describe('Scenario: the cursor goes with what ⌥⌘↓ moves, so a second press moves it again (#5)', () => {
  it('Given a board of three, When I press ⌥⌘↓ twice on its top clip, Then the same clip moves down twice', async () => {
    fake.clips = history(3);
    seedBoard('Three', ['c0', 'c1', 'c2']);
    const user = await renderHub(fake.clips);
    await openBoard(user, 'Three', 'history 0');
    await user.keyboard('{Alt>}{Meta>}{ArrowDown}{/Meta}{/Alt}');
    await waitFor(() => expect(rowTitles().slice(0, 3)).toEqual([expect.stringContaining('history 1'), expect.stringContaining('history 0'), expect.stringContaining('history 2')]));
    await settle();
    await user.keyboard('{Alt>}{Meta>}{ArrowDown}{/Meta}{/Alt}');
    await waitFor(() => expect(callsTo('board_move_clip')).toHaveLength(2));
    expect(callsTo('board_move_clip').map((c) => c.args.clipId)).toEqual(['c0', 'c0']);
    await waitFor(() => expect(rowTitles()[2]).toContain('history 0'));
  });

  it('Given three boards, When I press ⌥⌘↓ twice on the first, Then the same board moves down twice', async () => {
    fake.clips = history(1);
    const [a] = ['A', 'B', 'C'].map((name) => seedBoard(name, []));
    const user = await renderHub(fake.clips);
    await boardsChip(user);
    await waitFor(() => expect(rowTitles()[0]).toContain('A'));
    await user.keyboard('{Alt>}{Meta>}{ArrowDown}{/Meta}{/Alt}');
    await waitFor(() => expect(rowTitles()[1]).toContain('A'));
    await settle();
    await user.keyboard('{Alt>}{Meta>}{ArrowDown}{/Meta}{/Alt}');
    await waitFor(() => expect(callsTo('board_move')).toHaveLength(2));
    expect(callsTo('board_move').map((c) => c.args.id)).toEqual([a!.id, a!.id]);
  });

  it('When I leave a board, Then the cursor is on the board I left (nit)', async () => {
    fake.clips = history(4);
    ['A', 'B', 'C'].forEach((name) => seedBoard(name, name === 'C' ? ['c0', 'c1', 'c2', 'c3'] : []));
    const user = await renderHub(fake.clips);
    await boardsChip(user);
    await waitFor(() => expect(rowTitles()[2]).toContain('C'));
    await user.keyboard('{ArrowDown}{ArrowDown}{Enter}');
    await waitFor(() => expect(rowTitles()[0]).toContain('history 0'));
    await user.keyboard('{ArrowDown}');
    await user.keyboard('{Meta>}{ArrowUp}{/Meta}');
    await waitFor(() => expect(chip()).toBe('Boards'));
    await waitFor(() => expect(screen.getAllByRole('option').find((o) => o.getAttribute('aria-selected') === 'true')?.textContent).toContain('C'));
  });
});

describe('Scenario: what is typed under @boards is searched nowhere else (#8)', () => {
  it('When I type "Sam" in the boards list and in a board, Then no All source is asked for it', async () => {
    fake.settings['recall.semantic'] = true;
    fake.clips = history(2);
    seedBoard('Rec', ['c0']);
    const user = await renderHub(fake.clips);
    await boardsChip(user);
    await user.type(field(), 'Sam');
    await settle();
    await settle();
    await user.clear(field());
    await user.keyboard('{Enter}');
    await waitFor(() => expect(chip()).toBe('Boards › Rec'));
    await user.type(field(), 'Smith');
    await settle();
    await settle();
    const leaked = fake.calls.filter((c) => !c.cmd.startsWith('board') && /Sam|Smith/u.test(JSON.stringify(c.args)));
    expect(leaked.map((c) => c.cmd)).toEqual([]);
  });
});

describe('Scenario: "Delete from history" on a board’s clip, with its ⌘Z (#11)', () => {
  it('When I run → "Delete from history" on a clip in a board, Then it is deleted from the history and its row goes; ⌘Z brings it back', async () => {
    fake.actions = [...fake.actions, { id: 'board.deleteFromHistory', title: 'Delete from history', kind: 'clip' }];
    fake.actionResult = { type: 'reveal', view: 'boards:deleteFromHistory' };
    fake.clips = history(2);
    seedBoard('Rec', ['c0']);
    const user = await renderHub(fake.clips);
    await openBoard(user, 'Rec', 'history 0');
    await runVerb(user, 'Delete from history');
    await waitFor(() => expect(callsTo('delete_clip')).toHaveLength(1));
    expect(callsTo('delete_clip')[0]!.args.id ?? callsTo('delete_clip')[0]!.args.clipId).toBe('c0');
    expect(callsTo('board_remove')).toHaveLength(0);
    await waitFor(() => expect(rowTitles()[0]).toContain('Rec is empty'));
    await user.keyboard('{Meta>}z{/Meta}');
    await waitFor(() => expect(callsTo('undo_delete')).toHaveLength(1));
    await waitFor(() => expect(rowTitles()[0]).toContain('history 0'));
  });
});

describe('Scenario: ⌘Z under @boards follows the field, and reaches every board the window holds (#12, final #5)', () => {
  it('Given a board deleted before the panel opened, When I delete another and press ⌘Z three times, Then the one I deleted comes back, then the older one, and the third ⌘Z is the panel’s', async () => {
    // Final hunt 040 #5: ⌘Z reached only the boards deleted since the panel opened, so a board
    // deleted in an earlier opening could not be put back for the rest of its window — while the
    // Storage tooltip promised ⌘Z until then. Now ⌘Z in the list walks back through every board the
    // window holds, newest first, as the panel's ⌘Z does through clips; with none left it is the
    // panel's.
    fake.clips = history(1);
    const old = seedBoard('Old', []);
    mockBoards('board_delete', { id: old.id }, { clips: () => fake.clips });
    seedBoard('Rec', []);
    const user = await renderHub(fake.clips);
    await boardsChip(user);
    await waitFor(() => expect(rowTitles()[0]).toContain('Rec'));
    await user.keyboard('{Alt>}{Backspace}{/Alt}');
    await waitFor(() => expect(toast()).toContain('Deleted Rec'));
    await user.keyboard('{Meta>}z{/Meta}');
    await waitFor(() => expect(toast()).toContain('Rec is back'));
    await user.keyboard('{Meta>}z{/Meta}');
    await waitFor(() => expect(toast()).toContain('Old is back'));
    expect(callsTo('undo_delete')).toHaveLength(0);
    await user.keyboard('{Meta>}z{/Meta}');
    // Nothing of the boards' is left in the window, so ⌘Z is the panel's clip undo.
    await waitFor(() => expect(callsTo('undo_delete')).toHaveLength(1));
    expect(callsTo('board_undo_delete')).toHaveLength(2);
  });

  it('When I delete a board and type, Then ⌘Z is the field’s own — and on a layout with no Latin z, ⌘Z by position still puts the board back', async () => {
    fake.clips = history(1);
    seedBoard('Rec', []);
    const user = await renderHub(fake.clips);
    await boardsChip(user);
    await waitFor(() => expect(rowTitles()[0]).toContain('Rec'));
    await user.keyboard('{Alt>}{Backspace}{/Alt}');
    await waitFor(() => expect(toast()).toContain('Deleted Rec'));
    await user.type(field(), 're');
    await user.keyboard('{Meta>}z{/Meta}');
    await settle();
    expect(callsTo('board_undo_delete')).toHaveLength(0);

    await user.clear(field());
    // Russian: WebKit reports the layout's letter, at Z's position.
    fireEvent.keyDown(field(), { key: 'я', code: 'KeyZ', metaKey: true });
    await waitFor(() => expect(callsTo('board_undo_delete')).toHaveLength(1));
  });
});

describe('Scenario: marks and "Add to board…" work together (#18)', () => {
  it('Inside a board, ⇥ marks the clip under the cursor', async () => {
    fake.clips = history(2);
    seedBoard('Rec', ['c1', 'c0']);
    const user = await renderHub(fake.clips);
    await openBoard(user, 'Rec', 'history 1');
    await user.keyboard('{Tab}');
    await waitFor(() => expect(callsTo('stack_mark')).toHaveLength(1));
    expect(callsTo('stack_mark')[0]!.args.clipId).toBe('c1');
  });

  it('In Clips (⌘2), the add-to-board key adds the one marked clip — not the clip under the cursor', async () => {
    fake.clips = history(3);
    const user = await renderHub(fake.clips);
    await user.keyboard('{Meta>}2{/Meta}');
    await waitFor(() => expect(document.querySelector('.dibs-hub-root')?.getAttribute('data-mode')).toBe('clips'));
    await user.keyboard('{Tab}');
    await waitFor(() => expect(callsTo('stack_mark')).toHaveLength(1));
    await user.keyboard('{ArrowDown}');
    await user.keyboard('{Alt>}b{/Alt}');
    const find = await screen.findByLabelText('Find a board, or name a new one');
    expect(screen.getByRole('dialog').textContent).toContain('Add 1 marked clip to board');
    await user.type(find, 'Keep');
    await waitFor(() => expect(within(screen.getByRole('listbox', { name: 'Boards' })).getAllByRole('option').some((o) => o.textContent?.includes('New board'))).toBe(true));
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('board_add')).toHaveLength(1));
    expect(callsTo('board_add')[0]!.args.clipIds).toEqual(['c0']);
  });
});

describe('Scenario: a clip renamed while its board is open is redrawn from the event, not read again (#20)', () => {
  it('When `clip:updated` arrives for a clip on the open board, Then its row shows it and the board is not read again', async () => {
    fake.clips = history(2);
    seedBoard('Rec', ['c0']);
    const user = await renderHub(fake.clips);
    await openBoard(user, 'Rec', 'history 0');
    const reads = callsTo('board_clips').length;
    act(() => emitMock('clip:updated', { ...fake.clips[0]!, previewText: 'renamed elsewhere' }));
    await waitFor(() => expect(rowTitles()[0]).toContain('renamed elsewhere'));
    await settle();
    expect(callsTo('board_clips')).toHaveLength(reads);
  });

  it('And a clip removed while the panel is hidden reads no board list until it is shown (nit)', async () => {
    fake.clips = history(2);
    seedBoard('Rec', ['c0']);
    await renderHub(fake.clips);
    act(() => emitMock('surface:hidden', { surface: 'clipboard' }));
    const lists = callsTo('boards_list').length;
    act(() => emitMock('clip:removed', { id: 'c1' }));
    await settle();
    expect(callsTo('boards_list')).toHaveLength(lists);
  });
});

describe('Scenario: the small things inside a board (nits)', () => {
  it('⌥⌫ on a clip already taken off the board says so, and offers no ⌘Z', async () => {
    fake.clips = history(2);
    const rec = seedBoard('Rec', ['c0']);
    const user = await renderHub(fake.clips);
    await openBoard(user, 'Rec', 'history 0');
    // Another Mac, or a moment ago: it is no longer on the board.
    mockBoards('board_remove', { boardId: rec.id, clipId: 'c0' }, { clips: () => fake.clips });
    await user.keyboard('{Alt>}{Backspace}{/Alt}');
    await waitFor(() => expect(toast()).toContain('not on Rec'));
    expect(toast()).not.toContain('⌘Z');
  });

  it('"Remove from board…" offers Undo, which puts the clip back', async () => {
    fake.actions = [...fake.actions, { id: 'board.remove', title: 'Remove from board…', kind: 'clip' }];
    fake.actionResult = { type: 'reveal', view: 'boards:remove' };
    fake.clips = history(2);
    seedBoard('Rec', ['c0']);
    const user = await renderHub(fake.clips);
    await runVerb(user, 'Remove from board…');
    await waitFor(() => expect(within(screen.getByRole('listbox', { name: 'Boards' })).getAllByRole('option')[0]!.textContent).toContain('Rec'));
    await user.keyboard('{Enter}');
    await waitFor(() => expect(toast()).toContain('Removed from Rec'));
    await user.click(screen.getByRole('button', { name: 'Undo' }));
    await waitFor(() => expect(callsTo('board_restore_member')).toHaveLength(1));
  });

  it('A board’s name is drawn isolated from the text around it (dir: its own)', async () => {
    fake.clips = history(1);
    seedBoard('שלום', []);
    const user = await renderHub(fake.clips);
    await boardsChip(user);
    await waitFor(() => expect(rowTitles()[0]).toContain('שלום'));
    expect(document.querySelector('[data-type="board"] bdi')?.textContent).toBe('שלום');
  });
});

describe('Scenario: a board’s filter is not All’s search (nit)', () => {
  it('↵ on a board’s clip, found by typing in the board, teaches All’s ranking nothing', async () => {
    fake.clips = history(2);
    seedBoard('Rec', ['c0']);
    const user = await renderHub(fake.clips);
    await openBoard(user, 'Rec', 'history 0');
    await user.type(field(), 'hist');
    await waitFor(() => expect(rowTitles()[0]).toContain('history 0'));
    await user.keyboard('{Enter}');
    await waitFor(() => expect(callsTo('paste_clip')).toHaveLength(1));
    expect(callsTo('record_query_choice')).toHaveLength(0);
  });
});

// ── Re-check of bug hunt 040's fixes ───────────────────────────────────────────────────────

describe('Scenario (re-check): a hidden clip deleted from the history inside a board leaves ⌘Z to what can come back (#11, #12)', () => {
  it('Given Rec holds two clips, When I take one off and delete the other — hidden, so erased — from the history, Then ⌘Z puts the first back on Rec', async () => {
    fake.actions = [...fake.actions, { id: 'board.deleteFromHistory', title: 'Delete from history', kind: 'clip' }];
    fake.actionResult = { type: 'reveal', view: 'boards:deleteFromHistory' };
    fake.clips = [
      makeClip({ id: 'c0', hash: 'h0', previewText: 'history 0' }),
      makeClip({ id: 'c1', hash: 'h1', previewText: 'Prod token', meta: { secret: true, label: 'Prod token' } }),
    ];
    seedBoard('Rec', ['c0', 'c1']);
    const user = await renderHub(fake.clips);
    await openBoard(user, 'Rec', 'history 0');
    await user.keyboard('{Alt>}{Backspace}{/Alt}');
    await waitFor(() => expect(toast()).toContain('Removed from Rec'));
    await waitFor(() => expect(rowTitles()[0]).toContain('Prod token'));
    await runVerb(user, 'Delete from history');
    const deleteQuestion = await screen.findByRole('dialog', { name: 'Delete hidden clip?' });
    expect(callsTo('delete_clip')).toHaveLength(1);
    expect(callsTo('delete_clip')[0]!.args).not.toHaveProperty('hiddenConfirmed');
    await user.click(within(deleteQuestion).getByRole('button', { name: 'Delete hidden clip for good' }));
    await waitFor(() => expect(callsTo('delete_clip')).toHaveLength(2));
    expect(callsTo('delete_clip')[1]!.args).toMatchObject({ hiddenConfirmed: true });
    await waitFor(() => expect(toast()).toContain('Deleted for good'));
    await user.keyboard('{Meta>}z{/Meta}');
    // The erase offered no ⌘Z, so ⌘Z is the removal's: "history 0" goes back on Rec — the delete
    // window, which holds nothing of this board's, is not asked.
    await waitFor(() => expect(callsTo('board_restore_member')).toHaveLength(1));
    expect(callsTo('undo_delete')).toHaveLength(0);
  });
});

describe('Scenario: ⌘Z in @boards reaches a board deleted in an earlier opening of the panel (final #5)', () => {
  it('Given a board deleted, When the panel is hidden and opened again, Then ⌘Z in @boards still brings it back — the window holds it', async () => {
    fake.clips = history(1);
    seedBoard('Rec', []);
    seedBoard('Keep', []);
    const user = await renderHub(fake.clips);
    await boardsChip(user);
    await waitFor(() => expect(rowTitles()[0]).toContain('Rec'));
    await user.keyboard('{Alt>}{Backspace}{/Alt}');
    await waitFor(() => expect(toast()).toContain('Deleted Rec'));
    act(() => emitMock('surface:hidden', { surface: 'clipboard' }));
    act(() => emitMock('surface:shown', { surface: 'clipboard' }));
    await settle();
    if (chip() !== 'Boards') await boardsChip(user);
    await waitFor(() => expect(rowTitles()[0]).toContain('Keep'));
    await user.click(field());
    await user.keyboard('{Meta>}z{/Meta}');
    await waitFor(() => expect(callsTo('board_undo_delete')).toHaveLength(1));
    await waitFor(() => expect(toast()).toContain('Rec is back'));
    expect(callsTo('undo_delete')).toHaveLength(0);
  });
});

describe('Scenario (re-check): ⌘Z in the @boards list with nothing of its own to put back is the panel’s (#12)', () => {
  it('Given a clip deleted in All, When I reach @boards and press ⌘Z, Then the clip comes back', async () => {
    fake.clips = history(2);
    seedBoard('Rec', []);
    const user = await renderHub(fake.clips);
    await user.click(field());
    await user.keyboard('{Alt>}{Backspace}{/Alt}');
    await waitFor(() => expect(callsTo('delete_clip')).toHaveLength(1));
    await boardsChip(user);
    await waitFor(() => expect(rowTitles()[0]).toContain('Rec'));
    await user.keyboard('{Meta>}z{/Meta}');
    await waitFor(() => expect(callsTo('undo_delete')).toHaveLength(1));
    expect(callsTo('board_undo_delete')).toHaveLength(0);
  });
});

describe('Scenario (re-check): board commands go to Rust one at a time, in the order asked', () => {
  it('Given three boards, When I press ⌥⌘↓ and at once ⌥⌘↑ on the middle one, Then the ↑ is sent only once the ↓ has answered, and the board ends where it began', async () => {
    fake.clips = history(1);
    ['A', 'B', 'C'].forEach((name) => seedBoard(name, []));
    const user = await renderHub(fake.clips);
    await boardsChip(user);
    await waitFor(() => expect(rowTitles()[2]).toContain('C'));
    await user.keyboard('{ArrowDown}');
    const release = holdCommand('board_move');
    await user.keyboard('{Alt>}{Meta>}{ArrowDown}{/Meta}{/Alt}');
    await user.keyboard('{Alt>}{Meta>}{ArrowUp}{/Meta}{/Alt}');
    await settle();
    // The first is still with Rust: the second waits behind it rather than racing it.
    expect(callsTo('board_move').map((c) => c.args.direction)).toEqual(['down']);
    release();
    await waitFor(() => expect(callsTo('board_move').map((c) => c.args.direction)).toEqual(['down', 'up']));
    await waitFor(() => expect(rowTitles().slice(0, 3)).toEqual([expect.stringContaining('A'), expect.stringContaining('B'), expect.stringContaining('C')]));
  });
});

describe('Scenario: a Clear or an erase reaches the boards on screen (final #7)', () => {
  it('Given Rec open with its clip, When the history is cleared, pins included, Then Rec is drawn empty — not with the clip that went', async () => {
    // Final hunt 040 #7: the boards hook did not listen for `history:cleared`, so an open board,
    // the @boards list and their counts went on showing what the Clear had taken.
    fake.clips = history(2);
    seedBoard('Rec', ['c0']);
    const user = await renderHub(fake.clips);
    await openBoard(user, 'Rec', 'history 0');
    // Rust clears — "pins included" takes the clips on boards too — and says so once.
    await act(async () => {
      await invokeFake('clear_history', { keepPinned: false });
    });
    act(() => emitMock('history:cleared', null));
    await waitFor(() => expect(rowTitles()[0]).toContain('Rec is empty'));
  });

  it('Given the boards list, When everything is erased, Then no board is listed and ⌘Z brings none back', async () => {
    fake.clips = history(1);
    seedBoard('Rec', ['c0']);
    const old = seedBoard('Old', []);
    mockBoards('board_delete', { id: old.id }, { clips: () => fake.clips });
    const user = await renderHub(fake.clips);
    await boardsChip(user);
    await waitFor(() => expect(rowTitles()[0]).toContain('Rec'));
    // Erase everything takes the boards, names and all (owner ruling 3), and the window with them.
    await act(async () => {
      await invokeFake('erase_history', {});
    });
    act(() => emitMock('history:cleared', null));
    await waitFor(() => expect(rowTitles().some((t) => t.includes('Rec'))).toBe(false));
    await user.click(field());
    await user.keyboard('{Meta>}z{/Meta}');
    await waitFor(() => expect(callsTo('undo_delete')).toHaveLength(1));
    expect(callsTo('board_undo_delete')).toHaveLength(0);
  });
});

describe('Scenario: a burst of evictions reads an open board a bounded number of times (final #12)', () => {
  it('Given Rec open, When fifty clips are removed at once, Then Rec and the list are read again at most twice each — not fifty times', async () => {
    // Final hunt 040 #12: each `clip:removed` re-read the whole open board (up to a thousand clips)
    // and the board list, so a big eviction drain was thousands of full reads.
    fake.clips = history(60);
    seedBoard('Rec', ['c0']);
    const user = await renderHub(fake.clips);
    await openBoard(user, 'Rec', 'history 0');
    await settle();
    const clipsBefore = callsTo('board_clips').length;
    const listBefore = callsTo('boards_list').length;
    act(() => {
      for (let i = 10; i < 60; i += 1) emitMock('clip:removed', { id: `c${i}` });
    });
    await settle();
    expect(callsTo('board_clips').length - clipsBefore).toBeGreaterThan(0);
    expect(callsTo('board_clips').length - clipsBefore).toBeLessThanOrEqual(2);
    expect(callsTo('boards_list').length - listBefore).toBeLessThanOrEqual(2);
  });
});

describe('Scenario: ⌘K on a board says what does work (final hunt nit)', () => {
  it('When I press ⌘K on Rec in @boards, Then a toast says a board has no ⌘K verbs, and that ↵ opens it', async () => {
    fake.clips = history(1);
    seedBoard('Rec', []);
    const user = await renderHub(fake.clips);
    await boardsChip(user);
    await waitFor(() => expect(rowTitles()[0]).toContain('Rec'));
    await user.keyboard('{Control>}k{/Control}');
    // Named by the chord it is bound to (`hotkey.actions`), which jsdom prints as ⌃K.
    await waitFor(() => expect(toast()).toMatch(/has no \S+ verbs/u));
    expect(toast()).toContain('opens it');
  });

  it('When I press ⌘K on "New board…", Then nothing says ↵ or → opens it — it is no board yet', async () => {
    // The toast above is a board's. On the row that makes one, "↵ or → opens it" was false: ↵
    // there starts a new board (recheck of ff1).
    fake.clips = history(1);
    const user = await renderHub(fake.clips);
    await boardsChip(user);
    await waitFor(() => expect(rowTitles()[0]).toContain('New board'));
    await user.keyboard('{Control>}k{/Control}');
    expect(toast()).not.toMatch(/verbs|opens it/u);
  });
});

describe('Scenario: ⌘Z in @boards follows an erase made in Settings (final #5)', () => {
  it('Given a board deleted, When Settings › Storage erases the deleted items and the pane closes, Then ⌘Z in @boards brings no board back — it is the panel’s', async () => {
    // "Erase deleted items now" takes the deleted boards too, and nothing tells the panel; what
    // ⌘Z reaches is read again as Settings closes, or ⌘Z would offer a board the erase took.
    fake.clips = history(1);
    seedBoard('Rec', []);
    seedBoard('Keep', []);
    const user = await renderHub(fake.clips);
    await boardsChip(user);
    await waitFor(() => expect(rowTitles()[0]).toContain('Rec'));
    await user.keyboard('{Alt>}{Backspace}{/Alt}');
    await waitFor(() => expect(toast()).toContain('Deleted Rec'));
    await user.keyboard('{Meta>},{/Meta}');
    expect(await screen.findByRole('heading', { name: 'Settings' })).toBeInTheDocument();
    await act(async () => {
      await invokeFake('erase_deleted_items', {});
    });
    await user.keyboard('{Escape}');
    await waitFor(() => expect(screen.queryByRole('heading', { name: 'Settings' })).not.toBeInTheDocument());
    await settle();
    await user.click(field());
    await user.keyboard('{Meta>}z{/Meta}');
    await waitFor(() => expect(callsTo('undo_delete')).toHaveLength(1));
    expect(callsTo('board_undo_delete')).toHaveLength(0);
  });
});

describe('Scenario: a show reads the delete window once (recheck of ff1)', () => {
  it('When the panel is shown, Then Rust is asked what the delete window holds once — not once each by the footer, @boards and `;`', async () => {
    // Each read sums the cost of every clip the window holds, under the store's lock
    // (`trash::held`): `cost` is the clips row's last column, so every held row is read to its
    // end, and after a Clear of a long history that is all of it. The footer's ⌘Z hint asked on
    // every show; final hunt 040 #5 had the boards and the snippets ask too, at the same moment.
    fake.clips = history(1);
    await renderHub(fake.clips);
    await settle();
    const before = callsTo('deleted_items').length;
    act(() => emitMock('surface:shown', { surface: 'clipboard' }));
    await settle();
    expect(callsTo('deleted_items').length - before).toBe(1);
  });
});
