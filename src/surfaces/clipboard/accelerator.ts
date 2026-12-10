/**
 * Accelerator strings → keyboard matching.
 *
 * The pin / delete / preview chords are *settings*, not constants:
 * `hotkey.pin`, `hotkey.delete` and `hotkey.togglePreview` already exist in
 * `src-tauri/src/settings/schema.rs` with the user's real Maccy bindings
 * (`Alt+P`, `Alt+Backspace`, `Ctrl+Space`). This module is what lets the panel
 * honour them instead of hardcoding a keymap — which is the parity matrix's
 * "configurable modifiers (delete/pin/open/preview)" row, and the reason
 * rebinding one costs nothing here.
 *
 * The syntax is Tauri's / Electron's, so the same string can drive
 * `GlobalShortcut` registration and this in-panel matcher.
 *
 * ## Why `event.code` and not `event.key`
 *
 * On macOS, ⌥P does not produce `key === 'p'` — it produces `'π'`, because
 * Option is a dead-key modifier that composes. Matching on `key` would make
 * every ⌥ binding in the parity matrix (pin, delete, and the ⌥<alias> pin
 * jumps) silently fail on the one platform we ship. `code` is the physical
 * key and is unaffected.
 */

export interface Chord {
  /** Physical `KeyboardEvent.code` this chord fires on. */
  readonly code: string;
  readonly meta: boolean;
  readonly ctrl: boolean;
  readonly alt: boolean;
  readonly shift: boolean;
}

/** Just the fields we match on — so tests can pass a literal. */
export interface KeyEventLike {
  readonly code: string;
  readonly metaKey: boolean;
  readonly ctrlKey: boolean;
  readonly altKey: boolean;
  readonly shiftKey: boolean;
}

/**
 * Whether a keystroke belongs to an input method rather than to this app — the
 * composition rule, and the reason ⌥ dead-key chords reach the keymaps at all.
 *
 * Its home is `src/ui/ime.ts`, because the design system's `List` needs it too and a
 * primitive must not import from a surface. Re-exported here so every surface keeps one
 * import for its keyboard rules.
 */
export { imeHoldsTheKeyboard, isImeKeystroke } from '../../ui/ime';

/**
 * Named keys the settings schema can reference. Deliberately small: it covers
 * every default in the schema plus the keys the clipboard panel binds. An
 * unknown token yields `null` rather than a chord that can never fire.
 */
const NAMED_CODES: Record<string, string> = {
  space: 'Space',
  backspace: 'Backspace',
  delete: 'Delete',
  enter: 'Enter',
  return: 'Enter',
  escape: 'Escape',
  esc: 'Escape',
  tab: 'Tab',
  up: 'ArrowUp',
  down: 'ArrowDown',
  left: 'ArrowLeft',
  right: 'ArrowRight',
  home: 'Home',
  end: 'End',
  pageup: 'PageUp',
  pagedown: 'PageDown',
  comma: 'Comma',
  period: 'Period',
  slash: 'Slash',
  // A file row's ⌘[ and ⌘] — back and forward through the folders visited (`files/fileChords.ts`).
  bracketleft: 'BracketLeft',
  bracketright: 'BracketRight',
};

/**
 * True on macOS, where `CmdOrCtrl` means Command. Read once: the panel cannot
 * migrate between platforms while it is open, and `navigator` is absent under
 * some test runners.
 */
const IS_APPLE = /mac|iphone|ipad/i.test(
  (typeof navigator !== 'undefined' && (navigator.platform || navigator.userAgent)) || '',
);

/**
 * Parse `"Alt+Backspace"` / `"CmdOrCtrl+Shift+C"` into a chord, or `null` if
 * the string names no key we can match (empty means "unbound", which the
 * schema uses for `hotkey.surface.settings`).
 */
