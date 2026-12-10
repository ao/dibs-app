import { describe, expect, it } from 'vitest';
import { dibsCommands, matchDibs } from './dibsCommands';

const all = dibsCommands({ aiEnabled: false, tabsShown: false, shellEnabled: true });

describe('the Dibs chip’s commands', () => {
  it('lists every Settings pane, Tour and Permissions first', () => {
    const panes = all.filter((c) => c.id.startsWith('settings:')).map((c) => c.id);
    expect(panes.slice(0, 2)).toEqual(['settings:Tour', 'settings:Permissions']);
    expect(panes).toContain('settings:Hotkeys');
    expect(panes).toContain('settings:Obsidian');
    expect(panes).toContain('settings:Shell');
  });

  it('offers each switch in the direction it can move, the shell’s included', () => {
    expect(all.map((c) => c.id)).toEqual(expect.arrayContaining(['ai:on', 'tabs:on', 'shell:off']));
    expect(dibsCommands({ aiEnabled: true, tabsShown: true, shellEnabled: false }).map((c) => c.id)).toEqual(
      expect.arrayContaining(['ai:off', 'tabs:off', 'shell:on']),
    );
  });

  it('ranks a title that starts with the search first, then a word, then a substring', () => {
    expect(matchDibs(all, 'quit')[0]?.id).toBe('quit');
    expect(matchDibs(all, 'hot')[0]?.id).toBe('settings:Hotkeys');
    expect(matchDibs(all, 'settings').length).toBeGreaterThan(5);
    expect(matchDibs(all, 'zzz')).toEqual([]);
    expect(matchDibs(all, '')).toHaveLength(all.length);
  });

  // Catches `>` offering New sticky with Stickies off: a row that reaches Rust only to be refused
  // is a door the switch was meant to close. Show or hide goes with it — the menu bar item and the
  // chord do — and the stickies already open keep their own ✕.
  it('> offers New sticky only while stickies are on', () => {
    const state = { aiEnabled: false, tabsShown: false, shellEnabled: false };
    const ids = (stickiesEnabled?: boolean) => dibsCommands({ ...state, stickiesEnabled }).map((c) => c.id);
    expect(ids(true)).toEqual(expect.arrayContaining(['sticky:new', 'stickies:toggle']));
    expect(ids(undefined)).toEqual(expect.arrayContaining(['sticky:new', 'stickies:toggle']));
    expect(ids(false)).not.toContain('sticky:new');
    expect(ids(false)).not.toContain('stickies:toggle');
    expect(ids(false).at(-1)).toBe('quit');
  });
});
