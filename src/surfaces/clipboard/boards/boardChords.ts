/**
 * A board's keys, as rows of the chord table (`keymap/rowChords.ts`) — kept here beside the board
 * verbs, as `files/fileChords.ts` is, so the Help sheet lists them from the keys themselves.
 *
 * | Row | Key | Does |
 * |---|---|---|
 * | a board | → | opens it (↵ too, which every row has) — in All's Boards section as well |
 * | | ⌥R (`hotkey.rename`) | renames it |
 * | | ⌥⌫ (`hotkey.delete`) | deletes the board — no clip goes, and ⌘Z brings it back whole |
 * | | ⌥⌘↑ ⌥⌘↓ | moves it — these three under the chip only, where ⌘Z undoes a delete |
 * | a clip, inside a board | ⌥⌫ | takes it off **this board**; it stays in the history |
 * | | ⌥⌘↑ ⌥⌘↓ | moves it on the board |
 * | any clip | `hotkey.addToBoard` (unbound as shipped) | "Add to board…" |
 *
 * ⌘Z, ⌘↑, ⎋ and the empty field's ⌫ and ← (up to the boards), and ⌘⇧[ ⌘⇧] (the board before or
 * after) mean the same on every row of an open board, so they are `useBoards`'s, not this table's.
 */
import type { Clip } from '@dibs/api';
import { matchesChord, parseAccelerator } from '../accelerator';
import type { ChordSpec, RowChord } from '../keymap/rowChords';
import type { BoardSummary, Direction } from './boardsIpc';

/** What the board keys reach — `useBoards`'s verbs, handed to the table by the surface. */
export interface BoardChordEnv {
  /**
   * The `@boards` chip is open on its list. A board row in All's Boards section is reached by ↵ and
   * →, which open it; renaming, deleting and moving are the chip's, where ⌘Z undoes a delete.
   */
  readonly listed: boolean;
  readonly open: (board: BoardSummary) => void;
  readonly rename: (board: BoardSummary) => void;
  readonly remove: (board: BoardSummary) => void;
  readonly move: (board: BoardSummary, direction: Direction) => void;
  /** ⌥⌫ inside a board: off this board, never out of the history. */
  readonly removeHere: (clip: Clip) => void;
  /** ⌥⌘↑ / ⌥⌘↓ inside a board — refused, and said, while the field holds a search. */
  readonly moveHere: (clip: Clip, direction: Direction) => void;
  readonly addToBoard: (clip: Clip) => void;
}

const accel = (value: string): ChordSpec => ({ kind: 'accelerator', accel: value });

function plain(event: KeyboardEvent): boolean {
  return !event.metaKey && !event.altKey && !event.ctrlKey && !event.shiftKey;
}

/** Where a board row's own keys answer: the chip's list, not All's Boards section (`listed`). */
const LISTED = 'in @boards';

const MOVE_UP = 'Alt+Cmd+Up';
const MOVE_DOWN = 'Alt+Cmd+Down';
const MOVE_UP_CHORD = parseAccelerator(MOVE_UP);
const MOVE_DOWN_CHORD = parseAccelerator(MOVE_DOWN);

/** The board under the cursor, when the row is one — not "New board…", "empty" or "none". */
function boardOf(row: { readonly board: { readonly kind: string } }): BoardSummary | null {
  const data = row.board as { readonly kind: string; readonly board?: BoardSummary };
  return data.kind === 'board' && data.board !== undefined ? data.board : null;
}

/** The keys of a row in the boards list. */
export const BOARD_CHORDS: readonly RowChord<'board'>[] = [
  {
    id: 'board.open',
    label: 'open',
    spec: () => accel('Right'),
    matches: (event, row) => event.key === 'ArrowRight' && plain(event) && boardOf(row) !== null,
    run: (event, row, env) => {
      event.preventDefault();
      const board = boardOf(row);
      if (board !== null) env.boards?.open(board);
    },
  },
  {
    id: 'board.rename',
    label: 'rename',
    helpWhere: LISTED,
    spec: (accels) => accel(accels.rename),
    matches: (event, row, env) => env.boards?.listed === true && matchesChord(event, env.chords.rename) && boardOf(row) !== null,
    run: (event, row, env) => {
      event.preventDefault();
      const board = boardOf(row);
      if (board !== null) env.boards?.rename(board);
    },
  },
  {
    id: 'board.delete',
    label: 'delete board',
    helpWhere: LISTED,
    spec: (accels) => accel(accels.remove),
    matches: (event, row, env) => env.boards?.listed === true && matchesChord(event, env.chords.remove) && boardOf(row) !== null,
    run: (event, row, env) => {
      event.preventDefault();
      const board = boardOf(row);
      if (board !== null) env.boards?.remove(board);
    },
  },
  ...(
    [
      ['up', MOVE_UP, MOVE_UP_CHORD],
      ['down', MOVE_DOWN, MOVE_DOWN_CHORD],
    ] as const
  ).map(
    ([direction, spec, chord]): RowChord<'board'> => ({
      id: `board.move.${direction}`,
      label: `move ${direction}`,
      helpWhere: LISTED,
      spec: () => accel(spec),
      matches: (event, row, env) => env.boards?.listed === true && matchesChord(event, chord) && boardOf(row) !== null,
      run: (event, row, env) => {
        event.preventDefault();
        const board = boardOf(row);
        if (board !== null) env.boards?.move(board, direction);
      },
    }),
  ),
];

/**
 * A clip's keys inside an open board, which come before the clip's own on its row
 * (`within: 'board'`): ⌥⌫ there is "remove from board", never "delete".
 */
export const CLIP_IN_BOARD_CHORDS: readonly RowChord<'clip'>[] = [
  {
    id: 'clip.board.remove',
    label: 'remove from board',
    within: 'board',
    spec: (accels) => accel(accels.remove),
    matches: (event, _row, env) => matchesChord(event, env.chords.remove),
    run: (event, row, env) => {
      event.preventDefault();
      env.boards?.removeHere(row.ranked.clip);
    },
  },
  ...(
    [
      ['up', MOVE_UP, MOVE_UP_CHORD],
      ['down', MOVE_DOWN, MOVE_DOWN_CHORD],
    ] as const
  ).map(
    ([direction, spec, chord]): RowChord<'clip'> => ({
      id: `clip.board.move.${direction}`,
      label: `move ${direction}`,
      within: 'board',
      spec: () => accel(spec),
      matches: (event) => matchesChord(event, chord),
      run: (event, row, env) => {
        event.preventDefault();
        env.boards?.moveHere(row.ranked.clip, direction);
      },
    }),
  ),
];

/** "Add to board…" on any clip row, chip or not, once `hotkey.addToBoard` names a key. */
export const ADD_TO_BOARD_CHORD: RowChord<'clip'> = {
  id: 'clip.addToBoard',
  label: 'add to board…',
  spec: (accels) => accel(accels.addToBoard ?? ''),
  matches: (event, _row, env) => env.boards !== undefined && matchesChord(event, env.chords.addToBoard),
  run: (event, row, env) => {
    event.preventDefault();
    env.boards?.addToBoard(row.ranked.clip);
  },
};
