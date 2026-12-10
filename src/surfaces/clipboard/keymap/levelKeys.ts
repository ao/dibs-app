/**
 * The keys every row of a level shares — inside an open board, and under `;` — for the hooks that
 * answer them (`useBoards.onKeyDown` and `onFieldKeyDown`, `useSnippets.onKeyDown`) and for the
 * Help sheet, which lists them from these very matchers, as `everyRow.ts` does for All's keys.
 *
 * Before this, the sheet named none of them (final hunt 040 #14): a board's ⌘↑ ⎋ ← ⌫ (back to the
 * boards), ⌘⇧[ ⌘⇧] (the board before or after), and `;`'s ⇥ were keys that worked and that nothing
 * on screen said.
 */

const plain = (event: KeyboardEvent) => !event.metaKey && !event.altKey && !event.ctrlKey && !event.shiftKey;

/** ⌘↑ inside a board: back to the boards. */
export function isBoardUpChord(event: KeyboardEvent): boolean {
  return event.key === 'ArrowUp' && event.metaKey && !event.altKey && !event.shiftKey && !event.ctrlKey;
}

/** ⎋ or ← inside a board, with nothing typed: back to the boards (the caret's otherwise). */
export function isBoardUpFromEmptyField(event: KeyboardEvent, fieldEmpty: boolean): boolean {
  return fieldEmpty && plain(event) && (event.key === 'Escape' || event.key === 'ArrowLeft');
}

/** ⌫ in a board's empty field: back to the boards, before the chip goes (`onFieldKeyDown`). */
export function isBoardBackspaceUp(event: Pick<KeyboardEvent, 'key' | 'metaKey' | 'altKey' | 'ctrlKey' | 'shiftKey'>, fieldEmpty: boolean): boolean {
  return fieldEmpty && event.key === 'Backspace' && !event.metaKey && !event.altKey && !event.ctrlKey && !event.shiftKey;
}

/** ⌘⇧[ or ⌘⇧] inside a board: the board before (-1) or after (1). By position, as every bracket chord is. */
export function boardStep(event: KeyboardEvent): -1 | 1 | null {
  if (!event.metaKey || !event.shiftKey || event.altKey || event.ctrlKey) return null;
  if (event.code === 'BracketLeft') return -1;
  if (event.code === 'BracketRight') return 1;
  return null;
}

/** ⇥ on a snippet under `;`: its name, and a space for the text. */
export function isCompleteNameKey(event: KeyboardEvent): boolean {
  return event.key === 'Tab' && plain(event);
}

/** One key, as the Help sheet prints it, and the matcher behind it. */
export interface LevelKey {
  readonly id: string;
  readonly keys: string;
  readonly label: string;
  /** The line it is printed on. */
  readonly level: 'board' | 'snippets';
  /** Whether this keystroke is the key, with the field empty or not — the hook's own test. */
  readonly matches: (event: KeyboardEvent, fieldEmpty: boolean) => boolean;
}

export const LEVEL_KEYS: readonly LevelKey[] = [
  { id: 'board.up', keys: '⌘↑', label: 'back to the boards', level: 'board', matches: (event) => isBoardUpChord(event) },
  {
    id: 'board.upEmpty',
    keys: '⎋ ← ⌫',
    label: 'back too, with nothing typed',
    level: 'board',
    matches: (event, fieldEmpty) => isBoardUpFromEmptyField(event, fieldEmpty) || isBoardBackspaceUp(event, fieldEmpty),
  },
  { id: 'board.step', keys: '⌘⇧[ ⌘⇧]', label: 'the board before or after', level: 'board', matches: (event) => boardStep(event) !== null },
  { id: 'snippet.complete', keys: '⇥', label: 'complete the name, keeping what is typed after it', level: 'snippets', matches: (event) => isCompleteNameKey(event) },
];
