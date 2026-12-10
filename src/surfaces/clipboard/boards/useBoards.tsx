/**
 * Boards in the field (design §3.5): the `@boards` chip's two levels, the keys on them, All's Boards
 * section, and the two sheets — "Add to board…" / "Remove from board…" and naming a board.
 *
 * The surface hands in what it owns — the text, the toast, the parsed chords, the field — and asks
 * this for the rows to draw, the label its chip shows, whether a keystroke was a board's, and what
 * ↵ on a board row does. Every write is Rust's (`boards/commands.rs`), and every refusal is Rust's
 * own sentence.
 *
 * | Where | Key | Does |
 * |---|---|---|
 * | the boards | ↵ or → | opens the board |
 * | | ⌥R | renames it (a sheet) |
 * | | ⌥⌫ | deletes it — no clip goes — and ⌘Z brings it back whole |
 * | | ⌥⌘↑ / ⌥⌘↓ | moves it |
 * | inside a board | every clip key | as everywhere — except ⌥⌫, which takes the clip off **this board** |
 * | | ⌘Z | puts back what was last taken off, or deleted from the history ("Delete from history") |
 * | | ⌥⌘↑ / ⌥⌘↓ | moves the clip (with nothing typed) |
 * | | ⌘↑, ⎋ or ⌫ or ← in the empty field | back to the boards |
 * | | ⌘⇧[ / ⌘⇧] | the board before or after |
 *
 * **⌘Z is the field's own undo while the field holds text typed since the last delete**, as in
 * All (`undoDelete.undoRoute`), and it is read as the undo every other key equivalent is
 * (`isUndoChord`: never mid-composition, and by position on a layout with no Latin letters). In
 * the list it puts back the deleted boards the window still holds, newest first — those of an
 * earlier opening too, for as long as `clipboard.keepDeletedForDays` keeps them, as its tooltip
 * promises (final hunt 040 #5) — and with none left, ⌘Z is the panel's, which puts back the clip
 * deleted last. Inside a board it walks back through this visit's removals and history deletes in
 * the order they were made.
 *
 * The keys on a row — → ⌥R ⌥⌫ ⌥⌘↑ ⌥⌘↓, and `hotkey.addToBoard` on any clip — are rows of the chord
 * table (`boards/boardChords.ts`, `keymap/rowChords.ts`), which the Help sheet is read from;
 * [`chordEnv`] is what they reach. The keys every row of a level shares are [`onKeyDown`]'s.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { Clip } from '@dibs/api';
import { onDibsEvent } from '../../../ipc/events';
import { deletedItems } from '../clipboardIpc';
import type { Section } from '../rows';
import type { SearchMode } from '../search';
import { boardStep, isBoardBackspaceUp, isBoardUpChord, isBoardUpFromEmptyField } from '../keymap/levelKeys';
import { isUndoChord, undoRoute } from '../undoDelete';
import { BoardNameSheet, BoardPicker } from './BoardPicker';
import type { BoardChordEnv } from './boardChords';
import {
  addToBoard,
  boardClips,
  boardError,
  createBoard,
  deleteBoard,
  listBoards,
  moveBoard,
  moveClipOnBoard,
  onBoardsAnsweredLate,
  removeFromBoard,
  renameBoard,
  restoreMember,
  undoDeleteBoard,
  type BoardSummary,
  type RemovedMember,
} from './boardsIpc';
import { boardClipSections, boardListSections, boardRow, boardsInAll, type BoardRowItem } from './sections';

/** The views `board.add`, `board.remove` and `board.deleteFromHistory` name (`boards/verbs.rs`). */
export const BOARD_VIEWS = ['boards:add', 'boards:remove'] as const;
export type BoardView = (typeof BOARD_VIEWS)[number];
/** "Delete from history" on a board's clip: the panel's own delete, with its ⌘Z. */
export const BOARD_DELETE_VIEW = 'boards:deleteFromHistory';

export function isBoardView(view: string): view is BoardView {
  return (BOARD_VIEWS as readonly string[]).includes(view);
}

