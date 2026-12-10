/**
 * Where System Settings' rows go, as ALWAYS and NEVER (design §1.2, §9.4) — over `rows.ts`'
 * `buildSections` itself, so the launch group's order is the one the surface draws.
 *
 * The safety rule first: `display` must never put Sleep Displays — whose ↵ blanks the screens — on
 * the cursor ahead of the Displays pane.
 */
import { describe, expect, it } from 'vitest';
import { buildSections, latchKind, rowTypeLabel, type Section } from '../rows';
import type { CommandEntry } from '../launcherIpc';
import { placeMiniApps, shortcutsSection } from '../shortcuts/sections';
import { orderLaunchGroup, panesLookLikeALaunch, paneRowItem, settingsScopeNote, titleNameTier, NAME_TIER } from './sections';
import type { SettingsPaneRow } from './settingsPanesIpc';

const NO_CLIPS = { pinned: [], unpinned: [] };

function pane(title: string, tier: number, over: Partial<SettingsPaneRow> = {}): SettingsPaneRow {
  return {
    id: `syspane:com.apple.${title.replace(/\W/g, '')}`,
    title,
    parent: 'System Settings',
    tier,
    matched: null,
    isPane: true,
    hasPages: true,
    copyable: true,
    ...over,
  };
}

const command = (id: string, title: string): CommandEntry => ({ id, title, icon: null });

const order = (sections: readonly Section[]) => sections.map((s) => s.id);
const firstRow = (sections: readonly Section[]) => sections[0]?.rows[0];

describe('ALWAYS', () => {
  it('display puts the Displays pane on the cursor, above Sleep Displays', () => {
    const sections = buildSections({
      clips: NO_CLIPS,
      notes: [],
      apps: [],
      commands: [command('system.displaysleep', 'Sleep Displays')],
      sysPanes: [pane('Displays', 0)],
      query: 'display',
    });
    expect(order(sections)).toEqual(['sysPanes', 'commands']);
    expect(firstRow(sections)).toMatchObject({ type: 'settingsPane', pane: { title: 'Displays' } });
  });

  it('the start of a pane’s name beats a command named by one of its words', () => {
    const sections = buildSections({
      clips: NO_CLIPS,
      notes: [],
      apps: [],
      commands: [command('system.displaysleep', 'Sleep Displays')],
      sysPanes: [pane('Displays', 1)],
      query: 'disp',
    });
    expect(order(sections)[0]).toBe('sysPanes');
  });

  it('lock screen keeps the command first — a tie keeps today’s order', () => {
    const sections = buildSections({
      clips: NO_CLIPS,
      notes: [],
      apps: [],
      commands: [command('system.lock', 'Lock Screen')],
      sysPanes: [pane('Lock Screen', 0)],
      query: 'lock screen',
    });
    expect(order(sections)).toEqual(['commands', 'sysPanes']);
  });

  it('an exact pane or page name is launch intent at any length, ahead of the clips that mention it', () => {
    const clip = { clip: { id: 'c1' }, score: 1, matches: [] } as never;
    const sections = buildSections({
      clips: { pinned: [], unpinned: [clip] },
      notes: [],
      apps: [],
      sysPanes: [pane('Display Settings', 0, { isPane: false, parent: 'Displays' })],
      query: 'display settings',
    });
    expect(order(sections)).toEqual(['sysPanes', 'clips']);
  });

  it('without launch intent, System Settings sits beside the commands — ahead of one the text does not name', () => {
    const clip = { clip: { id: 'c1' }, score: 1, matches: [] } as never;
    const sections = buildSections({
      clips: { pinned: [], unpinned: [clip] },
      notes: [],
      apps: [],
      commands: [command('system.appearance', 'Toggle Dark Mode')],
      sysPanes: [pane('Appearance', 2, { matched: 'dark mode' })],
      query: 'dark mode',
    });
    // Neither "Toggle Dark Mode" nor "Appearance" is named by `dark mode`: the window first.
    expect(order(sections)).toEqual(['clips', 'sysPanes', 'commands']);
    // A command the text names keeps its place ahead of a setting found by a keyword.
    const named = buildSections({
      clips: { pinned: [], unpinned: [clip] },
      notes: [],
      apps: [],
      commands: [command('system.appearance', 'Toggle Dark Mode')],
      sysPanes: [pane('Appearance', 2, { matched: 'dark mode' })],
      query: 'toggle dark mode',
    });
    expect(order(named)).toEqual(['clips', 'commands', 'sysPanes']);
  });

  it('calls itself a System setting, so a count reads “2 system settings”', () => {
    expect(rowTypeLabel('settingsPane')).toBe('System setting');
  });

  it('a row picked twice for a query latches as an action, by its opaque id', () => {
    const row = paneRowItem(pane('Displays', 0));
    expect(latchKind(row)).toBe('action');
    const sections = buildSections({
      clips: NO_CLIPS,
      notes: [],
      apps: [],
      sysPanes: [pane('Display Brightness', 3, { isPane: false }), pane('Displays', 1)],
      query: 'disp',
      latches: [{ kind: 'action', targetId: 'syspane:com.apple.Displays', rank: 0 } as never],
    });
    expect(firstRow(sections)).toMatchObject({ pane: { title: 'Displays' } });
  });

  it('Shortcuts go after System Settings when it is the launch group’s last', () => {
    const built: { readonly id: string }[] = [{ id: 'commands' }, { id: 'sysPanes' }];
    const placed = placeMiniApps<{ readonly id: string }>(built, null, shortcutsSection([{ id: 's', name: 'Display Toggle', input: null }]));
    expect(placed.map((s) => s.id)).toEqual(['commands', 'sysPanes', 'shortcuts']);
  });
});

