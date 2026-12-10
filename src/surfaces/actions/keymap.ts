/**
 * Keystroke → intent, for the ⌘K panel and the stack bindings.
 *
 * ## Why this is a module and not a `switch` inside the component
 *
 * Every rule here is a claim about a keyboard, and a keyboard is the one part of
 * this product that cannot be verified by looking at a screenshot. As a pure
 * function it is a table of assertions instead.
 *
 * ## What this file does *not* own
 *
 * `↑`, `↓` and `↵` come from the `List` primitive in `src/ui`, which already
 * listens on the document and clamps the selection. Handling them here too would
 * run every action twice. This module covers only the chords `List` knows
 * nothing about.
 *
 * ## Why `event.code`
 *
 * On macOS `⌥`-chords compose: `⌥V` produces `key === '√'`, not `'v'`. Matching
 * on `key` would make `⌥⌘V` — the join binding — silently fail on the only
 * platform Dibs ships. `code` is the physical key. This is the same reasoning,
 * and the same `matchesChord`, that the clipboard panel uses; it is imported
 * rather than reimplemented so a rebind behaves identically in both panels.
 */
import { parseAccelerator, matchesChord, type Chord, type KeyEventLike } from '../clipboard/accelerator';
import { ACTION_SETTINGS, stringSetting } from './settings';

export type ActionIntent =
  /** The chord that opened the panel, pressed again. */
  | 'toggle'
  /** Esc. Layered by the caller: clear the stack if there is one, else close. */
  | 'escape'
  /** `⇥` — mark or unmark the selected clip. */
  | 'mark'
  /** `⌥⌘V` — join the stack with the separator and paste the result. */
  | 'join'
  /** `⌘⇧V` — paste the next item in the stack. */
  | 'drainNext'
  /**
   * `←` — leave the panel and go back to whatever opened it.
   *
   * The return half of `→`'s verb-object gesture: `→` picks a verb for the
   * selected clip, `←` gives up on picking one. Distinct from `escape` on
   * purpose — `escape` is *layered* and clears an armed stack before it closes
   * anything, whereas nothing about "go back" implies "discard my marks".
   */
  | 'back';

/** The four configurable chords, parsed once per settings change. */
export interface ActionChords {
  readonly toggle: Chord | null;
  readonly mark: Chord | null;
  readonly join: Chord | null;
  readonly drainNext: Chord | null;
}

/**
 * Parse the chords out of a settings map.
 *
 * A key that fails to parse yields `null`, which `matchesChord` treats as "never
 * fires" — an unbound or mistyped accelerator disables its binding instead of
 * matching everything.
 */
export function actionChords(raw: Readonly<Record<string, unknown>>): ActionChords {
  return {
    toggle: parseAccelerator(stringSetting(raw, ACTION_SETTINGS.toggle)),
    mark: parseAccelerator(stringSetting(raw, ACTION_SETTINGS.mark)),
    join: parseAccelerator(stringSetting(raw, ACTION_SETTINGS.join)),
    drainNext: parseAccelerator(stringSetting(raw, ACTION_SETTINGS.pasteNext)),
  };
}

/**
 * The intent a keystroke expresses, or `null` to let it through.
 *
 * Returning `null` is the important half: everything this function does not
 * claim reaches the search field, which is why `⌘A`, `⌥←/→` and ordinary typing
 * work in a panel whose input never loses focus.
 */
export function intentFor(
  event: KeyEventLike,
  chords: ActionChords,
  /**
   * Whether the panel's filter is empty, which is what decides `←`.
   *
   * Passed in rather than read from the DOM because this function is pure and
   * its tests depend on that — and because the panel already holds the filter as
   * state, so the DOM would be a second source of truth for it.
   */
  filterIsEmpty = false,
): ActionIntent | null {
  // Configured chords are tested before the named keys, because a user is free
  // to bind one of them *to* a named key and the binding has to win.
  if (matchesChord(event, chords.drainNext)) return 'drainNext';
  if (matchesChord(event, chords.join)) return 'join';
  if (matchesChord(event, chords.mark)) return 'mark';
  if (matchesChord(event, chords.toggle)) return 'toggle';

  // Escape with any modifier still means Escape: nobody presses ⇧⎋ on purpose,
  // and a panel that refuses to close because a modifier was held is the kind of
  // thing users describe as "stuck".
  if (event.code === 'Escape') return 'escape';

  // `←` goes back, but only when there is no text to move a caret through.
  //
  // The search field never loses focus, so claiming `←` unconditionally would
  // take caret-left away from the panel's own filter: type `jsonn`, reach for ←
  // to fix it, and the panel closes instead. A panel that cannot edit its own
  // filter is a worse bug than one where `←` sometimes does not go back.
  //
  // Empty filter is exactly the state where there is no caret to move, which is
  // also when a user pressing `←` can only mean "back". Modified `←` (⌥←, ⌘←,
  // ⇧←) is never claimed: those are word-, line- and selection-wise motions, and
  // §15.3 exists because Maccy could not offer them at all.
  if (
    event.code === 'ArrowLeft' &&
    !event.metaKey &&
    !event.altKey &&
    !event.ctrlKey &&
    !event.shiftKey &&
    filterIsEmpty
  ) {
    return 'back';
  }

  return null;
}
