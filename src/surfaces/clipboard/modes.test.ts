import { describe, expect, it } from 'vitest';

import { numericShortcutIndex } from './accelerator';
import {
  MODES,
  NUMERIC_PASTE_FIRST_INDEX,
  SCOPES,
  SCOPE_HINTS,
  SCOPE_LABELS,
  TABS,
  TAB_HINTS,
  TAB_LABELS,
  modeForChord,
  requestedMode,
  scopeFilter,
  tabChordLabel,
} from './modes';

/** A ⌘<digit>, as the keymap sees it. `code`, per the ⌥ rule. */
function digit(n: number, extra: Partial<Record<string, boolean>> = {}) {
  return {
    code: `Digit${n}`,
    metaKey: true,
    ctrlKey: false,
    altKey: false,
    shiftKey: false,
    ...extra,
  };
}

describe('the scopes', () => {
  it('are All, Clips, Launcher, Notes — one list and three filters on it', () => {
    // The strip used to be Clips · Apps · Ask · Notes: three nouns and a *verb*, presented
    // as peers, which is what made the window read as four apps sharing a frame.
    expect(SCOPES).toEqual(['all', 'clips', 'apps', 'notes']);
    expect(SCOPE_LABELS.all).toBe('All');
    // "the 'Apps' section should be 'Launcher' or something, which would also show other
    // things not only Apps." The id stays `apps` because it is the wire vocabulary.
    expect(SCOPE_LABELS.apps).toBe('Launcher');
  });

  it('does not make Ask a scope, because Ask is not a filter over the list', () => {
    // The four scopes narrow one list. Ask is a pane of its own, so it is a *tab* — see
    // `TABS` below — but never a value of `scopeFilter`.
    expect(SCOPES).not.toContain('ask');
    expect(MODES).toContain('ask');
  });
});

describe('the tab strip', () => {
  it('is the four scopes and then Ask, which is chord order: ⌘1 to ⌘5', () => {
    // "cmd+5 should be where we put the AI pane, as right now it seems very disconnected from
    // the rest of Dibs." Ask is last because the four before it are filters on one list
    // and Ask is not; the strip draws a divider there (`ModeTabs`).
    expect(TABS).toEqual(['all', 'clips', 'apps', 'notes', 'ask']);
    expect([...MODES]).toEqual([...TABS]);
  });

  it('maps ⌘1–⌘5 to the tabs in order', () => {
    expect(modeForChord(digit(1))).toBe('all');
    expect(modeForChord(digit(2))).toBe('clips');
    expect(modeForChord(digit(3))).toBe('apps');
    expect(modeForChord(digit(4))).toBe('notes');
    expect(modeForChord(digit(5))).toBe('ask');
  });

  it('leaves every digit above the tabs to the numeric paste shortcuts', () => {
    // Derived from `TABS.length` rather than written as 6, so adding a tab moves the
    // boundary here as well as in the keymap. Hardcoding it is what made an earlier version
    // of this test fail when a mode was added — the assertion was about a number, not a rule.
    for (let n = NUMERIC_PASTE_FIRST_INDEX + 1; n <= 9; n += 1) {
      expect(modeForChord(digit(n))).toBeNull();
      // The same chord is still a paste chord, which is the half of the split that has to
      // keep working.
      expect(numericShortcutIndex(digit(n))).toBe(n - 1);
    }
  });

  /**
   * The two features read the modifiers from one place on purpose. If they disagreed, ⇧⌘2
   * would be "neither" to one of them and "both" to the other.
   */
  it('agrees with the paste chords about which modifiers count', () => {
    for (const extra of [
      { shiftKey: true },
      { altKey: true },
      { ctrlKey: true },
      { metaKey: false },
    ]) {
      expect(modeForChord(digit(2, extra))).toBeNull();
      expect(numericShortcutIndex(digit(2, extra))).toBeNull();
    }
  });

  it('starts numeric pasting exactly where the tabs stop — at ⌘6', () => {
    expect(NUMERIC_PASTE_FIRST_INDEX).toBe(TABS.length);
    expect(NUMERIC_PASTE_FIRST_INDEX).toBe(5);
    const firstPasteDigit = NUMERIC_PASTE_FIRST_INDEX + 1;
    expect(modeForChord(digit(firstPasteDigit))).toBeNull();
    expect(numericShortcutIndex(digit(firstPasteDigit))).toBe(NUMERIC_PASTE_FIRST_INDEX);
    expect(modeForChord(digit(firstPasteDigit - 1))).toBe('ask');
  });

  it('labels and describes every tab, because an unlabelled tab is not a tab', () => {
    expect(tabChordLabel('all')).toBe('⌘1');
    expect(tabChordLabel('clips')).toBe('⌘2');
    expect(tabChordLabel('apps')).toBe('⌘3');
    expect(tabChordLabel('notes')).toBe('⌘4');
    expect(tabChordLabel('ask')).toBe('⌘5');
    expect(TAB_LABELS.ask).toBe('Ask');
    expect(Object.keys(TAB_LABELS)).toEqual([...TABS]);
    expect(Object.keys(TAB_HINTS)).toEqual([...TABS]);
    // The scope halves are the same strings, so the Tour and the strip cannot disagree.
    for (const scope of SCOPES) {
      expect(TAB_LABELS[scope]).toBe(SCOPE_LABELS[scope]);
      expect(TAB_HINTS[scope]).toBe(SCOPE_HINTS[scope]);
    }
  });
});

