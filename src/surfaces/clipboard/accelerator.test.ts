import { describe, expect, it } from 'vitest';
import {
  formatAccelerator,
  imeHoldsTheKeyboard,
  isImeKeystroke,
  matchesChord,
  numericShortcutIndex,
  parseAccelerator,
  pinAliasLetter,
  type KeyEventLike,
} from './accelerator';

function key(code: string, mods: Partial<Omit<KeyEventLike, 'code'>> = {}): KeyEventLike {
  return {
    code,
    metaKey: mods.metaKey ?? false,
    ctrlKey: mods.ctrlKey ?? false,
    altKey: mods.altKey ?? false,
    shiftKey: mods.shiftKey ?? false,
  };
}

describe('parseAccelerator', () => {
  // These three strings are the shipped defaults in settings/schema.rs.
  it('parses the shipped clipboard bindings', () => {
    expect(parseAccelerator('Alt+P')).toEqual({
      code: 'KeyP',
      meta: false,
      ctrl: false,
      alt: true,
      shift: false,
    });
    expect(parseAccelerator('Alt+Backspace')?.code).toBe('Backspace');
    expect(parseAccelerator('Ctrl+Space')).toEqual({
      code: 'Space',
      meta: false,
      ctrl: true,
      alt: false,
      shift: false,
    });
  });

  it('accepts Option and Command as aliases', () => {
    expect(parseAccelerator('Option+Shift+K')).toEqual(parseAccelerator('Alt+Shift+K'));
    expect(parseAccelerator('Command+K')).toEqual(parseAccelerator('Cmd+K'));
  });

  it('parses digits and named keys', () => {
    expect(parseAccelerator('Cmd+1')?.code).toBe('Digit1');
    expect(parseAccelerator('Shift+Enter')?.code).toBe('Enter');
  });

  // An unbound hotkey is a real state in the schema (hotkey.surface.settings
  // ships as ""), and it must never produce a chord that fires on something.
  it('returns null for unbound, unknown or malformed accelerators', () => {
    expect(parseAccelerator('')).toBeNull();
    expect(parseAccelerator('Alt+')).toBeNull();
    expect(parseAccelerator('Alt+Nonsense')).toBeNull();
    expect(parseAccelerator('A+B')).toBeNull();
  });
});

describe('matchesChord', () => {
  const pin = parseAccelerator('Alt+P');

  it('fires on the exact chord', () => {
    expect(matchesChord(key('KeyP', { altKey: true }), pin)).toBe(true);
  });

  // On macOS ⌥P yields key === 'π'; matching on `code` is what makes every
  // Option binding in the parity matrix work at all.
  it('is unaffected by the character Option composes', () => {
    expect(matchesChord({ ...key('KeyP', { altKey: true }) }, pin)).toBe(true);
  });

  it('does not fire on a superset of modifiers', () => {
    expect(matchesChord(key('KeyP', { altKey: true, shiftKey: true }), pin)).toBe(false);
    expect(matchesChord(key('KeyP', { altKey: true, metaKey: true }), pin)).toBe(false);
  });

  it('does not fire without the modifier', () => {
    expect(matchesChord(key('KeyP'), pin)).toBe(false);
  });

  it('never fires for an unbound chord', () => {
    expect(matchesChord(key('KeyP', { altKey: true }), null)).toBe(false);
  });

  it('treats the numeric keypad Enter as Enter', () => {
    expect(matchesChord(key('NumpadEnter'), parseAccelerator('Enter'))).toBe(true);
  });
});

describe('numericShortcutIndex', () => {
  it('maps ⌘1–⌘9 to zero-based indices', () => {
    expect(numericShortcutIndex(key('Digit1', { metaKey: true }))).toBe(0);
    expect(numericShortcutIndex(key('Digit9', { metaKey: true }))).toBe(8);
  });

  it('ignores ⌘0', () => {
    expect(numericShortcutIndex(key('Digit0', { metaKey: true }))).toBeNull();
  });

  it('ignores a bare digit and any extra modifier', () => {
    expect(numericShortcutIndex(key('Digit1'))).toBeNull();
    expect(numericShortcutIndex(key('Digit1', { metaKey: true, shiftKey: true }))).toBeNull();
    expect(numericShortcutIndex(key('Digit1', { metaKey: true, altKey: true }))).toBeNull();
  });
});

