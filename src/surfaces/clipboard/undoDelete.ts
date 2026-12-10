/**
 * A delete you can take back (`DIBS-M55`), as the panel decides it.
 *
 * Rust holds a deleted clip for `clipboard.keepDeletedForDays` and erases it after
 * (`store::trash`). Everything here is the renderer's half of that bargain, kept pure so it is
 * the specification: what ⌘Z means while the search field has focus, what the toast says, and
 * how a restored row goes back where it was without refetching the list.
 *
 * ## Why ⌘Z, and how it shares the field
 *
 * `AGENTS.md` §1.2 asks a destructive verb to say how to undo it, and ⌘Z is the undo every Mac
 * user already knows. It collides with exactly one thing: the search field, which owns the
 * keyboard for the panel's whole lifetime and has its own text undo. So ⌘Z belongs to whichever
 * of the two the user acted on *last* — the rule every editor with one undo stack follows:
 *
 * | Last thing the user did | Field | ⌘Z |
 * |---|---|---|
 * | deleted, cleared, or pressed ⌘Z to put something back | any | puts the next batch back |
 * | typed | has text | the field's own undo — typing is never stolen |
 * | typed, then emptied the field | empty | puts the clip back |
 *
 * "Typed" is **any** `input` on the field, composing or not — not a change of the search query,
 * which is held still while an input method composes and would otherwise leave a delete looking
 * newer than the Japanese the user has typed since. A ⌘Z that put something back is a delete-
 * family action, so a second ⌘Z keeps walking back through the window until the user types,
 * and from then typing wins again. While a composition is open ⌘Z is never claimed at all: the
 * input method owns the keyboard (`isUndoChord`).
 *
 * The third row is the brief's line — "a non-empty search field still undoes typing" — rather
 * than a perfect one: an emptied field's undo would restore what was typed, and that is the one
 * case where ⌘Z reaches the history instead. It says so in a toast either way.
 *
 * ## Why the window is reachable from ⌘Z alone
 *
 * The undo order is the table's: last deleted, first restored, one clear is one press, and it
 * survives the panel closing and the app restarting. So pressing ⌘Z again walks back through
 * every clip still in the window, and no second surface is needed to reach one.
 */
import type { Clip, DeleteOutcome, UndoOutcome } from '@dibs/api';
import { imeHoldsTheKeyboard } from './accelerator';
import { formatRelative, pluralize } from './format';

/**
 * How long a toast that carries an Undo button stays.
 *
 * Longer than an ordinary confirmation's 2.5 s because it carries a control, and a button that
 * leaves while the user is reaching for it is a control that silently does nothing (§1.1). ⌘Z
 * keeps working after it has gone — the toast is the announcement, not the window.
 */
export const UNDO_TOAST_MS = 6000;

/** Who gets ⌘Z: the panel (put a clip back) or the focused search field (undo typing). */
export type UndoRoute = 'restore' | 'field';

export function undoRoute(input: {
  /** The search field holds text. */
  readonly fieldHasText: boolean;
  /** A delete or a clear happened after the last edit to the field. */
  readonly deletedSinceTyping: boolean;
}): UndoRoute {
  if (input.deletedSinceTyping) return 'restore';
  return input.fieldHasText ? 'field' : 'restore';
}

/**
 * ⌘Z itself: ⌘ and Z and nothing else. ⌘⇧Z is redo and stays the field's.
 *
 * **By the character first.** macOS key equivalents are characters, so on AZERTY the undo
 * every other app answers is the key labelled Z, which reports `code: 'KeyW'`; matching the
 * position would put Dibs's undo on the key labelled W. The dead-key rule that makes `code`
 * right for ⌥ chords (`AGENTS.md` §2) does not apply: ⌘ produces no dead key.
 *
 * **By the position only when the layout has no Latin letters.** On Russian, Ukrainian, Greek,
 * Hebrew or Arabic, WebKit reports the layout's own letter — `я`, `ζ`, `ז` — so a character
 * match alone never fires. DIBS-430 #9 answers the same problem for ⌘, by position alone; ⌘Z
 * keeps the position for exactly those layouts, and takes the character first everywhere a
 * Latin Z exists, for AZERTY's sake. The fallback is limited to *letters* that are not Latin
 * rather than to "anything but z": on Dvorak the Z position types `;`, and ⌘; is not undo.
 *
 * Never during a composition (`isComposing`, or WebKit's `keyCode` 229 for a key the input
 * method took — `imeHoldsTheKeyboard`, the signals' one home in `src/ui/ime.ts`): the
 * candidate window owns the keyboard, and a ⌘Z it passes on is about the text being composed,
 * not about the history. Not `isImeKeystroke`, which lets every ⌘ chord through on purpose.
 */
