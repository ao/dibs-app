/**
 * Accelerator strings ⇄ what a human reads and presses.
 *
 * The schema stores hotkeys in Tauri's accelerator syntax
 * (`"CmdOrCtrl+Shift+C"`), because the same string has to drive
 * `GlobalShortcut` registration on the Rust side. Nobody should ever *see* that
 * string: the recorder displays `⌘⇧C` and writes the accelerator back.
 *
 * ## Why `event.code`
 *
 * On macOS ⌥P does not produce `key === 'p'` — Option is a dead key, so it
 * produces `'π'`. Recording from `key` would write `Alt+π`, which can never be
 * registered. `code` is the physical key and is unaffected. This matches the
 * reasoning in `src/surfaces/clipboard/accelerator.ts`, which parses these same
 * strings on the other side; the stream report asks for the shared half to move
 * into `src/ui/` (or a `src/keys/` module) rather than living twice.
 *
 * ## Platform
 *
 * v1 is macOS only, so the glyphs are the macOS ones and `CmdOrCtrl` renders as
 * ⌘. Linux is deferred (AGENTS.md); when it lands, `formatAccelerator` needs a
 * platform argument and `accelerometerFor` needs to emit `Ctrl` for ⌘.
 */

export interface Chord {
  readonly meta: boolean;
  readonly ctrl: boolean;
  readonly alt: boolean;
  readonly shift: boolean;
  /** Physical `KeyboardEvent.code`. */
  readonly code: string;
}

/** Just the fields we read, so a test can pass a literal. */
export interface KeyEventLike {
  readonly code: string;
  readonly metaKey: boolean;
  readonly ctrlKey: boolean;
  readonly altKey: boolean;
  readonly shiftKey: boolean;
}

/**
 * Accelerator token ⇄ `KeyboardEvent.code`, for every non-alphanumeric key a
 * binding may use.
 *
 * Kept in step with `NAMED_CODES` in the clipboard surface's parser: a chord
 * this recorder can write but that parser cannot match would be a binding that
 * registers globally and then does nothing inside the panel.
 */
const NAMED: readonly (readonly [token: string, code: string])[] = [
  ['Space', 'Space'],
  ['Backspace', 'Backspace'],
  ['Delete', 'Delete'],
  ['Enter', 'Enter'],
  ['Escape', 'Escape'],
  ['Tab', 'Tab'],
  ['Up', 'ArrowUp'],
  ['Down', 'ArrowDown'],
  ['Left', 'ArrowLeft'],
  ['Right', 'ArrowRight'],
  ['Home', 'Home'],
  ['End', 'End'],
  ['PageUp', 'PageUp'],
  ['PageDown', 'PageDown'],
  ['Comma', 'Comma'],
  ['Period', 'Period'],
  ['Slash', 'Slash'],
];

const TOKEN_TO_CODE = new Map(NAMED.map(([token, code]) => [token.toLowerCase(), code]));
const CODE_TO_TOKEN = new Map(NAMED.map(([token, code]) => [code, token]));

/**
 * Key glyphs. Modifiers print in Apple's canonical order — ⌃⌥⇧⌘ — so
 * `CmdOrCtrl+Shift+C` reads `⇧⌘C`, exactly as the system prints it in a menu,
 * and exactly as `src/surfaces/clipboard/accelerator.ts` prints it in the
 * panel footer.
 */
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
  Comma: ',',
  Period: '.',
  Slash: '/',
};

/** Codes that carry no key of their own. Pressing one keeps the recorder open. */
export const MODIFIER_CODES: ReadonlySet<string> = new Set([
  'MetaLeft',
  'MetaRight',
  'ShiftLeft',
  'ShiftRight',
  'AltLeft',
  'AltRight',
  'ControlLeft',
  'ControlRight',
  'CapsLock',
]);

function tokenToCode(token: string): string | null {
  const lower = token.toLowerCase();
  if (/^[a-z]$/.test(lower)) return `Key${lower.toUpperCase()}`;
  if (/^[0-9]$/.test(lower)) return `Digit${lower}`;
  if (/^f[1-9][0-9]?$/.test(lower)) return `F${lower.slice(1)}`;
  return TOKEN_TO_CODE.get(lower) ?? null;
}

function codeToToken(code: string): string | null {
  if (/^Key[A-Z]$/.test(code)) return code.slice(3);
  if (/^Digit[0-9]$/.test(code)) return code.slice(5);
  if (/^F[1-9][0-9]?$/.test(code)) return code;
  return CODE_TO_TOKEN.get(code) ?? null;
}

function codeGlyph(code: string): string {
  if (code.startsWith('Key')) return code.slice(3);
  if (code.startsWith('Digit')) return code.slice(5);
  return CODE_GLYPHS[code] ?? code;
}

