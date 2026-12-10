/**
 * The sheets boards open over the panel (design §3.5).
 *
 * - **`BoardPicker`** — "Add to board…" (`boards:add`) and "Remove from board…" (`boards:remove`),
 *   which `boards/verbs.rs` names. The field narrows the boards; a board the clip is already on is
 *   marked ✓; typing a name no board has offers "New board 'x'", which makes it and adds to it. With
 *   clips marked (⇥) the sheet adds all of them, in one write.
 * - **`BoardNameSheet`** — a new board's name, or a board's new one.
 *
 * Every write goes by id, and every refusal is Rust's sentence (`boards/commands.rs`).
 */
import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import { isImeKeystroke } from '../accelerator';
import { PanelSheet } from '../PanelSheet';
import {
  addToBoard,
  boardError,
  boardsForClip,
  removeFromBoard,
  type BoardRef,
  type BoardSummary,
  type RemovedMember,
} from './boardsIpc';
import { foldBoardName } from './sections';
import './boards.css';

/**
 * A keystroke the input method took — the ↵ that accepts a conversion, the ⎋ that closes the
 * candidate window — and so not the sheet's (`isImeKeystroke`, `src/ui/ime.ts`). Stopped here, at
 * the field, so it reaches neither the sheet's ↵ nor `PanelSheet`'s ⎋, which would add to a board
 * named by half a word or close the sheet on the candidate window (bug hunt 040 #4).
 */
export function imeOwns(event: KeyboardEvent<HTMLElement>): boolean {
  if (!isImeKeystroke(event.nativeEvent)) return false;
  event.stopPropagation();
  return true;
}

/** The most characters a board's name keeps — `store::boards::NAME_MAX_CHARS`. */
export const BOARD_NAME_MAX_CHARS = 64;

/**
 * `name` cut as Rust cuts it (`store::boards::clean_name`): at most 64 characters, between
 * graphemes. Not `maxLength`, which counts UTF-16 units — 32 emoji — and cuts through a family
 * emoji's joiners.
 */
export function capBoardName(name: string): string {
  if ([...name].length <= BOARD_NAME_MAX_CHARS) return name;
  const graphemes = [...new Intl.Segmenter(undefined, { granularity: 'grapheme' }).segment(name)].map((s) => s.segment);
  let out = '';
  let chars = 0;
  for (const g of graphemes) {
    const n = [...g].length;
    if (chars + n > BOARD_NAME_MAX_CHARS) break;
    out += g;
    chars += n;
  }
  return out;
}

export interface BoardPickerProps {
  readonly mode: 'add' | 'remove';
  /** The clips it acts on: the one under the cursor, or every marked one. */
  readonly clipIds: readonly string[];
  /** `clipIds` are the clips marked with ⇥, even when only one is. */
  readonly marked?: boolean;
  readonly boards: readonly BoardSummary[];
  /** Make a board; `null` when Rust refused (and said why). */
  readonly onCreate: (name: string) => Promise<BoardSummary | null>;
  /** Done: the sentence to show. */
  readonly onDone: (message: string) => void;
  /** "Remove from board…" took the clip off `board`: what puts it back. */
  readonly onRemoved?: (member: RemovedMember, board: BoardRef) => void;
  readonly onError: (message: string) => void;
  readonly onDismiss: () => void;
}

type Choice = { readonly kind: 'board'; readonly board: BoardSummary | BoardRef } | { readonly kind: 'new'; readonly name: string };