/** A toast's button, as the surface's toast takes one. */
export interface ToastAction {
  readonly label: string;
  readonly onActivate: () => void;
}

export interface BoardsHost {
  /** The `@boards` chip is on. */
  readonly active: boolean;
  /** The field's text, as the searches see it. */
  readonly query: string;
  readonly mode: SearchMode;
  readonly notify: (message: string, variant?: 'info' | 'error', action?: ToastAction) => void;
  /** Empty the field — opening or leaving a board starts it fresh. */
  readonly clearField: () => void;
  /** Turn the `@boards` chip on, from All's Boards section. */
  readonly enterBoards: () => void;
  /**
   * Keep the list's cursor on this row as the list is rebuilt — a moved board or clip, the board
   * just left — rather than on the row number, where the next row slides in under it.
   */
  readonly follow: (type: 'board' | 'clip', id: string) => void;
  /** The clips marked with ⇥, in the order they were marked — what "Add to board…" adds. */
  readonly marked: () => readonly string[];
}

/** What the keys need from the surface at the moment of the keystroke. */
export interface BoardKeyContext {
  /** The field is empty, so ← and ⌫ mean "up" rather than the caret's. */
  readonly fieldEmpty: boolean;
}

type Sheet =
  | { readonly kind: 'picker'; readonly mode: 'add' | 'remove'; readonly clipIds: readonly string[]; readonly marked: boolean }
  | { readonly kind: 'name'; readonly board: BoardSummary | null; readonly initial: string };

/**
 * One thing ⌘Z can put back inside a board: a clip taken off it, or a clip deleted from the
 * history — whose undo is the panel's delete window (`undoDelete`), so this only keeps its place
 * in the order.
 */
type Undoable = { readonly kind: 'member'; readonly member: RemovedMember } | { readonly kind: 'history' };

