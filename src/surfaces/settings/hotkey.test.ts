import { describe, expect, it } from 'vitest';
import {
  acceleratorFor,
  captureChord,
  formatAccelerator,
  parseAccelerator,
  sameChord,
  type KeyEventLike,
} from './hotkey';

function press(code: string, mods: Partial<Omit<KeyEventLike, 'code'>> = {}): KeyEventLike {
  return {
    code,
    metaKey: false,
    ctrlKey: false,
    altKey: false,
    shiftKey: false,
    ...mods,
  };
}

describe('formatAccelerator', () => {
  it('shows the schema defaults the way macOS prints them', () => {
    // Glyphs, never `CmdOrCtrl+Shift+C` — and in Apple's canonical modifier
    // order, ⌃⌥⇧⌘, which is why this reads ⇧⌘C and not ⌘⇧C. Same order as
    // `src/surfaces/clipboard/accelerator.ts`, so one binding cannot render two
    // different ways in two surfaces.
    expect(formatAccelerator('CmdOrCtrl+Shift+C')).toBe('⇧⌘C');
    expect(formatAccelerator('Alt+Space')).toBe('⌥Space');
    expect(formatAccelerator('Alt+Backspace')).toBe('⌥⌫');
    expect(formatAccelerator('Ctrl+Space')).toBe('⌃Space');
    expect(formatAccelerator('Alt+P')).toBe('⌥P');
  });

  it('renders modifiers in the macOS order, not the string order', () => {
    expect(formatAccelerator('Shift+Alt+Ctrl+CmdOrCtrl+K')).toBe('⌃⌥⇧⌘K');
  });

  it('treats an empty accelerator as unbound rather than as a broken chord', () => {
    expect(formatAccelerator('')).toBe('');
    expect(parseAccelerator('')).toBeNull();
  });

  it('refuses an accelerator naming two keys', () => {
    expect(parseAccelerator('CmdOrCtrl+C+V')).toBeNull();
  });
});

describe('captureChord', () => {
  it('keeps recording while only modifiers are held, showing what is down', () => {
    expect(captureChord(press('MetaLeft', { metaKey: true }))).toEqual({
      status: 'pending',
      preview: '⌘',
    });
    expect(captureChord(press('ShiftLeft', { metaKey: true, shiftKey: true }))).toEqual({
      status: 'pending',
      preview: '⇧⌘',
    });
  });

  it('captures a chord as an accelerator the Rust side can register', () => {
    expect(captureChord(press('KeyC', { metaKey: true, shiftKey: true }))).toEqual({
      status: 'captured',
      accelerator: 'CmdOrCtrl+Shift+C',
    });
    expect(captureChord(press('Space', { altKey: true }))).toEqual({
      status: 'captured',
      accelerator: 'Alt+Space',
    });
  });

  it('round-trips the shipped defaults, so recording ⌘⇧C rewrites the same string', () => {
    for (const accel of ['CmdOrCtrl+Shift+C', 'Alt+Space', 'Alt+P', 'Alt+Backspace', 'Ctrl+Space']) {
      const chord = parseAccelerator(accel);
      expect(chord).not.toBeNull();
      expect(acceleratorFor(chord!)).toBe(accel);
    }
  });

  it('reads the physical key, so ⌥P is not recorded as ⌥π', () => {
    // macOS composes Option+P into 'π'; `code` is unaffected, which is the whole
    // reason this module never looks at `key`.
    expect(captureChord(press('KeyP', { altKey: true }))).toEqual({
      status: 'captured',
      accelerator: 'Alt+P',
    });
  });

  it('cancels on a bare Escape and clears on a bare ⌫', () => {
    expect(captureChord(press('Escape'))).toEqual({ status: 'cancelled' });
    expect(captureChord(press('Backspace'))).toEqual({ status: 'cleared' });
    expect(captureChord(press('Delete'))).toEqual({ status: 'cleared' });
    // With a modifier, ⌫ is a binding — `hotkey.delete` ships as ⌥⌫.
    expect(captureChord(press('Backspace', { altKey: true }))).toEqual({
      status: 'captured',
      accelerator: 'Alt+Backspace',
    });
  });

  it('rejects a modifierless chord, which would fire while you type elsewhere', () => {
    const result = captureChord(press('KeyC'));
    expect(result.status).toBe('rejected');
    expect(result.status === 'rejected' && result.message).toMatch(/modifier/i);
  });

  it('allows a bare function key', () => {
    expect(captureChord(press('F5'))).toEqual({ status: 'captured', accelerator: 'F5' });
  });

  it('rejects a key no accelerator can name', () => {
    const result = captureChord(press('IntlBackslash', { metaKey: true }));
    expect(result.status).toBe('rejected');
  });
});

describe('sameChord', () => {
  it('compares chords, not strings, so an alias still collides', () => {
    expect(sameChord('Cmd+Shift+C', 'CmdOrCtrl+Shift+C')).toBe(true);
    expect(sameChord('CmdOrCtrl+Shift+C', 'CmdOrCtrl+C')).toBe(false);
  });

  it('never reports two unbound settings as conflicting', () => {
    expect(sameChord('', '')).toBe(false);
  });
});
