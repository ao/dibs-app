/**
 * Where boards go in the field (design §3.5) — pure, so the order is a test.
 *
 * - **`@boards`** with no board open: the boards, in the user's order, narrowed by the text — and
 *   the offer to make one last: "New board…" with nothing typed, "New board 'Recipes'" when the
 *   text names no board.
 * - **A board open** (`@boards › Acme`): its clips, in the board's order, narrowed by the text with
 *   the user's search mode — clip rows like any other, so every clip key works on them. An empty
 *   board says how to fill it; a narrowing that finds nothing says so.
 * - **In All**: a Boards section after Notes when a board's name has a word starting with what was
 *   typed (two characters or more), at most three. A board's name is never in its clips' search
 *   text (DIBS-M78 criterion 7): typing `acme` finds the board, not the forty clips filed in it.
 */
import { foldText, wordsRust } from '../nameFold';
import type { Clip } from '@dibs/api';
import { clipLabel } from '../format';
import type { RankedClip } from '../results';
import type { Row, Section } from '../rows';
import { createMatcher, type SearchMode } from '../search';
import type { BoardSummary } from './boardsIpc';

/** What a board row is. */
export type BoardRowData =
  | { readonly kind: 'board'; readonly board: BoardSummary }
  /** "New board…" (`name` empty) or "New board 'Recipes'". */
  | { readonly kind: 'new'; readonly name: string }
  /** Inside an empty board: how to fill it. */
  | { readonly kind: 'empty'; readonly board: BoardSummary }
  /**
   * Inside a board, nothing matched the text — or, in regex mode, the text is not a pattern, and
   * `error` says why (`search.ts`'s sentence, as the clip list shows it).
   */
  | { readonly kind: 'none'; readonly board: BoardSummary; readonly text: string; readonly error?: string };

export interface BoardRowItem {
  readonly type: 'board';
  readonly id: string;
  readonly board: BoardRowData;
}

/** All's cap: a board is named, not browsed. */
export const ALL_BOARDS_CAP = 3;

export function boardRow(board: BoardSummary): BoardRowItem {
  return { type: 'board', id: `board:${board.id}`, board: { kind: 'board', board } };
}

/** A board's name as Rust folds it — `store::boards::fold_name`, which `nameFold.ts` mirrors. */
export function foldBoardName(name: string): string {
  return foldText(wordsRust(name));
}

/** Whether a word of `name` starts with `typed`, folded. */
function wordStarts(name: string, typed: string): boolean {
  const key = foldBoardName(typed);
  if (key === '') return false;
  const folded = foldBoardName(name);
  return folded.startsWith(key) || folded.split(' ').some((word) => word.startsWith(key));
}

/** `@boards` with no board open. */
export function boardListSections(boards: readonly BoardSummary[], text: string): readonly Section[] {
  const typed = text.trim();
  const shown =
    typed === ''
      ? boards
      : (() => {
          const starts = boards.filter((b) => wordStarts(b.name, typed));
          const made = createMatcher('fuzzy', typed);
          const fuzzy = made.ok ? boards.filter((b) => !starts.includes(b) && made.matcher(b.name) !== null) : [];
          return [...starts, ...fuzzy];
        })();
  const rows: Row[] = shown.map(boardRow);
  const named = boards.some((b) => foldBoardName(b.name) === foldBoardName(typed));
  if (!named) rows.push({ type: 'board', id: 'board:new', board: { kind: 'new', name: typed } });
  return [{ id: 'boards', title: '', rows }];
}

/** A board's clips, narrowed by `text` in `mode`, in the board's own order. */
export function boardClipSections(
  board: BoardSummary,
  clips: readonly Clip[],
  text: string,
  mode: SearchMode,
): readonly Section[] {
  if (clips.length === 0) {
    return [{ id: 'boards', title: '', rows: [{ type: 'board', id: 'board:empty', board: { kind: 'empty', board } }] }];
  }
  const ranked = narrow(clips, text, mode);
  if (ranked.length === 0) {
    const made = text.trim() === '' ? null : createMatcher(mode, text.trim());
    const error = made !== null && !made.ok ? made.error : undefined;
    return [
      {
        id: 'boards',
        title: '',
        rows: [{ type: 'board', id: 'board:none', board: { kind: 'none', board, text: text.trim(), ...(error === undefined ? {} : { error }) } }],
      },
    ];
  }
  return [{ id: 'clips', title: '', rows: ranked.map((r): Row => ({ type: 'clip', id: r.clip.id, ranked: r })) }];
}

/**
 * The clips `text` matches, by preview or by name, with spans — dropped when neither matches, since
 * a board's clips are matched here and nowhere else (Rust's search does not know boards).
 */
export function narrow(clips: readonly Clip[], text: string, mode: SearchMode): RankedClip[] {
  const typed = text.trim();
  if (typed === '') return clips.map((clip) => ({ clip, spans: [], labelSpans: [] }));
  const made = createMatcher(mode, typed);
  if (!made.ok) return [];
  const out: RankedClip[] = [];
  for (const clip of clips) {
    const match = made.matcher(clip.previewText);
    const label = clipLabel(clip);
    const labelMatch = label === null ? null : made.matcher(label);
    if (match === null && labelMatch === null) continue;
    out.push({ clip, spans: match?.spans ?? [], labelSpans: labelMatch?.spans ?? [] });
  }
  return out;
}

/** All's Boards section for `query`, or `null`. */
export function boardsInAll(boards: readonly BoardSummary[], query: string): Section | null {
  const typed = query.trim();
  if ([...typed].length < 2) return null;
  const rows = boards.filter((b) => wordStarts(b.name, typed)).slice(0, ALL_BOARDS_CAP).map(boardRow);
  return rows.length === 0 ? null : { id: 'boards', title: 'Boards', rows };
}

/** `sections`, with All's Boards section after Notes — or the vault, or the clips — and never on the Help sheet. */
export function placeBoards<S extends { readonly id: string }>(sections: readonly S[], boards: S | null): S[] {
  const out = [...sections];
  if (boards === null || out.some((section) => section.id === 'help')) return out;
  const after = ['notes', 'vault', 'meaning', 'clips', 'kept'].map((id) => out.findIndex((s) => s.id === id)).find((i) => i >= 0);
  if (after !== undefined) {
    out.splice(after + 1, 0, boards);
    return out;
  }
  const askLast = out.length > 0 && out[out.length - 1]!.id === 'ask';
  out.splice(askLast ? out.length - 1 : out.length, 0, boards);
  return out;
}
