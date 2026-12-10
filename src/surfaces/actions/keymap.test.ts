import { describe, expect, it } from 'vitest';
import { parseAccelerator, type KeyEventLike } from '../clipboard/accelerator';
import { actionChords, intentFor } from './keymap';
import { ACTION_SETTINGS, defaultActionSettings } from './settings';

/** A keystroke, with no modifiers unless asked for. */
function key(code: string, mods: Partial<Omit<KeyEventLike, 'code'>> = {}): KeyEventLike {
  return {
    code,
    metaKey: mods.metaKey ?? false,
    ctrlKey: mods.ctrlKey ?? false,
    altKey: mods.altKey ?? false,
    shiftKey: mods.shiftKey ?? false,
  };
}

/**
 * Which modifier `CmdOrCtrl` resolved to *here*.
 *
 * The shipped defaults are written `CmdOrCtrl+…` so one accelerator string can
 * drive both a Tauri global shortcut and this in-panel matcher.
 * `parseAccelerator` resolves it from `navigator`, and jsdom reports neither a
 * platform nor a Mac-shaped user agent — so under vitest it resolves to Control
 * while on the desktop it resolves to Command. Asking the parser which one it
 * picked keeps these assertions about *the binding* rather than about the test
 * environment, and they stay true on both.
 */
const PRIMARY: 'metaKey' | 'ctrlKey' = parseAccelerator('CmdOrCtrl+A')?.meta ? 'metaKey' : 'ctrlKey';

/** `⌘`/`⌃`, plus any extra modifiers. */
function primary(mods: Partial<Omit<KeyEventLike, 'code'>> = {}): Partial<Omit<KeyEventLike, 'code'>> {
  return { ...mods, [PRIMARY]: true };
}

const chords = actionChords(defaultActionSettings());

describe('← goes back', () => {
  // Reported by a user: "if you press the left [arrow] at that point, it does not
  // return to the clipboard, it should go back, as per the esc key's action".
  it('leaves the panel when the filter is empty', () => {
    expect(intentFor(key('ArrowLeft'), chords, true)).toBe('back');
  });

  // The reason `←` is conditional rather than simply bound. The search field
  // never loses focus, so an unconditional binding takes caret-left away from the
  // panel's own filter: type a typo, reach for ← to fix it, and the panel closes.
  it('moves the caret instead once anything is typed', () => {
    expect(intentFor(key('ArrowLeft'), chords, false)).toBeNull();
  });

  // ⌥← / ⌘← / ⇧← are word-, line- and selection-wise motions. §15.3 exists
  // because Maccy could not offer them at all, so this panel must not take them
  // back — not even in the state where plain ← is claimed.
  it('never claims a modified ←', () => {
    for (const mods of [{ altKey: true }, { shiftKey: true }, primary()]) {
      expect(intentFor(key('ArrowLeft', mods), chords, true)).toBeNull();
    }
  });

  // `back` is deliberately not `escape`. Escape is layered and clears an armed
  // stack first; "go back" must not discard marks, so the panel routes them to
  // different handlers and this asserts they stay distinct intents.
  it('is a different intent from Escape', () => {
    expect(intentFor(key('Escape'), chords, true)).toBe('escape');
    expect(intentFor(key('ArrowLeft'), chords, true)).not.toBe('escape');
  });
});

