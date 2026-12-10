import { describe, expect, it } from 'vitest';
import {
  ACTION_SETTINGS,
  boolSetting,
  defaultActionSettings,
  joinSeparator,
  stringSetting,
} from './settings';

describe('the shipped defaults', () => {
  it('binds the three stack keys the spec names, and not ⌘V', () => {
    // These five entries are what the orchestrator has to append to
    // `settings/schema.rs`; this test is the record of the values requested.
    const defaults = defaultActionSettings();
    expect(defaults[ACTION_SETTINGS.mark]).toBe('Tab');
    expect(defaults[ACTION_SETTINGS.join]).toBe('Alt+CmdOrCtrl+V');
    expect(defaults[ACTION_SETTINGS.pasteNext]).toBe('CmdOrCtrl+Shift+V');
    expect(defaults[ACTION_SETTINGS.toggle]).toBe('CmdOrCtrl+K');
    // The one thing no default may be. Spec §9 is explicit that grabbing the
    // system paste key app-wide is out of the question.
    expect(Object.values(defaults)).not.toContain('CmdOrCtrl+V');
  });
});

describe('reading settings defensively', () => {
  it('falls back when a key is absent', () => {
    // Every `hotkey.stack.*` key is absent today, and the panel still has to have
    // working bindings.
    expect(stringSetting({}, ACTION_SETTINGS.mark)).toBe('Tab');
    expect(boolSetting({}, ACTION_SETTINGS.showFooter)).toBe(true);
  });

  it('coerces the shapes a hand-edited settings.json can hold', () => {
    // Settings round-trip through JSON and the file is editable; a mistyped
    // preference must not blank a keybinding or a whole panel section.
    expect(boolSetting({ [ACTION_SETTINGS.showFooter]: 'false' }, ACTION_SETTINGS.showFooter)).toBe(false);
    expect(boolSetting({ [ACTION_SETTINGS.showFooter]: 'true' }, ACTION_SETTINGS.showFooter)).toBe(true);
    expect(boolSetting({ [ACTION_SETTINGS.showFooter]: 7 }, ACTION_SETTINGS.showFooter)).toBe(true);
    expect(stringSetting({ [ACTION_SETTINGS.mark]: 42 }, ACTION_SETTINGS.mark)).toBe('Tab');
  });

  it('returns an empty string for an unknown key rather than "undefined"', () => {
    expect(stringSetting({}, 'nothing.here')).toBe('');
  });
});

describe('joinSeparator', () => {
  it('reads a newline out of a single-line text field', () => {
    // `SettingKind::Text` cannot hold a real newline, so "one per line" is only
    // expressible as the two characters `\` and `n`. Mirrors
    // `unescape_separator` in src-tauri/src/stacks.rs.
    expect(joinSeparator({})).toBe('\n');
    expect(joinSeparator({ [ACTION_SETTINGS.joinSeparator]: '\\n' })).toBe('\n');
    expect(joinSeparator({ [ACTION_SETTINGS.joinSeparator]: '\\t' })).toBe('\t');
    expect(joinSeparator({ [ACTION_SETTINGS.joinSeparator]: '\\r\\n' })).toBe('\r\n');
  });

  it('leaves ordinary separators alone', () => {
    expect(joinSeparator({ [ACTION_SETTINGS.joinSeparator]: ', ' })).toBe(', ');
    expect(joinSeparator({ [ACTION_SETTINGS.joinSeparator]: ' | ' })).toBe(' | ');
    expect(joinSeparator({ [ACTION_SETTINGS.joinSeparator]: '' })).toBe('');
  });

  it('keeps an escape it does not recognise instead of eating it', () => {
    // A separator containing a literal backslash is legitimate; silently dropping
    // it would join with the wrong thing and look like a truncation bug.
    expect(joinSeparator({ [ACTION_SETTINGS.joinSeparator]: '\\d' })).toBe('\\d');
    expect(joinSeparator({ [ACTION_SETTINGS.joinSeparator]: 'a\\\\b' })).toBe('a\\b');
    expect(joinSeparator({ [ACTION_SETTINGS.joinSeparator]: 'x\\' })).toBe('x\\');
  });
});