export function useBoards(host: BoardsHost) {
  const { active, query, mode, notify, clearField, enterBoards, follow, marked } = host;
  const [boards, setBoards] = useState<readonly BoardSummary[]>([]);
  const [open, setOpen] = useState<BoardSummary | null>(null);
  const [clips, setClips] = useState<readonly Clip[]>([]);
  const [sheet, setSheet] = useState<Sheet | null>(null);
  /** What ⌘Z inside the open board puts back, newest last — this visit's only. */
  const undoable = useRef<Undoable[]>([]);
  /**
   * The deleted boards the window holds: what ⌘Z in the list may bring back (final hunt 040 #5).
   * Rust's count (`deleted_items`), read at mount, on every show, after a Clear or an erase and as
   * Settings closes, and moved at once by this hook's own deletes and ⌘Zs, so a ⌘Z pressed before
   * the read answers still reaches the board just deleted.
   */
  const heldBoards = useRef(0);
  /** Bumped by every move of `heldBoards` here: a read asked before one is older than it, and dropped. */
  const heldMoves = useRef(0);
  /** A delete is newer than the last edit to the field, so ⌘Z is the delete's (`undoRoute`). */
  const deletedSinceTyping = useRef(false);
  /** The panel is on screen: a history change while it is hidden is read when it is next shown. */
  const shown = useRef(true);
  const openRef = useRef(open);
  openRef.current = open;

  const reload = useCallback(() => {
    listBoards()
      .then((list) => {
        setBoards(list);
        // The open board's summary follows its renames and counts.
        setOpen((current) => (current === null ? null : (list.find((b) => b.id === current.id) ?? null)));
      })
      .catch(() => setBoards([]));
  }, []);

  const reloadClips = useCallback((board: BoardSummary | null = openRef.current) => {
    if (board === null) return;
    boardClips(board.id)
      .then((found) => {
        if (openRef.current?.id === board.id) setClips(found);
      })
      .catch((err: unknown) => notify(boardError(err), 'error'));
  }, [notify]);

  /** Read how many deleted boards the window holds (`heldBoards`). A failed read keeps the count. */
  const refreshHeld = useCallback(() => {
    const asked = heldMoves.current;
    deletedItems()
      .then((held) => {
        if (asked === heldMoves.current) heldBoards.current = held.boards ?? 0;
      })
      .catch(() => {});
  }, []);

  /**
   * The open board and the list, read again after clips left the history — at most twice for a
   * burst, however long (final hunt 040 #12): each `clip:removed` re-read the whole board (up to a
   * thousand clips) and the list, so an eviction drain of thousands was thousands of full reads.
   * One read in flight at a time; removals that arrive meanwhile ask for one more, after it.
   */
  const rereading = useRef<'idle' | 'reading' | 'again'>('idle');
  const rereadAfterRemovals = useCallback(() => {
    if (rereading.current !== 'idle') {
      rereading.current = 'again';
      return;
    }
    rereading.current = 'reading';
    const board = openRef.current;
    const reads: Promise<unknown>[] = [
      listBoards().then((list) => {
        setBoards(list);
        setOpen((current) => (current === null ? null : (list.find((b) => b.id === current.id) ?? null)));
      }),
    ];
    if (board !== null) {
      reads.push(
        boardClips(board.id)
          .then((found) => {
            if (openRef.current?.id === board.id) setClips(found);
          })
          .catch((err: unknown) => notify(boardError(err), 'error')),
      );
    }
    void Promise.allSettled(reads).then(() => {
      const again = rereading.current === 'again';
      rereading.current = 'idle';
      if (again) rereadAfterRemovals();
    });
  }, [notify]);

  // Read at mount and whenever the panel is shown: boards change only through this panel until they
  // sync, and All's section needs the names before anything is typed.
  useEffect(() => {
    reload();
    refreshHeld();
    let unshown: (() => void) | undefined;
    let unhidden: (() => void) | undefined;
    let unupdated: (() => void) | undefined;
    let unremoved: (() => void) | undefined;
    let uncleared: (() => void) | undefined;
    void onDibsEvent('surface:shown', () => {
      shown.current = true;
      reload();
      refreshHeld();
    }).then((off) => (unshown = off));
    // A fresh panel on every reopen (0.1.9): no board left open behind a hide. The deleted boards
    // stay within ⌘Z's reach for as long as the window holds them (`heldBoards`).
    void onDibsEvent('surface:hidden', () => {
      shown.current = false;
      setOpen(null);
      setSheet(null);
      undoable.current = [];
      deletedSinceTyping.current = false;
    }).then((off) => (unhidden = off));
    // A clip renamed, pinned or hidden while its board is open is drawn as it now is — the event
    // carries it, so the board is not read again (a full board is a thousand clips).
    void onDibsEvent('clip:updated', (updated) => {
      setClips((list) => (list.some((c) => c.id === updated.id) ? list.map((c) => (c.id === updated.id ? updated : c)) : list));
    }).then((off) => (unupdated = off));
    void onDibsEvent('clip:removed', () => {
      // While hidden, nothing draws the counts; `surface:shown` reads them again.
      if (!shown.current) return;
      rereadAfterRemovals();
    }).then((off) => (unremoved = off));
    // A Clear or Erase everything (final hunt 040 #7): the open board, the list and their counts
    // are read again — an erase takes the boards themselves, and closes the one that was open —
    // and so is what ⌘Z reaches. What this visit took off the open board is not put back over a
    // Clear: ⌘Z after one is the Clear's, which is the panel's.
    void onDibsEvent('history:cleared', () => {
      undoable.current = [];
      reload();
      reloadClips();
      refreshHeld();
    }).then((off) => (uncleared = off));
    // A board command Rust answered only after its caller was told it may still finish
    // (`inTurn.ts`): its answer went to nobody, so what it changed is read again.
    const unlate = onBoardsAnsweredLate(() => {
      reload();
      reloadClips();
      refreshHeld();
    });
    return () => {
      unlate();
      unshown?.();
      unhidden?.();
      unupdated?.();
      unremoved?.();
      uncleared?.();
    };
  }, [refreshHeld, reload, reloadClips, rereadAfterRemovals]);

  useEffect(() => {
    if (!active) setOpen(null);
    else reload();
  }, [active, reload]);

  const openBoard = useCallback(
    (board: BoardSummary) => {
      setOpen(board);
      setClips([]);
      undoable.current = [];
      clearField();
      openRef.current = board;
      reloadClips(board);
    },
    [clearField, reloadClips],
  );

  const closeBoard = useCallback(() => {
    const left = openRef.current;
    setOpen(null);
    setClips([]);
    undoable.current = [];
    clearField();
    reload();
    // Back on the board just left, not on whatever row number the clip had.
    if (left !== null) follow('board', boardRow(left).id);
  }, [clearField, follow, reload]);

  const step = useCallback(
    (by: 1 | -1) => {
      const at = boards.findIndex((b) => b.id === openRef.current?.id);
      const next = boards[at + by];
      if (at >= 0 && next !== undefined) openBoard(next);
    },
    [boards, openBoard],
  );

  const create = useCallback(
    (name: string): Promise<BoardSummary | null> =>
      createBoard(name)
        .then((made) => {
          reload();
          return made;
        })
        .catch((err: unknown) => {
          notify(boardError(err), 'error');
          return null;
        }),
    [notify, reload],
  );

  /** ↵ on a board row. */
  const activate = useCallback(
    (row: BoardRowItem) => {
      const data = row.board;
      switch (data.kind) {
        case 'board':
          if (!active) enterBoards();
          openBoard(data.board);
          return;
        case 'new':
          if (data.name === '') {
            setSheet({ kind: 'name', board: null, initial: '' });
            return;
          }
          void create(data.name).then((made) => {
            if (made !== null) openBoard(made);
          });
          return;
        case 'empty':
          notify('Add clips from anywhere: → or ⌘K on a clip, then “Add to board…”');
          return;
        case 'none':
          return;
      }
    },
    [active, create, enterBoards, notify, openBoard],
  );

  /** Put a membership back — ⌘Z inside the board, and the toast's Undo after "Remove from board…". */
  const putBack = useCallback(
    (member: RemovedMember, boardName: string) => {
      restoreMember(member)
        .then(() => {
          reload();
          reloadClips();
          notify(`Back on ${boardName}`);
        })
        .catch((err: unknown) => notify(boardError(err), 'error'));
    },
    [notify, reload, reloadClips],
  );

  const removeHere = useCallback(
    (clip: Clip) => {
      const board = openRef.current;
      if (board === null) return;
      removeFromBoard(board.id, clip.id)
        .then((member) => {
          setClips((list) => list.filter((c) => c.id !== clip.id));
          reload();
          if (member === null) {
            // Taken off already — by another Mac, or a moment ago: nothing to put back.
            notify(`It was not on ${board.name} any more`);
            return;
          }
          undoable.current.push({ kind: 'member', member });
          deletedSinceTyping.current = true;
          notify(`Removed from ${board.name} · ⌘Z puts it back`);
        })
        .catch((err: unknown) => notify(boardError(err), 'error'));
    },
    [notify, reload],
  );

  /**
   * A clip on the open board was deleted from the history (the "Delete from history" verb): its
   * row goes, and — when the delete window holds it (`held`) — ⌘Z inside the board reaches that
   * window in its turn. A hidden clip is erased at once: it takes no turn, so ⌘Z after it is still
   * the removal before it, not whatever older delete the window holds.
   */
  const noteHistoryDelete = useCallback(
    (held: boolean) => {
      if (openRef.current === null) return;
      if (held) undoable.current.push({ kind: 'history' });
      reloadClips();
    },
    [reloadClips],
  );

  /** The field changed: ⌘Z is the field's own again until the next delete (`undoRoute`). */
  const noteTyping = useCallback(() => {
    deletedSinceTyping.current = false;
  }, []);

  /**
   * A keystroke every row of a level shares — `true` when it was the boards' and has been answered:
   * ⌘Z (the boards deleted this session, or what was taken off this board), and inside a board ⌘↑,
   * ⎋ and the empty field's ← (up), and ⌘⇧[ ⌘⇧] (the board before or after). A row's own keys are
   * the table's.
   */
  const onKeyDown = useCallback(
    (event: KeyboardEvent, ctx: BoardKeyContext): boolean => {
      if (!active) return false;
      const board = openRef.current;
      const take = () => {
        event.preventDefault();
        return true;
      };
      // The field's own undo while it holds text typed since the last delete: let it run.
      const undo = isUndoChord(event) && undoRoute({ fieldHasText: !ctx.fieldEmpty, deletedSinceTyping: deletedSinceTyping.current }) === 'restore';

      if (board === null) {
        // With no deleted board in the window, ⌘Z is the panel's: the clip deleted last, wherever
        // it was deleted (`undoDelete`'s routing table), as it was before the chip had a ⌘Z of its
        // own.
        if (!undo || heldBoards.current === 0) return false;
        heldBoards.current -= 1;
        heldMoves.current += 1;
        undoDeleteBoard()
          .then((back) => {
            reload();
            follow('board', boardRow(back).id);
            notify(`${back.name} is back`);
          })
          .catch((err: unknown) => notify(boardError(err), 'error'))
          .finally(refreshHeld);
        return take();
      }

      // Inside a board — the keys the Help sheet lists from these same matchers (`keymap/levelKeys.ts`).
      if (isBoardUpChord(event) || isBoardUpFromEmptyField(event, ctx.fieldEmpty)) {
        closeBoard();
        return take();
      }
      const by = boardStep(event);
      if (by !== null) {
        step(by);
        return take();
      }
      if (undo) {
        const last = undoable.current.pop();
        // A history delete — or nothing of this board's — is the panel's delete window's to undo.
        if (last === undefined || last.kind === 'history') return false;
        putBack(last.member, board.name);
        return take();
      }
      return false;
    },
    [active, closeBoard, follow, notify, putBack, refreshHeld, reload, step],
  );

  /** What a board row's and a board clip's keys reach (`boards/boardChords.ts`). */
  const chordEnv = useCallback(
    (fieldEmpty: boolean): BoardChordEnv => ({
      listed: active && openRef.current === null,
      open: (target) => {
        if (!active) enterBoards();
        openBoard(target);
      },
      rename: (target) => setSheet({ kind: 'name', board: target, initial: target.name }),
      remove: (target) => {
        deleteBoard(target.id)
          .then((gone) => {
            heldBoards.current += 1;
            heldMoves.current += 1;
            deletedSinceTyping.current = true;
            reload();
            refreshHeld();
            notify(`Deleted ${gone.name} — its ${gone.clipCount === 1 ? 'clip stays' : 'clips stay'} in your history · ⌘Z brings it back`);
          })
          .catch((err: unknown) => notify(boardError(err), 'error'));
      },
      move: (target, direction) => {
        // The cursor goes with the board, so a second press moves it again (bug hunt 040 #5).
        follow('board', boardRow(target).id);
        moveBoard(target.id, direction)
          .then((moved) => moved && reload())
          .catch((err: unknown) => notify(boardError(err), 'error'));
      },
      removeHere: (clip) => removeHere(clip),
      moveHere: (clip, direction) => {
        const board = openRef.current;
        if (board === null) return;
        if (!fieldEmpty) {
          notify('Clear the search to reorder the board');
          return;
        }
        follow('clip', clip.id);
        moveClipOnBoard(board.id, clip.id, direction)
          .then((moved) => moved && reloadClips())
          .catch((err: unknown) => notify(boardError(err), 'error'));
      },
      addToBoard: (clip) => {
        const ids = marked();
        setSheet({ kind: 'picker', mode: 'add', clipIds: ids.length > 0 ? ids : [clip.id], marked: ids.length > 0 });
      },
    }),
    [active, enterBoards, follow, marked, notify, openBoard, refreshHeld, reload, reloadClips, removeHere],
  );

  /** The field's own keydown: ⌫ in a board's empty field goes up a level, before the chip goes. */
  const onFieldKeyDown = useCallback(
    (event: React.KeyboardEvent<HTMLInputElement>, fieldEmpty: boolean): boolean => {
      if (!active || openRef.current === null || !isBoardBackspaceUp(event, fieldEmpty)) return false;
      event.preventDefault();
      closeBoard();
      return true;
    },
    [active, closeBoard],
  );

  /** The chip's rows. */
  const sections = useMemo((): readonly Section[] => {
    if (!active) return [];
    return open === null ? boardListSections(boards, query) : boardClipSections(open, clips, query, mode);
  }, [active, boards, clips, mode, open, query]);

  /** All's Boards section for the query, or `null`. */
  const inAll = useMemo(() => boardsInAll(boards, query), [boards, query]);

  /** "Add to board…" or "Remove from board…", on the clips it names. */
  const openPicker = useCallback((view: BoardView, clipIds: readonly string[], fromMarks = false) => {
    if (clipIds.length === 0) return;
    setSheet({ kind: 'picker', mode: view === 'boards:add' ? 'add' : 'remove', clipIds, marked: fromMarks });
  }, []);

  const closeSheet = useCallback(() => setSheet(null), []);

  const sheetElement =
    sheet === null ? null : sheet.kind === 'picker' ? (
      <BoardPicker
        mode={sheet.mode}
        clipIds={sheet.clipIds}
        marked={sheet.marked}
        boards={boards}
        onCreate={create}
        onDone={(message) => {
          setSheet(null);
          reload();
          reloadClips();
          notify(message);
        }}
        onRemoved={(member, board) => {
          setSheet(null);
          reload();
          reloadClips();
          if (openRef.current?.id === member.boardId) {
            undoable.current.push({ kind: 'member', member });
            deletedSinceTyping.current = true;
          }
          notify(`Removed from ${board.name}`, 'info', { label: 'Undo', onActivate: () => putBack(member, board.name) });
        }}
        onError={(message) => notify(message, 'error')}
        onDismiss={closeSheet}
      />
    ) : (
      <BoardNameSheet
        title={sheet.board === null ? 'New board' : `Rename ${sheet.board.name}`}
        initial={sheet.initial}
        onSubmit={(name) => {
          const board = sheet.board;
          const write = board === null ? createBoard(name) : renameBoard(board.id, name);
          return write
            .then((done) => {
              setSheet(null);
              reload();
              if (board === null) {
                if (!active) enterBoards();
                openBoard(done);
              }
              return null;
            })
            .catch((err: unknown) => boardError(err));
        }}
        onDismiss={closeSheet}
      />
    );

  return {
    boards,
    open,
    /** The open board's clips, as drawn — what a verb's view looks its clip up in (`clipById`). */
    clips: open === null ? NO_CLIPS : clips,
    sections,
    inAll,
    /** What the chip says: "Boards" or "Boards › Acme". */
    chipLabel: open === null ? undefined : `Boards › ${open.name}`,
    activate,
    onKeyDown,
    chordEnv,
    /** A board is open under the chip: the clip keys `within: 'board'` answer (`ROW_CHORDS`). */
    inBoard: active && open !== null,
    /** The chip is open on its list of boards, where a board row's ⌥R ⌥⌫ ⌥⌘↑ ⌥⌘↓ answer. */
    listed: active && open === null,
    onFieldKeyDown,
    noteTyping,
    noteHistoryDelete,
    openPicker,
    /** Whether a sheet is up — the surface suspends its keymap under one, as for every sheet. */
    sheetOpen: sheet !== null,
    sheet: sheetElement,
    reload,
    /** Read the open board's clips again — after the delete window puts one back. */
    reloadClips,
    /** Read again how many deleted boards ⌘Z can reach — as Settings, which can erase them, closes. */
    refreshHeld,
    /** For tests and the harness: put clips on a board by id, as the picker does. */
    add: addToBoard,
  };
}

const NO_CLIPS: readonly Clip[] = [];

export type Boards = ReturnType<typeof useBoards>;