describe('NEVER', () => {
  it('a keyword tie never puts the command — which acts — ahead of the setting, which only opens a window', () => {
    // `monitor`: Sleep Displays has `monitor` as a keyword, and so does Display Settings. Neither
    // is named by the text, so the one that only opens a window goes first: ↵ on a guess must not
    // blank the screens.
    const sections = buildSections({
      clips: NO_CLIPS,
      notes: [],
      apps: [],
      commands: [command('system.displaysleep', 'Sleep Displays')],
      sysPanes: [pane('Display Settings', 2, { isPane: false, matched: 'monitors' })],
      query: 'monitor',
    });
    expect(order(sections)).toEqual(['sysPanes', 'commands']);
  });

  it('one letter is never launch intent, and a keyword match is never launch intent', () => {
    expect(panesLookLikeALaunch('d', [pane('Displays', 1)])).toBe(false);
    expect(panesLookLikeALaunch('dark mode', [pane('Appearance', 2)])).toBe(false);
    expect(panesLookLikeALaunch('monitor', [pane('Display Settings', 2)])).toBe(false);
    // The start of a pane's name is a search too (re-check #5): `disp` reaches Displays through
    // Sleep Displays' own launch intent, and the tier order then puts the pane first.
    expect(panesLookLikeALaunch('disp', [pane('Displays', 1)])).toBe(false);
    expect(panesLookLikeALaunch('full disk access', [pane('Full Disk Access', 0)])).toBe(true);
    expect(panesLookLikeALaunch('full disk', [pane('Full Disk Access', 1)])).toBe(false);
  });

  it('an empty section never leads the launch group', () => {
    const groups = [
      { id: 'apps', rows: [] },
      { id: 'commands', rows: ['x'] },
      { id: 'sysPanes', rows: ['y'] },
    ];
    const tiers: Record<string, number> = { apps: 0, commands: 2, sysPanes: 1 };
    expect(orderLaunchGroup(groups, (s) => tiers[s.id]!).map((s) => s.id)).toEqual(['sysPanes', 'commands', 'apps']);
  });
});