describe('the scope filter', () => {
  it('turns a scope into the filter the row builder takes', () => {
    // `all` answering `null` is what lets `buildSections` treat "no filter" as a different
    // *shape* of answer — what you kept, rather than a capped mixed search — rather than as
    // a fourth case to remember.
    expect(scopeFilter('all')).toBeNull();
    expect(scopeFilter('clips')).toBe('clips');
    expect(scopeFilter('apps')).toBe('apps');
    expect(scopeFilter('notes')).toBe('notes');
  });
});

describe('the mode a surface:shown asks for', () => {
  it('reads the mode Rust sent', () => {
    expect(requestedMode({ surface: 'clipboard', mode: 'all' })).toBe('all');
    expect(requestedMode({ surface: 'clipboard', mode: 'ask' })).toBe('ask');
    expect(requestedMode({ surface: 'clipboard', mode: 'clips' })).toBe('clips');
    expect(requestedMode({ surface: 'clipboard', mode: 'apps' })).toBe('apps');
    expect(requestedMode({ surface: 'clipboard', mode: 'notes' })).toBe('notes');
  });

  /**
   * The whole reason this returns `null` rather than a default: ⌥Space and ⌘⇧M both show this
   * window, and only one of them has an opinion about what it should be showing. A plain
   * re-show must leave the scope alone, or pressing the clipboard's own hotkey would throw
   * away the ⌘3 the user just pressed.
   */
  it('treats an absent mode as "leave it alone"', () => {
    expect(requestedMode({ surface: 'clipboard' })).toBeNull();
    expect(requestedMode({ surface: 'clipboard', mode: undefined })).toBeNull();
    expect(requestedMode(null)).toBeNull();
    expect(requestedMode(undefined)).toBeNull();
  });

  it('ignores a mode this build cannot render', () => {
    // ts-rs cannot narrow a Rust `Option<String>`, so the payload's `mode` is a bare string
    // and a backend one version ahead can name something unknown. Blanking the window would
    // be the worst possible response to a newer backend.
    expect(requestedMode({ surface: 'clipboard', mode: 'quantum' })).toBeNull();
    expect(requestedMode({ surface: 'clipboard', mode: '' })).toBeNull();
    expect(requestedMode({ surface: 'clipboard', mode: 42 })).toBeNull();
  });
});
