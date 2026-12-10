/**
 * ⌥⌘S as each keyboard types it (the re-check of st040 #20, bug class 4): by the letter, read back
 * from what ⌥ composed where that can be told, and by the S key's position only where it cannot.
 */
import { describe, expect, it } from 'vitest';
import { isMakeStickyChord } from './stickyChord';

const press = (key: string, code: string, extra: Partial<Record<'shiftKey' | 'ctrlKey', boolean>> = {}) => ({
  key,
  code,
  metaKey: true,
  altKey: true,
  ctrlKey: false,
  shiftKey: false,
  ...extra,
});

describe('⌥⌘S', () => {
  it('is the key that types S on US, Dvorak and other layouts whose ⌥ follows the letters', () => {
    expect(isMakeStickyChord(press('ß', 'KeyS'))).toBe(true);
    // Dvorak: its S is where US has the semicolon; ⌥ there still composes ß.
    expect(isMakeStickyChord(press('ß', 'Semicolon'))).toBe(true);
    // And Dvorak's key in US S's place types O: ⌥ composes ø, which is not a sticky.
    expect(isMakeStickyChord(press('ø', 'KeyS'))).toBe(false);
    expect(isMakeStickyChord(press('s', 'KeyS'))).toBe(true);
  });

  it('falls back to the S key’s position only where the character tells nothing', () => {
    // A layout without Latin letters, and an ⌥ layer that composes something else.
    expect(isMakeStickyChord(press('ы', 'KeyS'))).toBe(true);
    expect(isMakeStickyChord(press('Ò', 'KeyS'))).toBe(true);
    expect(isMakeStickyChord(press('ы', 'KeyD'))).toBe(false);
    // A plain letter that is not S is not S, wherever it is.
    expect(isMakeStickyChord(press('o', 'KeyS'))).toBe(false);
  });

  it('wants ⌥ and ⌘ and nothing else', () => {
    expect(isMakeStickyChord(press('ß', 'KeyS', { shiftKey: true }))).toBe(false);
    expect(isMakeStickyChord(press('ß', 'KeyS', { ctrlKey: true }))).toBe(false);
    expect(isMakeStickyChord({ key: 's', code: 'KeyS', metaKey: true, altKey: false, ctrlKey: false, shiftKey: false })).toBe(false);
  });
});