/** This Mac's rows for each word (macOS 26.7.1, `settings_panes_this_mac.rs` prints them): [pane?, title, tier]. */
const CLIP_WORDS: Record<string, readonly (readonly [boolean, string, number])[]> = {
  address: [[false, 'IPv4', 2], [false, 'Contacts', 2], [false, 'TCP/IP', 2], [false, 'Wi‑Fi MAC Address', 2], [true, 'Internet Accounts', 4]],
  account: [[true, 'Internet Accounts', 2], [false, 'Apple ID', 2], [false, 'Change user session password', 2], [false, 'User and group accounts', 2], [false, 'Login name and password', 2]],
  server: [[false, 'Directory services', 2], [false, 'Recent documents, applications, and servers', 2], [false, 'DNS servers', 3], [false, 'WINS server', 3], [false, 'Network account server', 3]],
  date: [[true, 'Date & Time', 1], [false, 'Date and number formats', 1], [false, 'Show date', 2], [false, 'Show AM/PM in the menu bar', 2], [false, 'Use a 24-hour clock in the menu bar', 2]],
  name: [[false, 'Name', 0], [false, 'Name Recognition', 1], [true, 'Internet Accounts', 2], [false, 'Hostname', 2], [false, 'Login options', 2]],
  link: [[false, 'Manage Link Aggregates', 3], [false, 'IPv6', 4], [false, 'Universal Control', 4], [true, 'Displays', 5]],
  login: [[true, 'Login Items', 1], [false, 'Login options', 1], [false, 'Login name and password', 1], [true, 'Internet Accounts', 2], [false, 'Log in automatically', 2]],
  share: [[false, 'Share menu items', 1], [false, 'Share across devices', 1], [false, 'AirDrop', 2], [false, 'AirPlay Receiver', 2], [false, 'Internet sharing', 2]],
  user: [[true, 'Users & Groups', 1], [false, 'User picture', 1], [true, 'Internet Accounts', 2], [false, 'Login options', 2], [false, 'Change user session password', 3]],
  report: [[false, 'Analytics & Improvements', 2], [false, 'Show app usage report in Screen Time', 2], [false, 'System Report', 3], [false, 'Location Access Report', 3], [false, 'Show notifications report in Screen Time', 3]],
  video: [[false, 'Photos', 2], [false, 'AirPlay Receiver', 2], [false, 'Screen Recording', 2], [false, 'Dim flashing lights', 2], [false, 'Optimize video streaming', 3]],
  number: [[false, 'Serial Number', 3], [false, 'RTT Relay number', 3], [false, 'Date and number formats', 3], [false, 'Overlay', 4], [false, 'Apple ID', 4]],
};

describe('NEVER — an ordinary clip search turned into a launch by a page title (re-check #5)', () => {
  // A clip that mentions the word: ↵ must paste it. No application or command names any of these.
  const clip = { clip: { id: 'c1' }, score: 1, matches: [] } as never;
  for (const [word, rows] of Object.entries(CLIP_WORDS)) {
    it(`${word} keeps the clips first`, () => {
      const sysPanes = rows.map(([isPane, title, tier]) => pane(title, tier, { isPane, parent: isPane ? 'System Settings' : 'X' }));
      expect(panesLookLikeALaunch(word, sysPanes)).toBe(false);
      const sections = buildSections({ clips: { pinned: [], unpinned: [clip] }, notes: [], apps: [], sysPanes, query: word });
      expect(order(sections)[0]).toBe('clips');
    });
  }

  it('a pane’s exact name, or a page’s of more than one word, is still launch intent', () => {
    expect(panesLookLikeALaunch('displays', [pane('Displays', 0)])).toBe(true);
    expect(panesLookLikeALaunch('network', [pane('Network', 0)])).toBe(true);
    expect(panesLookLikeALaunch('display settings', [pane('Display Settings', 0, { isPane: false })])).toBe(true);
    expect(panesLookLikeALaunch('screen recording', [pane('Screen Recording', 0, { isPane: false })])).toBe(true);
    // One word, a page's whole title — "Name", "Automation", "Camera" — is a search, not a name.
    expect(panesLookLikeALaunch('name', [pane('Name', 0, { isPane: false })])).toBe(false);
    // The start of a pane's name is not either: `login`, `user`, `date` are words people search.
    expect(panesLookLikeALaunch('login', [pane('Login Items', 1)])).toBe(false);
  });
});

describe('the name scale', () => {
  it('reads an application’s or a command’s title as exact, start, word or keyword', () => {
    expect(titleNameTier('Displays', 'displays')).toBe(NAME_TIER.exact);
    expect(titleNameTier('Sleep Displays', 'sleep')).toBe(NAME_TIER.prefix);
    expect(titleNameTier('Sleep Displays', 'display')).toBe(NAME_TIER.word);
    expect(titleNameTier('Sleep Displays', 'monitor')).toBe(NAME_TIER.keyword);
  });

  it('@settings says why it is empty, and where Dibs’s own settings are', () => {
    expect(settingsScopeNote(false, null, false, 'x', null)).toBe('System Settings are switched off in Settings › General');
    expect(settingsScopeNote(true, { enabled: true, ready: false, building: true, panes: 0 }, false, 'x', null)).toBe('Reading System Settings…');
    const ready = { enabled: true, ready: true, building: false, panes: 40 };
    expect(settingsScopeNote(true, ready, true, 'zzz', null)).toBe("Nothing in System Settings for 'zzz' · Dibs's own settings: >");
    expect(settingsScopeNote(true, ready, true, 'zzz', 'Displays')).toBe("Nothing in Displays for 'zzz' · Dibs's own settings: >");
  });
});
