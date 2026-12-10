/**
 * What the footer says ↵, → and ⌥⌫ do on a board row — the keys `boards/boardChords.ts` gives it,
 * and ↵'s `useBoards.activate`, so a hint never names a key the row does not answer to.
 */
import type { BoardRowItem } from './sections';

/** One row's three hints; `null` where the key does nothing on that row. */
export interface RowKeyHints {
  readonly enter: string | null;
  readonly right: string | null;
  readonly remove: string | null;
}

/** `listed`: the `@boards` chip is open on its list, where ⌥⌫ deletes a board (not in All's section). */
export function boardRowHints(row: BoardRowItem, listed: boolean): RowKeyHints {
  const data = row.board;
  switch (data.kind) {
    case 'board':
      return { enter: 'open', right: 'open', remove: listed ? 'delete board' : null };
    case 'new':
      return { enter: data.name === '' ? 'name a new board' : 'make it', right: null, remove: null };
    case 'empty':
      return { enter: 'how to add clips', right: null, remove: null };
    case 'none':
      return { enter: null, right: null, remove: null };
  }
}
