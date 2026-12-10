/**
 * Where a list's cursor goes when the list is rebuilt under it — the one rule the mixed list
 * (⌘1) and the Clips tab (⌘2) both follow.
 *
 * ## The cursor stays with the row the user took it to
 *
 * Rows move while the panel is open: a copy lands as `clip:added` and goes on top, the notes and
 * the commands arrive a debounce after the clips, a pin jumps a clip into the pinned section. A
 * cursor kept as a row *number* then points at whatever slid under it, and ↵ pastes, launches or
 * runs something the user never chose. Tuna treats this as a bug class ("Results no longer
 * reshuffle after first appearing"), and the fix is to remember the row's identity and find it
 * again.
 *
 * ## A cursor nobody moved stays where every answer starts
 *
 * Until the user moves it, the cursor is not on a row anyone chose: it is at the top of the
 * answer, and it has to keep meaning "the best answer" while that answer is refined — a later
 * source arriving, a copy the user just made, and above all a learned latch, which moves the row
 * this query has meant before to the top a moment after the typing stops. A cursor that followed
 * the old top would leave the latched row first on screen and not selected.
 *
 * This used to be decided by the index: row 0 stayed the top, any other row was followed. That
 * could not tell "never moved" from "came back with ↑ or a click": with the cursor brought back
 * to row 0, a copy landing made ↵ paste the new clip. So the mark says whether the user moved it.
 *
 * ## And a new search is a new answer
 *
 * A row is only followed within the search it was chosen in, and a different search puts the
 * cursor at the top whatever the index says — the reset that also says so may not have landed in
 * the same pass. When the row is gone — deleted, evicted, narrowed out — there is nothing to
 * follow, and the cursor is clamped instead.
 */

/** Where the cursor was at the last commit, and what it was on. */
export interface CursorMark {
  /** The row's identity: a clip id, or `rowKey` for a mixed row. */
  readonly key: string;
  /** The search it was on the row under — mode and query, as the caller spells it. */
  readonly search: string;
  /** Its index then. */
  readonly at: number;
  /**
   * Whether the user put it there — an arrow, a click, a jump, a pin it followed — since the
   * last time it was reset to the top of an answer.
   */
  readonly moved: boolean;
  /**
   * The list's row identities at that commit, in order — what a move made since was made on.
   *
   * A key pressed as a source lands is one render with the rebuild (React batches them), so
   * [`cursorAfterRebuild`] sees the index the move made and a mark from before it. Following the
   * mark's own row undid the move: ↓ onto `=` as a source arrived, and ↵ ran the row above it
   * (the `?` sheet's flake in `prefixes.test.tsx`). An index that is not the mark's is the move's,
   * into this list, so the row to follow is the one it reached here. Optional: without it the
   * mark's own row is followed, as it always was.
   */
  readonly on?: readonly string[];
}

/**
 * The index the cursor should have in a rebuilt list.
 *
 * `keys` are the rebuilt list's row identities in order; `current` is the cursor's index as it
 * stands. `top` is where an answer starts — 0, unless the mixed list has an answer row that is
 * not a strong match, which sits above the list without taking the cursor (`AnswerRow.tsx`,
 * `answerTakesTheCursor`).
 */
export function cursorAfterRebuild(
  mark: CursorMark | null,
  search: string,
  keys: readonly string[],
  current: number,
  top = 0,
): number {
  const start = keys.length === 0 ? 0 : Math.min(top, keys.length - 1);
  const clamped = keys.length === 0 ? 0 : Math.min(current, keys.length - 1);
  if (mark !== null && mark.search !== search) return start;
  // Moved since the mark — a key, a click or a follow in the same render as this rebuild: the row
  // it reached in the list it was made on (`CursorMark.on`) is the row to follow, and with that row
  // gone there is nothing to follow.
  if (mark?.on !== undefined && current !== mark.at) {
    const reached = mark.on[current];
    const at = reached === undefined ? -1 : keys.indexOf(reached);
    return at >= 0 ? at : clamped;
  }
  if (mark !== null && mark.moved) {
    const at = keys.indexOf(mark.key);
    if (at >= 0) return at;
  }
  if (top > 0 && (mark === null || !mark.moved)) return start;
  return clamped;
}