export function BoardPicker({ mode, clipIds, marked = false, boards, onCreate, onDone, onRemoved, onError, onDismiss }: BoardPickerProps) {
  const [query, setQuery] = useState('');
  const [selected, setSelected] = useState(0);
  const [on, setOn] = useState<readonly BoardRef[]>([]);
  const [busy, setBusy] = useState(false);
  const several = clipIds.length > 1;
  const first = clipIds[0] ?? '';
  /** The options, by index, so the selection is scrolled to (the list is 220 px tall). */
  const options = useRef<(HTMLLIElement | null)[]>([]);

  // Which boards the (first) clip is on: the ✓ marks, and the list "Remove from board…" shows.
  useEffect(() => {
    let live = true;
    boardsForClip(first)
      .then((found) => live && setOn(found))
      .catch(() => live && setOn([]));
    return () => {
      live = false;
    };
  }, [first]);

  const choices = useMemo((): readonly Choice[] => {
    const typed = foldBoardName(query);
    const pool: readonly (BoardSummary | BoardRef)[] = mode === 'remove' ? on : boards;
    const shown = pool.filter((b) => typed === '' || foldBoardName(b.name).includes(typed));
    const out: Choice[] = shown.map((board) => ({ kind: 'board', board }));
    const named = pool.some((b) => foldBoardName(b.name) === typed);
    if (mode === 'add' && query.trim() !== '' && !named) out.push({ kind: 'new', name: query.trim() });
    return out;
  }, [boards, mode, on, query]);

  useEffect(() => setSelected(0), [query]);

  // The selection stays in sight as ↓ walks past the list's bottom (bug hunt 040 #16). Optional-
  // called: jsdom has no `scrollIntoView`.
  useEffect(() => {
    options.current[selected]?.scrollIntoView?.({ block: 'nearest' });
  }, [selected]);

  const onBoard = (id: string) => on.some((b) => b.id === id);

  const choose = (choice: Choice | undefined) => {
    if (choice === undefined || busy) return;
    setBusy(true);
    const finish = (message: string) => onDone(message);
    const fail = (err: unknown) => {
      setBusy(false);
      onError(boardError(err));
    };
    if (mode === 'remove') {
      if (choice.kind !== 'board') return;
      const board = choice.board;
      removeFromBoard(board.id, first)
        .then((member) => {
          if (member === null) finish(`It was not on ${board.name} any more`);
          else if (onRemoved) onRemoved(member, board);
          else finish(`Removed from ${board.name}`);
        })
        .catch(fail);
      return;
    }
    const target =
      choice.kind === 'board' ? Promise.resolve<BoardSummary | BoardRef | null>(choice.board) : onCreate(choice.name);
    target
      .then((board) => {
        if (board === null) {
          setBusy(false);
          return;
        }
        if (!several && onBoard(board.id)) {
          finish(`Already on ${board.name}`);
          return;
        }
        return addToBoard(board.id, clipIds).then((outcome) => {
          const parts = [
            outcome.added > 0 ? `Added ${outcome.added === 1 ? '' : `${outcome.added} clips `}to ${outcome.board.name}` : null,
            outcome.already > 0 ? `${outcome.already} already on it` : null,
            outcome.refused > 0 ? `${outcome.refused} not added — ${outcome.board.name} is full` : null,
            outcome.missing > 0 ? `${outcome.missing} gone from the history` : null,
          ].filter((p): p is string => p !== null);
          finish(parts.length > 0 ? parts.join(' · ') : `Already on ${outcome.board.name}`);
        });
      })
      .catch(fail);
  };

  const onFieldKey = (event: KeyboardEvent<HTMLInputElement>) => {
    if (imeOwns(event)) return;
    if (event.key === 'ArrowDown') {
      event.preventDefault();
      setSelected((i) => Math.min(i + 1, Math.max(0, choices.length - 1)));
    } else if (event.key === 'ArrowUp') {
      event.preventDefault();
      setSelected((i) => Math.max(0, i - 1));
    } else if (event.key === 'Enter' && !event.metaKey && !event.altKey && !event.ctrlKey) {
      event.preventDefault();
      choose(choices[selected]);
    }
  };

  const title =
    mode === 'remove'
      ? 'Remove from board'
      : several || marked
        ? `Add ${clipIds.length} marked clip${clipIds.length === 1 ? '' : 's'} to board`
        : 'Add to board';

  return (
    <PanelSheet title={title} onDismiss={onDismiss}>
      <input
        className="dibs-hub-boardsheet-field"
        aria-label={mode === 'remove' ? 'Find a board it is on' : 'Find a board, or name a new one'}
        placeholder={mode === 'remove' ? 'Find a board it is on' : 'Find a board, or name a new one'}
        value={query}
        data-default
        onChange={(e) => setQuery(e.target.value)}
        onKeyDown={onFieldKey}
      />
      <ul className="dibs-hub-boardsheet-list" role="listbox" aria-label="Boards">
        {choices.map((choice, i) => (
          <li
            key={choice.kind === 'board' ? choice.board.id : 'new'}
            ref={(el) => {
              options.current[i] = el;
            }}
            role="option"
            aria-selected={i === selected}
            onMouseDown={() => setSelected(i)}
            onDoubleClick={() => choose(choice)}
          >
            {choice.kind === 'board' ? (
              <>
                <span className="dibs-hub-boardsheet-name">
                  <bdi>{choice.board.name}</bdi>
                </span>
                {mode === 'add' && !several && onBoard(choice.board.id) && (
                  <span className="dibs-hub-boardsheet-on" aria-label="already on it">
                    ✓
                  </span>
                )}
              </>
            ) : (
              <span className="dibs-hub-boardsheet-name">
                New board{' '}
                <q>
                  <bdi>{choice.name}</bdi>
                </q>
              </span>
            )}
          </li>
        ))}
        {choices.length === 0 && (
          <li aria-disabled="true">
            {mode === 'remove' ? 'It is on no board' : boards.length === 0 ? 'Type a name to make your first board' : 'No board has that name'}
          </li>
        )}
      </ul>
      <div className="dibs-hub-sheet-buttons">
        <button type="button" className="dibs-hub-sheet-btn" onClick={onDismiss}>
          Cancel
        </button>
        <button
          type="button"
          className="dibs-hub-sheet-btn"
          data-primary
          disabled={choices[selected] === undefined || busy}
          onClick={() => choose(choices[selected])}
        >
          {mode === 'remove' ? 'Remove' : 'Add'}
        </button>
      </div>
    </PanelSheet>
  );
}

