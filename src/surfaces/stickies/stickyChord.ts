/**
 * ⌥⌘S — make the note a sticky. On a note row in All and in Notes, and in the note editor.
 *
 * Free in every keymap it is read in, checked against each: ⌘⇧S is *summarise* on every row
 * (`aiVerbs.ts`) and differs by ⇧; ⌥S alone is `hotkey.secret`'s default, and differs by ⌘;
 * ⌥⌘V is the stack's join (`actions/settings.ts`). The editor's own chords are ⌘ and ⌘⇧ with no
 * ⌥ (`NoteEditor.tsx`'s table). ⌥ with ⌘ does not compose a dead key, so none can eat it (AGENTS.md
 * §2).
 *
 * **Matched as this keyboard types it** (bug class 4; the re-check of st040 #20), the rule
 * `isUndoChord` and ff2-ipc's chords follow, with what ⌥ adds: ⌥ composes the character, so the
 * key's own letter is read back from what it composed where that can be told — `s` itself, or `ß`,
 * which is ⌥S on the US layout and every layout whose ⌥ follows the letters (Dvorak, Colemak,
 * British); a character that is ⌥ of another letter there (`ø` is Dvorak's S position, ⌥O) is not
 * ⌥⌘S. Only where the character tells nothing — a layout whose ⌥ composes differently, or one with
 * no Latin letters — is the key's position the S key's.
 *
 * **Not ⇧⌘Y**, Apple's own "Make New Sticky Note": that is a system Service, and inside Dibs it
 * would reach Apple's Stickies app rather than this.
 */
import { formatAccelerator, type KeyEventLike } from '../clipboard/accelerator';

export const MAKE_STICKY_ACCELERATOR = 'Alt+Cmd+S';

/** `⌥⌘S`, as the Help sheet and the editor's button print it. */
export const MAKE_STICKY_KEYS = formatAccelerator(MAKE_STICKY_ACCELERATOR);

/**
 * What ⌥ composes from each letter on the US layout — and on every layout whose ⌥ follows the
 * letters it types. The dead keys (⌥E, ⌥I, ⌥N, ⌥U, ⌥`) compose nothing with ⌘ held, and are left out.
 */
const OPTION_LETTERS: Readonly<Record<string, string>> = {
  'å': 'a', '∫': 'b', 'ç': 'c', '∂': 'd', 'ƒ': 'f', '©': 'g', '˙': 'h', '∆': 'j', '˚': 'k', '¬': 'l',
  'µ': 'm', 'ø': 'o', 'π': 'p', 'œ': 'q', '®': 'r', 'ß': 's', '†': 't', '√': 'v', '∑': 'w', '≈': 'x',
  '¥': 'y', 'Ω': 'z',
};

export function isMakeStickyChord(event: KeyEventLike & { readonly key?: string }): boolean {
  if (!event.metaKey || !event.altKey || event.ctrlKey || event.shiftKey) return false;
  const key = event.key ?? '';
  if (key.toLowerCase() === 's') return true;
  const letter = OPTION_LETTERS[key];
  if (letter !== undefined) return letter === 's';
  // The character tells nothing of the key's letter (an ⌥ layer of another kind, or no Latin
  // letters at all): the S key's position, as every ⌥ chord of the panel is read.
  if (/^[a-z]$/iu.test(key)) return false;
  return event.code === 'KeyS';
}
