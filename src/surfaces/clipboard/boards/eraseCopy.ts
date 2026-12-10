/**
 * What Clear and Erase everything say about boards and snippets (design §3.4), and Erase
 * everything about Ask's conversations — for the Clear sheet (`ClearConfirm.tsx`), whose copy the
 * integrator owns.
 *
 * `ERASE_EVERYTHING_KEEPS_BOARDS_AND_SNIPPETS` mirrors Rust's constant of the same name in
 * `src-tauri/src/store/boards.rs`, which is the whole of the decision; a Rust test
 * (`the_erase_copy_says_what_the_erase_does`) fails if the two disagree, so flipping the decision
 * is the Rust line and this one.
 *
 * `false` since the owner's ruling 3 (2026-10-29): Erase everything takes the boards — names and
 * all — and the snippets, hidden ones included. The notes stay.
 */
export const ERASE_EVERYTHING_KEEPS_BOARDS_AND_SNIPPETS = false;

/** Under "Clear unpinned": a clip on a board is kept as a pin is. */
export const CLEAR_KEEPS_BOARD_CLIPS = 'Clips on boards are kept too.';

/**
 * Erase everything erases Ask's kept conversations too — the owner's decision of 2026-11-05, which
 * reversed the bug hunt's sentence (F2-3) that they were kept, with whatever clip text they hold.
 * Mirrors Rust's constant of the same name in `src-tauri/src/store/conversations.rs`, which is the
 * whole of the decision; `the_erase_copy_says_what_the_erase_does_to_conversations` fails if the two
 * disagree.
 *
 * "On this Mac": conversations never sync, and another Mac's Erase everything reaches this one as an
 * erase of each clip it knew (`sync::store_history`), which leaves this Mac's conversations alone —
 * so with sync on, the conversations this sheet erases are this Mac's, and the other Macs keep
 * theirs. "Clear history when Dibs quits" keeps them (its own tooltip says so).
 */
export const ERASE_EVERYTHING_ERASES_CONVERSATIONS = true;

/** Under "Erase everything now": what it does to Ask's conversations, from the constant. */
export const ERASE_ASK = ERASE_EVERYTHING_ERASES_CONVERSATIONS
  ? 'Ask’s conversations on this Mac are erased as well.'
  : 'Ask’s kept conversations are kept too, with whatever clip text they hold — delete them in Ask’s ⌘Y.';

export function eraseEverythingKeeps(): string {
  return ERASE_EVERYTHING_KEEPS_BOARDS_AND_SNIPPETS
    ? `Notes, snippets and board names are kept. ${ERASE_ASK}`
    : `Notes are kept; boards and snippets are erased too. ${ERASE_ASK}`;
}