export interface BoardNameSheetProps {
  readonly title: string;
  readonly initial: string;
  /** Write the name; resolves to Rust's refusal, or `null` when it was done. */
  readonly onSubmit: (name: string) => Promise<string | null>;
  readonly onDismiss: () => void;
}

export function BoardNameSheet({ title, initial, onSubmit, onDismiss }: BoardNameSheetProps) {
  const [name, setName] = useState(initial);
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const submit = () => {
    if (busy) return;
    if (name.trim() === '') {
      setProblem('A board needs a name');
      return;
    }
    setBusy(true);
    void onSubmit(name).then((refused) => {
      setBusy(false);
      setProblem(refused);
    });
  };

  return (
    <PanelSheet title={title} onDismiss={onDismiss}>
      <input
        className="dibs-hub-boardsheet-field"
        aria-label="Board name"
        placeholder="Board name"
        value={name}
        data-default
        aria-invalid={problem !== null}
        onChange={(e) => {
          setName(capBoardName(e.target.value));
          setProblem(null);
        }}
        onKeyDown={(e) => {
          if (imeOwns(e)) return;
          if (e.key === 'Enter') {
            e.preventDefault();
            submit();
          }
        }}
      />
      {problem !== null && (
        <p className="dibs-hub-boardsheet-problem" role="alert">
          {problem}
        </p>
      )}
      <div className="dibs-hub-sheet-buttons">
        <button type="button" className="dibs-hub-sheet-btn" onClick={onDismiss}>
          Cancel
        </button>
        <button type="button" className="dibs-hub-sheet-btn" data-primary disabled={busy} onClick={submit}>
          Save
        </button>
      </div>
    </PanelSheet>
  );
}
