/**
 * ⌘C on a System Settings row, and on a vault row, is the key the layout calls C (re-check #13):
 * by the character first — AZERTY's, Dvorak's — and by the position only on a layout with no
 * Latin letters, where WebKit reports the layout's own letter (Russian `с`, Greek `ψ`, Hebrew `ב`).
 */
import { describe, expect, it } from 'vitest';
import { isCopyChord } from '../VaultRow';
import { SETTINGS_PANE_CHORDS } from './paneChords';
import type { SettingsPaneRowItem } from './sections';

function key(key: string, code: string, mods: Partial<KeyboardEventInit> = { metaKey: true }): KeyboardEvent {
  return new KeyboardEvent('keydown', { key, code, ...mods });
}

const ROW: SettingsPaneRowItem = {
  type: 'settingsPane',
  id: 'syspane:com.apple.Displays-Settings.extension',
  pane: { id: 'syspane:com.apple.Displays-Settings.extension', title: 'Displays', parent: 'System Settings', tier: 0, matched: null, isPane: true, hasPages: true, copyable: true },
};

describe('⌘C, layout-safely', () => {
  it('is the key that types c, wherever the layout puts it', () => {
    expect(isCopyChord(key('c', 'KeyC'))).toBe(true); // US, AZERTY
    expect(isCopyChord(key('c', 'KeyI'))).toBe(true); // Dvorak: C sits where QWERTY's I is
    expect(isCopyChord(key('j', 'KeyC'))).toBe(false); // Dvorak's ⌘J is not copy
  });

  it('and on a layout with no Latin letters, the C position', () => {
    expect(isCopyChord(key('с', 'KeyC'))).toBe(true); // Russian
    expect(isCopyChord(key('ψ', 'KeyC'))).toBe(true); // Greek
    expect(isCopyChord(key('ב', 'KeyC'))).toBe(true); // Hebrew
    expect(isCopyChord(key('с', 'KeyS'))).toBe(false);
  });

  it('never with another modifier, and never without ⌘', () => {
    expect(isCopyChord(key('c', 'KeyC', { metaKey: true, shiftKey: true }))).toBe(false);
    expect(isCopyChord(key('c', 'KeyC', {}))).toBe(false);
  });

  it('copies a pane’s link on Russian as on US', () => {
    const copy = SETTINGS_PANE_CHORDS.find((chord) => chord.id === 'settingsPane.copyLink')!;
    for (const event of [key('c', 'KeyC'), key('с', 'KeyC')]) {
      expect(copy.matches(event, ROW, {} as never)).toBe(true);
    }
  });
});