export function parseAccelerator(accel: string): Chord | null {
  const parts = accel
    .split('+')
    .map((p) => p.trim())
    .filter((p) => p !== '');
  if (parts.length === 0) return null;

  let meta = false;
  let ctrl = false;
  let alt = false;
  let shift = false;
  let code: string | null = null;

  for (const part of parts) {
    switch (part.toLowerCase()) {
      case 'cmdorctrl':
      case 'commandorcontrol':
        if (IS_APPLE) meta = true;
        else ctrl = true;
        break;
      case 'cmd':
      case 'command':
      case 'super':
      case 'meta':
        meta = true;
        break;
      case 'ctrl':
      case 'control':
        ctrl = true;
        break;
      case 'alt':
      case 'option':
        alt = true;
        break;
      case 'shift':
        shift = true;
        break;
      default:
        // Two keys in one accelerator is a typo, not a chord.
        if (code !== null) return null;
        code = tokenToCode(part);
        if (code === null) return null;
    }
  }

  if (code === null) return null;
  return { code, meta, ctrl, alt, shift };
}

function tokenToCode(token: string): string | null {
  const lower = token.toLowerCase();
  if (/^[a-z]$/.test(lower)) return `Key${lower.toUpperCase()}`;
  if (/^[0-9]$/.test(lower)) return `Digit${lower}`;
  return NAMED_CODES[lower] ?? null;
}

/**
 * Exact modifier match. A chord bound to ⌥P must not also fire on ⇧⌥P, or the
 * panel starts doing two things at once when the user holds a stray modifier.
 */
export function matchesChord(event: KeyEventLike, chord: Chord | null): boolean {
  if (chord === null) return false;
  // Enter arrives as NumpadEnter from the numeric keypad; both mean "activate".
  const code = event.code === 'NumpadEnter' ? 'Enter' : event.code;
  return (
    code === chord.code &&
    event.metaKey === chord.meta &&
    event.ctrlKey === chord.ctrl &&
    event.altKey === chord.alt &&
    event.shiftKey === chord.shift
  );
}

/** `"Alt+P"` → `"⌥P"`, for footer hints and row badges. */
export function formatAccelerator(accel: string): string {
  const chord = parseAccelerator(accel);
  if (!chord) return '';
  return (
    (chord.ctrl ? '⌃' : '') +
    (chord.alt ? '⌥' : '') +
    (chord.shift ? '⇧' : '') +
    (chord.meta ? '⌘' : '') +
    formatCode(chord.code)
  );
}

const CODE_GLYPHS: Record<string, string> = {
  Space: 'Space',
  Backspace: '⌫',
  Delete: '⌦',
  Enter: '↵',
  Escape: '⎋',
  Tab: '⇥',
  ArrowUp: '↑',
  ArrowDown: '↓',
  ArrowLeft: '←',
  ArrowRight: '→',
  BracketLeft: '[',
  BracketRight: ']',
};

function formatCode(code: string): string {
  if (code.startsWith('Key')) return code.slice(3);
  if (code.startsWith('Digit')) return code.slice(5);
  return CODE_GLYPHS[code] ?? code;
}

/**
 * The digit 1–9 a ⌘-chord names, or `null`.
 *
 * Split out from the chord machinery because ⌘1–⌘9 is nine bindings that share
 * one behaviour, and because it has to be suppressible wholesale:
 * `behavior.numericShortcutsEnabled` exists specifically because these chords
 * collide with the frontmost app's own (Maccy #1392).
 */
export function numericShortcutIndex(event: KeyEventLike): number | null {
  if (!event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return null;
  const m = /^Digit([1-9])$/.exec(event.code);
  return m ? Number(m[1]) - 1 : null;
}

/**
 * The letter of an ⌥<letter> pin alias (`Clip.pinAlias`), or `null`.
 *
 * Returned lowercase to match how aliases are stored.
 */
export function pinAliasLetter(event: KeyEventLike): string | null {
  if (!event.altKey || event.metaKey || event.ctrlKey || event.shiftKey) return null;
  const m = /^Key([A-Z])$/.exec(event.code);
  return m ? m[1]!.toLowerCase() : null;
}