describe('the shipped bindings', () => {
  it('marks on ⇥', () => {
    expect(intentFor(key('Tab'), chords)).toBe('mark');
  });

  it('pastes the next stack item on ⌘⇧V', () => {
    expect(intentFor(key('KeyV', primary({ shiftKey: true })), chords)).toBe('drainNext');
  });

  it('joins on ⌥⌘V', () => {
    expect(intentFor(key('KeyV', primary({ altKey: true })), chords)).toBe('join');
  });

  it('does NOT claim ⌘V', () => {
    // The load-bearing assertion of the whole feature (spec §9). Intercepting the
    // system paste key app-wide is invasive and fails in ways users blame on the
    // OS — one extra modifier buys never being the reason someone's ⌘V feels
    // broken. If this test ever fails, read §9 before changing it.
    expect(intentFor(key('KeyV', primary()), chords)).toBeNull();
  });

  it('does not claim a plain V, so typing "v" still reaches the search field', () => {
    expect(intentFor(key('KeyV'), chords)).toBeNull();
  });

  it('closes on the chord that opened it', () => {
    expect(intentFor(key('KeyK', primary()), chords)).toBe('toggle');
  });

  it('closes on Escape, modifiers or not', () => {
    // A panel that refuses to close because a modifier was held is what users
    // describe as "stuck".
    expect(intentFor(key('Escape'), chords)).toBe('escape');
    expect(intentFor(key('Escape', { shiftKey: true }), chords)).toBe('escape');
  });
});

describe('what the keymap deliberately lets through', () => {
  it('claims neither the arrows nor ↵', () => {
    // They belong to the `List` primitive, which already listens on the document
    // and clamps the selection. Handling them here too would run every action
    // twice.
    expect(intentFor(key('ArrowDown'), chords)).toBeNull();
    expect(intentFor(key('ArrowUp'), chords)).toBeNull();
    expect(intentFor(key('Enter'), chords)).toBeNull();
  });

  it('claims none of the text-editing chords', () => {
    // ⌘A, ⌥←/→ and ⌘←/→ work in the search field precisely because nothing
    // intercepts them — six of Maccy's `wontfix` issues, free (§15.3).
    expect(intentFor(key('KeyA', primary()), chords)).toBeNull();
    expect(intentFor(key('ArrowLeft', { altKey: true }), chords)).toBeNull();
    expect(intentFor(key('ArrowRight', primary()), chords)).toBeNull();
    expect(intentFor(key('Backspace'), chords)).toBeNull();
  });

  it('requires an exact modifier match', () => {
    // ⇧⇥ is "focus previous" in every app on the machine; it must not mark.
    expect(intentFor(key('Tab', { shiftKey: true }), chords)).toBeNull();
    // Every modifier at once matches no binding on either platform.
    expect(
      intentFor(key('KeyV', { metaKey: true, ctrlKey: true, altKey: true, shiftKey: true }), chords),
    ).toBeNull();
  });
});

describe('rebinding', () => {
  it('follows the settings rather than a constant', () => {
    // AGENTS.md rule 7: a preference is a schema entry, never a hardcoded keymap.
    const rebound = actionChords({
      ...defaultActionSettings(),
      [ACTION_SETTINGS.mark]: 'Alt+M',
    });
    expect(intentFor(key('KeyM', { altKey: true }), rebound)).toBe('mark');
    expect(intentFor(key('Tab'), rebound)).toBeNull();
  });

  it('disables a binding that is empty or unparseable instead of matching everything', () => {
    const broken = actionChords({
      ...defaultActionSettings(),
      [ACTION_SETTINGS.mark]: '',
      [ACTION_SETTINGS.join]: 'Alt+Cmd+NotAKey',
    });
    expect(intentFor(key('Tab'), broken)).toBeNull();
    expect(intentFor(key('KeyV', { metaKey: true, altKey: true }), broken)).toBeNull();
    // And the bindings that did parse are untouched.
    expect(intentFor(key('KeyV', primary({ shiftKey: true })), broken)).toBe('drainNext');
  });

  it('lets a configured chord win over a key it would otherwise let through', () => {
    // The order of the checks in `intentFor` is load-bearing: a user is free to
    // bind a stack key *to* Escape, and the binding has to win.
    const rebound = actionChords({ ...defaultActionSettings(), [ACTION_SETTINGS.mark]: 'Escape' });
    expect(intentFor(key('Escape'), rebound)).toBe('mark');
  });
});