/**
 * Parse an accelerator, or `null` if it names no key we can display.
 *
 * An empty string is "unbound", which the schema uses for
 * `hotkey.surface.settings`, so it also yields `null`.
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
      // v1 is macOS: `CmdOrCtrl` is Command here.
      case 'cmdorctrl':
      case 'commandorcontrol':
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
  return { meta, ctrl, alt, shift, code };
}

/** `'Alt+P'` → `'⌥P'`. `''` for unbound or unparseable. */
export function formatAccelerator(accel: string): string {
  const chord = parseAccelerator(accel);
  return chord === null ? '' : formatChord(chord);
}

export function formatChord(chord: Chord): string {
  return formatModifiers(chord) + codeGlyph(chord.code);
}

/** Just the held modifiers — the live preview while a chord is half-pressed. */
export function formatModifiers(mods: Omit<Chord, 'code'>): string {
  return (
    (mods.ctrl ? '⌃' : '') + (mods.alt ? '⌥' : '') + (mods.shift ? '⇧' : '') + (mods.meta ? '⌘' : '')
  );
}

/** Read the modifier state out of a key event. */
export function modifiersOf(event: KeyEventLike): Omit<Chord, 'code'> {
  return {
    meta: event.metaKey,
    ctrl: event.ctrlKey,
    alt: event.altKey,
    shift: event.shiftKey,
  };
}

/** `{meta, shift, code: 'KeyC'}` → `'CmdOrCtrl+Shift+C'`, or `null`. */
export function acceleratorFor(chord: Chord): string | null {
  const token = codeToToken(chord.code);
  if (token === null) return null;

  const parts: string[] = [];
  // `CmdOrCtrl` rather than `Cmd` so the string keeps the cross-platform shape
  // the schema's own defaults use, and round-trips byte-for-byte.
  if (chord.meta) parts.push('CmdOrCtrl');
  if (chord.ctrl) parts.push('Ctrl');
  if (chord.alt) parts.push('Alt');
  if (chord.shift) parts.push('Shift');
  parts.push(token);
  return parts.join('+');
}

export type CaptureResult =
  /** Only modifiers so far — keep recording and show `preview`. */
  | { readonly status: 'pending'; readonly preview: string }
  /** A complete chord. */
  | { readonly status: 'captured'; readonly accelerator: string }
  /** Stop, unbind. macOS convention: ⌫ clears a shortcut field. */
  | { readonly status: 'cleared' }
  /** The user pressed Escape with no modifiers. */
  | { readonly status: 'cancelled' }
  /** Not usable as a global shortcut; `message` says why. */
  | { readonly status: 'rejected'; readonly message: string };

/**
 * Interpret one keydown inside the recorder.
 *
 * Function keys are allowed bare; everything else needs a modifier, because a
 * bare global shortcut fires while you type in *other* applications — which is
 * exactly the collision `behavior.numericShortcutsEnabled` exists to escape
 * (Maccy #1392, spec §15.5.9).
 */
export function captureChord(event: KeyEventLike): CaptureResult {
  const mods = modifiersOf(event);
  const hasModifier = mods.meta || mods.ctrl || mods.alt || mods.shift;

  if (MODIFIER_CODES.has(event.code)) {
    return { status: 'pending', preview: formatModifiers(mods) };
  }
  if (event.code === 'Escape' && !hasModifier) {
    return { status: 'cancelled' };
  }
  if ((event.code === 'Backspace' || event.code === 'Delete') && !hasModifier) {
    return { status: 'cleared' };
  }

  const isFunctionKey = /^F[1-9][0-9]?$/.test(event.code);
  if (!hasModifier && !isFunctionKey) {
    return {
      status: 'rejected',
      message: 'Add ⌘, ⌥, ⌃ or ⇧ — a shortcut with no modifier would fire while you type.',
    };
  }

  const accelerator = acceleratorFor({ ...mods, code: event.code });
  if (accelerator === null) {
    return { status: 'rejected', message: 'That key cannot be used in a shortcut.' };
  }
  return { status: 'captured', accelerator };
}

/**
 * What a recorder asks before it saves a chord: the sentence that refuses it, or `null`.
 *
 * Given the keystroke as well as the chord it records, because a chord the panel matches by the
 * character it types (⌘., the stop key) is that chord only on the layout in use
 * (`clipboard/keymap/fixedChords.ts`).
 */
export type ChordConflict = (accelerator: string, typed?: KeyboardEvent) => string | null;

/**
 * Whether two accelerators name the same chord.
 *
 * Compared as parsed chords, not as strings, so `Cmd+Shift+C` and
 * `CmdOrCtrl+Shift+C` are recognised as the same collision.
 */
export function sameChord(a: string, b: string): boolean {
  const left = parseAccelerator(a);
  const right = parseAccelerator(b);
  if (left === null || right === null) return false;
  return (
    left.code === right.code &&
    left.meta === right.meta &&
    left.ctrl === right.ctrl &&
    left.alt === right.alt &&
    left.shift === right.shift
  );
}