describe('pinAliasLetter', () => {
  it('reads the letter from an ⌥<letter> chord', () => {
    expect(pinAliasLetter(key('KeyB', { altKey: true }))).toBe('b');
  });

  it('ignores anything with another modifier, or no Option', () => {
    expect(pinAliasLetter(key('KeyB'))).toBeNull();
    expect(pinAliasLetter(key('KeyB', { altKey: true, metaKey: true }))).toBeNull();
    expect(pinAliasLetter(key('Digit1', { altKey: true }))).toBeNull();
  });
});

describe('formatAccelerator', () => {
  it('renders macOS glyphs in the conventional order', () => {
    expect(formatAccelerator('Alt+P')).toBe('⌥P');
    expect(formatAccelerator('Ctrl+Space')).toBe('⌃Space');
    expect(formatAccelerator('Alt+Backspace')).toBe('⌥⌫');
    expect(formatAccelerator('Ctrl+Alt+Shift+Cmd+K')).toBe('⌃⌥⇧⌘K');
  });

  it('renders an unbound accelerator as nothing', () => {
    expect(formatAccelerator('')).toBe('');
  });
});

/**
 * The two signals themselves, whatever modifiers are held — for the one keymap that must never
 * act mid-composition even on a ⌘ chord: ⌘Z in the panel (`undoDelete.isUndoChord`), which
 * would put a deleted batch back while the candidate window is open. `isImeKeystroke` cedes
 * nothing with ⌘ held, on purpose, so ⌘Z cannot ask it; it asks this, and the signals keep one
 * home (`src/ui/ime.ts`) rather than a second copy of `229` beside the undo.
 */
describe('imeHoldsTheKeyboard', () => {
  const event = (over: { isComposing?: boolean; keyCode?: number }) => ({
    isComposing: false,
    keyCode: 90,
    ...over,
  });

  it('is true while a composition is open, and for a key the input method took', () => {
    expect(imeHoldsTheKeyboard(event({ isComposing: true }))).toBe(true);
    expect(imeHoldsTheKeyboard(event({ keyCode: 229 }))).toBe(true);
  });

  it('is false for a key the input method passed on', () => {
    expect(imeHoldsTheKeyboard(event({}))).toBe(false);
  });
});

/**
 * The dead-key bug, in the one place both the panel and the note editor read it
 * from.
 *
 * Reported as: "if you press the shortcut to 'name' it, then it doesn't work and
 * instead just adds '~' into the search bar." ⌥N on a US Mac layout is the tilde
 * dead key, so WebKit sets `isComposing` on the keydown — and both keymaps used to
 * begin `if (event.isComposing) return`, which sent the chord to the search field
 * instead of to the rename.
 */
