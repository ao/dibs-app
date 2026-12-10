/**
 * The chords Settings keeps the panel's hotkeys off (`fixedChords.ts`) are every one the panel
 * answers without a setting, judged as the panel judges them — and only the panel's hotkeys are
 * held to them (the UI re-check, #19).
 */
import { describe, expect, it } from 'vitest';
import schemaFixture from '../../../fixtures/settings-schema.json';
import { sameChord } from '../../settings/hotkey';
import { FIXED_PANEL_CHORDS, fixedChordsFor, GLOBAL_HOTKEYS, isPanelHotkey } from './fixedChords';

function press(init: KeyboardEventInit): KeyboardEvent {
  return new KeyboardEvent('keydown', init);
}

const owner = (init: KeyboardEventInit) => FIXED_PANEL_CHORDS.find((chord) => chord.matches(press(init)))?.label ?? null;

describe('the chords the panel keeps for itself', () => {
  it('include the ones a hand-written list missed: ⌘Z, ⌘1–⌘9, ⌘, ⌘Q and a file row’s ⌘R ⌘C ⌘T ⌘[ ⌘] ⌘↑', () => {
    const meta = { metaKey: true };
    expect(owner({ ...meta, key: 'z', code: 'KeyZ' })).toBe('Undo');
    for (let digit = 1; digit <= 9; digit += 1) {
      expect(owner({ ...meta, key: String(digit), code: `Digit${digit}` }), `⌘${digit}`).not.toBeNull();
    }
    expect(owner({ ...meta, key: ',', code: 'Comma' })).toBe('Open Settings');
    expect(owner({ ...meta, key: 'q', code: 'KeyQ' })).toBe('Quit Dibs');
    expect(owner({ ...meta, key: 'r', code: 'KeyR' })).toBe('Reveal in Finder, on a file');
    expect(owner({ ...meta, key: 'c', code: 'KeyC' })).toBe('Copy');
    expect(owner({ ...meta, key: 't', code: 'KeyT' })).toBe('Terminal there, on a file');
    expect(owner({ ...meta, key: '[', code: 'BracketLeft' })).toBe('Back, on a file');
    expect(owner({ ...meta, key: ']', code: 'BracketRight' })).toBe('Forward, on a file');
    expect(owner({ ...meta, key: 'ArrowUp', code: 'ArrowUp' })).not.toBeNull();
    // And the six it had.
    expect(owner({ ...meta, shiftKey: true, key: 'R', code: 'KeyR' })).toBe('Rewrite with AI');
    expect(owner({ ...meta, key: 'Enter', code: 'Enter' })).toBe('Ask about the row');
    expect(owner({ ...meta, key: 'e', code: 'KeyE' })).toBe('Edit, on a snippet');
    expect(owner({ ...meta, key: '.', code: 'Period' })).toBe('Stop a running shortcut');
  });

  it('are judged by what the key types here: ⌘: on French AZERTY is free, ⇧⌘ and the comma’s key there is the stop key', () => {
    expect(owner({ metaKey: true, key: ':', code: 'Period' })).toBeNull();
    expect(owner({ metaKey: true, shiftKey: true, key: '.', code: 'Comma' })).toBe('Stop a running shortcut');
    // ⌘Z on a Cyrillic layout is by position, as `isUndoChord` has it.
    expect(owner({ metaKey: true, key: 'я', code: 'KeyZ' })).toBe('Undo');
    // ⌥⌘S on a note is the key that types S (`stickyChord.ts`): Dvorak's, where US has the
    // semicolon, and not the US S key's place, which types O there (the stickies re-check, #20).
    const sticky = 'Make it a sticky, on a note';
    expect(owner({ metaKey: true, altKey: true, key: 'ß', code: 'KeyS' })).toBe(sticky);
    expect(owner({ metaKey: true, altKey: true, key: 'ß', code: 'Semicolon' })).toBe(sticky);
    expect(owner({ metaKey: true, altKey: true, key: 'ø', code: 'KeyS' })).toBeNull();
  });

  it('leave the shipped hotkeys their own chords, pressed', () => {
    // ⌥P pin, ⌥⌫ delete, ⌘⇧A Ask in the window, ⌘K actions, ⌘Y preview, ⌥↵ paste as: settings, not
    // fixed — ⌥↵ is a settings pane's own key too, on a row "Paste a table as…" is never answered on.
    const ownerFor = (key: string, init: KeyboardEventInit) => fixedChordsFor(key).find((chord) => chord.matches(press(init)))?.label ?? null;
    expect(ownerFor('hotkey.pin', { altKey: true, key: 'π', code: 'KeyP' })).toBeNull();
    expect(ownerFor('hotkey.delete', { altKey: true, key: 'Backspace', code: 'Backspace' })).toBeNull();
    expect(ownerFor('hotkey.ask', { metaKey: true, shiftKey: true, key: 'A', code: 'KeyA' })).toBeNull();
    expect(ownerFor('hotkey.actions', { metaKey: true, key: 'k', code: 'KeyK' })).toBeNull();
    expect(ownerFor('hotkey.togglePreview', { metaKey: true, key: 'y', code: 'KeyY' })).toBeNull();
    expect(ownerFor('hotkey.pasteAs', { altKey: true, key: 'Enter', code: 'Enter' })).toBeNull();
    expect(owner({ altKey: true, key: 'Enter', code: 'Enter' })).toBe('Open its pane, on a system setting');
  });
});

describe('which hotkeys the rule is about', () => {
  const defs = (schemaFixture as readonly { readonly key: string; readonly kind: { readonly type: string }; readonly default: unknown }[]).filter(
    (def) => def.kind.type === 'hotkey',
  );
  const hotkeys = defs.map((def) => def.key);

  it('holds a row’s own key against only the hotkeys that row answers', () => {
    const labels = (key: string) => fixedChordsFor(key).map((chord) => chord.label);
    // ⌘E edits a snippet, and a snippet is named with `hotkey.rename` — but never pinned.
    expect(labels('hotkey.rename')).toContain('Edit, on a snippet');
    expect(labels('hotkey.pin')).not.toContain('Edit, on a snippet');
    // `hotkey.ask` is read by the panel before any row, so every row's keys are in its way.
    expect(labels('hotkey.ask')).toContain('Edit, on a snippet');
    expect(fixedChordsFor('hotkey.surface.clipboard')).toEqual([]);
  });

  it('leaves every shipped hotkey of the panel’s off them', () => {
    // A rule the defaults broke would greet a new install with "only one of them can work". The
    // shipped "Paste a table as…" is ⌥↵, a settings pane's own key — on another kind of row.
    for (const def of defs) {
      const accel = typeof def.default === 'string' ? def.default : '';
      if (accel === '') continue;
      const clash = fixedChordsFor(def.key).find((chord) => chord.stored.some((stored) => sameChord(stored, accel)));
      expect(clash?.label ?? null, def.key).toBeNull();
    }
  });

  it('names every global one, and only hotkey settings that exist', () => {
    for (const key of GLOBAL_HOTKEYS) expect(hotkeys, key).toContain(key);
    // The stickies' chord is the system's, as the surfaces' are, not one of the panel's keys.
    expect(isPanelHotkey('hotkey.stickies.toggle')).toBe(false);
    for (const key of hotkeys) expect(isPanelHotkey(key), key).toBe(!GLOBAL_HOTKEYS.has(key));
    expect(hotkeys.filter(isPanelHotkey)).toEqual(expect.arrayContaining(['hotkey.pin', 'hotkey.delete', 'hotkey.addToBoard', 'hotkey.stack.pasteNext']));
  });
});