export function isUndoChord(event: {
  readonly key: string;
  readonly code?: string;
  readonly metaKey: boolean;
  readonly ctrlKey: boolean;
  readonly altKey: boolean;
  readonly shiftKey: boolean;
  readonly isComposing?: boolean;
  readonly keyCode?: number;
}): boolean {
  if (imeHoldsTheKeyboard(event)) return false;
  if (!event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return false;
  if (event.key.toLowerCase() === 'z') return true;
  const nonLatinLetter = /^\p{L}$/u.test(event.key) && !/^\p{Script=Latin}$/u.test(event.key);
  return nonLatinLetter && event.code === 'KeyZ';
}


/**
 * What the toast says after ⌥⌫.
 *
 * Three different sentences because there are three different truths, and only Rust knows
 * which one this is: a hidden clip is erased at once and cannot come back, so telling its owner
 * "⌘Z puts it back" would be the one lie this feature could tell.
 */
export function deletedMessage(outcome: DeleteOutcome): string {
  if (outcome.removed === 0) return 'That clip was already gone.';
  if (outcome.recoverable === 0) return 'Deleted for good — hidden clips are not kept.';
  return `Deleted. ⌘Z puts it back for ${pluralize(outcome.keepDays, 'day')}.`;
}

/** What the toast says after Clear. */
export function clearedMessage(outcome: DeleteOutcome): string {
  if (outcome.removed === 0) return 'Nothing to clear.';
  const erased = outcome.removed - outcome.recoverable;
  const cleared = `Cleared ${pluralize(outcome.removed, 'clip')}.`;
  if (outcome.recoverable === 0) return `${cleared} They were hidden, so they are gone for good.`;
  const back = `⌘Z puts ${outcome.recoverable === 1 ? 'it' : 'them'} back for ${pluralize(outcome.keepDays, 'day')}`;
  return erased === 0 ? `${cleared} ${back}.` : `${cleared} ${back}; ${pluralize(erased, 'hidden clip')} went for good.`;
}

/** Whether a toast should offer the Undo button: only when there is something to put back. */
export function offersUndo(outcome: DeleteOutcome): boolean {
  return outcome.recoverable > 0;
}

/**
 * What the toast says after ⌘Z. Never silent: an empty window is said out loud, and so is a
 * batch the history's limits would not take.
 *
 * The clips that did not fit stay deleted (`store::trash::fitting`) because putting them back
 * would have had the next copy's eviction erase them — or a clip the user never touched — for
 * good. The sentence names where the limits are and what to do, so it is a choice the user can
 * act on rather than a loss they learn about later.
 */
export function restoredMessage(outcome: UndoOutcome): string {
  // The count, not the clips: a ⌘Z of more than a page answers with the count alone.
  const back = outcome.restoredCount;
  const left = outcome.stillHeld;
  if (back === 0 && left === 0) return 'Nothing deleted to put back.';
  const days = pluralize(outcome.keepDays, 'day');
  if (back === 0) {
    return `Nothing put back: ${pluralize(left, 'clip')} would go past the history's limits (Settings › Storage). They stay deleted for up to ${days} — raise a limit and press ⌘Z again.`;
  }
  // A full history makes room the way it would have without the delete: the oldest goes —
  // exactly the clips the restore pushed past a limit (`trash::Ranked::displaced`), erased
  // before this is read. Said, because a row leaving the list as a ⌘Z lands is otherwise a
  // mystery.
  const room =
    outcome.evicted > 0
      ? ` The history's oldest ${outcome.evicted === 1 ? 'clip' : `${outcome.evicted} clips`} made room, as without the delete.`
      : '';
  // The latest delete had nothing that fits and an older one came back: say which, because a
  // days-old "Clear everything" returning looks like the last ⌥⌫ otherwise.
  const which =
    outcome.earlierDeleteAt != null
      ? ` from an earlier delete (${formatRelative(outcome.earlierDeleteAt)}) — the latest would go past the history's limits`
      : '';
  const put = `Put back ${pluralize(back, 'clip')}${which}.${room}`;
  if (left === 0) return put;
  return `${put} ${left} more would go past the history's limits (Settings › Storage) and stay deleted for up to ${days} — raise a limit and press ⌘Z again.`;
}

/**
 * What the panel says once after a launch finished an erase on quit that macOS cut short
 * (`store::trash::finish_pending_forget`): an emptied history with no word would read as a
 * history lost; this says it was the setting, kept.
 *
 * With no count when no row was left to erase: the rows had gone before the quit was cut short,
 * or the history was the one this launch moved aside as damaged, whose files the finish erased
 * and whose clips it cannot count. "0 clips were erased" said nothing had been, of a launch that
 * had just erased the whole history.
 */
export function forgetFinishedMessage(erased: number): string {
  const head = 'Dibs finished clearing the history: “Clear history when Dibs quits” was cut short when it last quit';
  if (erased === 0) return `${head}, and was finished now.`;
  return `${head}, so ${pluralize(erased, 'clip')} ${erased === 1 ? 'was' : 'were'} erased now.`;
}

/**
 * What the panel says once after a launch finished a Clear that was cut short
 * (`store::trash::finish_pending_clear`): the history the user had asked to clear is cleared,
 * but a launch that changed it with no word would read as the app doing something on its own.
 */
export function clearFinishedMessage(cleared: number): string {
  return `A Clear was cut short when Dibs last quit, and was finished now: ${pluralize(cleared, 'more clip')} cleared. ⌘Z puts the whole Clear back.`;
}

/** What the toast says after "Erase everything now". */
export function erasedMessage(erased: number): string {
  return erased === 0 ? 'Nothing to erase.' : `Erased ${pluralize(erased, 'clip')} for good.`;
}

/**
 * The footer's quiet reminder while the window holds anything — `DIBS-M55` criterion 11's
 * control after the toast has gone, so the undo is never invisible. Empty when there is
 * nothing to put back: a hint for a chord that would answer "nothing" is not drawn.
 *
 * **No number.** A count of the window read as a promise — "⌘Z put back 900" — when one
 * press puts back one delete, and the history's limits may keep some of it held. What one
 * press does is the honest sentence.
 */
export function deletedHint(count: number): string {
  return count > 0 ? 'put back the last delete' : '';
}

/**
 * The sheet's sentence about the window, for `ClearConfirm` — `DIBS-099` criterion 12.
 *
 * The number comes from the setting rather than from the copy, because a hard-coded "7 days"
 * would pass a test written today and then lie to every user who changed it.
 */
export function clearHorizon(keepDays: number): string {
  return `Cleared clips can be put back with ⌘Z for ${pluralize(keepDays, 'day')}, then they are erased from disk.`;
}

/**
 * Where a removed clip sat in the list, so ⌘Z can put it back in the same place.
 *
 * Anchored on its neighbours' ids rather than on its index alone, because the list moves
 * between a delete and its undo — a new copy arrives at the top, and an index would then put
 * the clip back one row low. `view` is the query and mode it was removed from: the list's
 * membership is the backend's decision, so a placement recorded under one search is not
 * evidence about another, and the caller refetches instead.
 */
export interface Placement {
  readonly view: string;
  /**
   * When it was recorded, as a counter. Several clips go back newest-removal first, because
   * each placement was taken against the list as it stood *after* every earlier removal — so
   * undoing in reverse is what makes each one's neighbours present again when its turn comes.
   */
  readonly seq: number;
  readonly index: number;
  /** The clip above it, or `null` when it was first. */
  readonly after: string | null;
  /** The clip below it, or `null` when it was last. */
  readonly before: string | null;
}

export function placementOf(
  list: readonly Clip[],
  id: string,
  view: string,
  seq: number,
): Placement | null {
  const index = list.findIndex((clip) => clip.id === id);
  if (index < 0) return null;
  return {
    view,
    seq,
    index,
    after: index > 0 ? list[index - 1]!.id : null,
    before: index + 1 < list.length ? list[index + 1]!.id : null,
  };
}

/**
 * `list` with `restored` put back where each was removed from — or `null`, meaning "refetch",
 * when any of them has no placement under the current `view`.
 *
 * Restored newest-removal first (see `Placement.seq`), so two clips deleted next to each other
 * and restored together find each other as anchors. A clip already in the list is not added
 * twice.
 */
export function reinsert(
  list: readonly Clip[],
  restored: readonly Clip[],
  placements: ReadonlyMap<string, Placement>,
  view: string,
): Clip[] | null {
  const out = list.filter((clip) => !restored.some((r) => r.id === clip.id));
  const items: { clip: Clip; at: Placement }[] = [];
  for (const clip of restored) {
    const at = placements.get(clip.id);
    if (at === undefined || at.view !== view) return null;
    items.push({ clip, at });
  }
  items.sort((a, b) => b.at.seq - a.at.seq);

  for (const { clip, at } of items) {
    const above = at.after === null ? -1 : out.findIndex((c) => c.id === at.after);
    if (above >= 0) {
      out.splice(above + 1, 0, clip);
      continue;
    }
    const below = at.before === null ? -1 : out.findIndex((c) => c.id === at.before);
    if (below >= 0) {
      out.splice(below, 0, clip);
      continue;
    }
    out.splice(Math.min(at.index, out.length), 0, clip);
  }
  return out;
}