describe('isImeKeystroke', () => {
  /** A keydown the input method has not handled carries its own key's code — 13 for ↵. */
  const ENTER = 13;
  /** WebKit's `CompositionEventKeyCode`: the code of a keydown the input method handled. */
  const HANDLED_BY_IME = 229;
  /** K's own keyCode — what a ⌃K carries when the input method passed it on. */
  const KEY_K = 75;

  function composing(mods: Partial<Record<string, boolean | number>> = {}) {
    return {
      isComposing: true,
      keyCode: HANDLED_BY_IME,
      metaKey: false,
      ctrlKey: false,
      altKey: false,
      ...mods,
    };
  }

  it('is false for anything that is not a composition', () => {
    expect(
      isImeKeystroke({ isComposing: false, keyCode: ENTER, metaKey: false, ctrlKey: false, altKey: false }),
    ).toBe(false);
  });

  it('leaves the bare keys to the input method', () => {
    // ↑ ↓ ↵ ⎋ are how a candidate is chosen in Japanese or Chinese input, which is
    // the thing the original guard was protecting and this must not break.
    expect(isImeKeystroke(composing())).toBe(true);
    // ⇧ is not a modifier for this purpose: ⇧ plus a letter is ordinary typing.
    expect(isImeKeystroke(composing({ shiftKey: true }))).toBe(true);
  });

  it('keeps ⌥ and ⌘ chords for the app mid-composition, and a ⌃ chord the input method passed on', () => {
    // ⌥N — `hotkey.rename` as it first shipped, and the tilde dead key. This is the
    // assertion the bug was missing.
    expect(isImeKeystroke(composing({ altKey: true }))).toBe(false);
    // ⇧ does not turn a modified chord back into typing.
    expect(isImeKeystroke(composing({ altKey: true, shiftKey: true }))).toBe(false);
    expect(isImeKeystroke(composing({ metaKey: true }))).toBe(false);
    // ⌃ with a composition open, on a key the input method did not take: it arrives with
    // its own keyCode rather than 229, so it is still the user's binding.
    expect(isImeKeystroke(composing({ ctrlKey: true, keyCode: KEY_K }))).toBe(false);
  });

  /**
   * WebKit on macOS runs the input method *before* it dispatches the DOM `keydown`
   * (`EventHandler::internalKeyEvent`: *"Run input method in advance of DOM event
   * handling"*), so the ↵ that commits a composition and the ⎋ that cancels one arrive
   * after `compositionend`, when there is no composition left for `isComposing` to report.
   * The one mark WebKit leaves on them is the `keyCode`: *"if an input method handles the
   * event, its keyCode is set to 229 in keydown event"* (same function).
   *
   * Without this the ↵ a Japanese user presses to accept 日本 also pastes the selected clip
   * and hides the panel, and the ⎋ that dismisses the candidate window hides it too — in
   * every keymap that reads this function, which is all of them.
   */
  it('claims the commit key WebKit delivers after compositionend, by its keyCode alone', () => {
    expect(isImeKeystroke(composing({ isComposing: false }))).toBe(true);
    // ⇧ still does not count, for the reason above.
    expect(isImeKeystroke(composing({ isComposing: false, shiftKey: true }))).toBe(true);
  });

  it('keeps a ⌥ or ⌘ chord even when the input method handled it, because a dead key is still a binding', () => {
    // ⌥N is the tilde dead key, so WebKit hands it to the input method and stamps it 229
    // as well as setting `isComposing`. The keyCode is not a new way to lose ⌥N. ⌘ is the
    // app's command whatever the input method made of the key.
    expect(isImeKeystroke(composing({ isComposing: false, altKey: true }))).toBe(false);
    expect(isImeKeystroke(composing({ isComposing: false, metaKey: true }))).toBe(false);
  });

  it('leaves a ⌃ chord the input method handled to it, because that is how Kotoeri converts', () => {
    // Mid-composition the Japanese input method converts the text being composed between
    // its kana and roman forms with ⌃J, ⌃K, ⌃L and ⌃; — it handles the key, so WebKit
    // stamps it 229. Exempting ⌃ from that, as this rule first did alongside ⌘ and ⌥, fired
    // any bare-⌃ binding the user had made on every one of those conversions.
    expect(isImeKeystroke(composing({ ctrlKey: true }))).toBe(true);
    expect(isImeKeystroke(composing({ isComposing: false, ctrlKey: true }))).toBe(true);
    expect(isImeKeystroke(composing({ ctrlKey: true, shiftKey: true }))).toBe(true);
  });

  it('honours the next key once the composition has ended, whatever came just before it', () => {
    // The rule is "the input method handled this key", not "a composition ended a moment
    // ago". An input method that commits and passes the key on — or a ↵ pressed after a
    // candidate was clicked — reaches the page with its own keyCode, and it is the user's.
    // The `compositionend` is dispatched for real, so a "swallow the first key after it"
    // latch — the other common fix, declined in `isImeKeystroke`'s comment — fails here.
    document.body.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true, data: '日本' }));
    expect(
      isImeKeystroke({ isComposing: false, keyCode: ENTER, metaKey: false, ctrlKey: false, altKey: false }),
    ).toBe(false);
  });
});
