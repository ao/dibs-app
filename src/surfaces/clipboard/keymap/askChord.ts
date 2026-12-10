/**
 * ⌘↵ — ask the field's question, from any row (`useFieldAsk`, `ClipboardSurface`'s mixed keymap).
 *
 * Its own module, so Settings can refuse a hotkey recorded onto it with the matcher the panel uses
 * (`fixedChords.ts`) without importing the field's whole Ask machinery.
 */

/** Just the fields it reads, so a recorded keystroke can be asked as well as a live one. */
export type AskChordKey = Pick<KeyboardEvent, 'key' | 'code' | 'metaKey' | 'shiftKey' | 'altKey' | 'ctrlKey'>;

/** ⌘↵, exactly: ⇧⌘↵ is paste-plain in Clips, and ⌥⌘↵ / ⌃⌘↵ are not ours. */
export function isAskChord(event: AskChordKey): boolean {
  return (
    (event.key === 'Enter' || event.code === 'NumpadEnter') &&
    event.metaKey &&
    !event.shiftKey &&
    !event.altKey &&
    !event.ctrlKey
  );
}
