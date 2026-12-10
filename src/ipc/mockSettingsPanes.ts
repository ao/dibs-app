/**
 * System Settings for `npm run dev:web` and the tests — a few panes in memory, answering the way
 * `src-tauri/src/settings_panes/` does.
 *
 * Mirrors what the UI can see of the Rust side, and refuses what it refuses:
 *
 * - **Matching** is `settings_panes::matching`'s rule, kept as small as the rule: a typed word
 *   matches a word that starts with it or is it but for a plural `s`; tiers T0 (the name exactly),
 *   T1 (its start), T2 (a keyword exactly), T3 (every word starts a word of the name), T4 (… of a
 *   keyword); All waits for two characters, shows five, two from one pane; `@settings` lists every
 *   pane, and → one pane's pages. The Rust corpora are the specification.
 * - **Ids are opaque** and only an id this catalogue made opens or copies; anything else is refused
 *   with Rust's sentence. Nothing here takes a URL.
 * - **Switched off** (`launcher.systemSettings`): nothing is found, opened or copied.
 */
import type { SettingsPaneRow } from '@dibs/api/generated/SettingsPaneRow';
import type { SettingsPanesReply } from '@dibs/api/generated/SettingsPanesReply';
import type { SettingsPanesStatus } from '@dibs/api/generated/SettingsPanesStatus';

interface MockPage {
  readonly anchor: string;
  readonly title: string;
  readonly keywords: readonly string[];
}

interface MockPane {
  readonly bundle: string;
  readonly name: string;
  readonly parent?: string;
  readonly aliases?: readonly string[];
  readonly pages: readonly MockPage[];
  readonly children?: readonly string[];
}

const PANES: readonly MockPane[] = [
  {
    bundle: 'com.apple.wifi-settings-extension',
    name: 'Wi‑Fi',
    pages: [{ anchor: 'General_Join', title: 'Ask to join networks', keywords: ['networks'] }],
  },
  {
    bundle: 'com.apple.BluetoothSettings',
    name: 'Bluetooth',
    pages: [{ anchor: 'Devices', title: 'Bluetooth devices', keywords: ['devices', 'pair'] }],
  },
  { bundle: 'com.apple.Network-Settings.extension', name: 'Network', pages: [{ anchor: 'TCP/IP', title: 'IPv4', keywords: ['ip address'] }] },
  { bundle: 'com.apple.Battery-Settings.extension', name: 'Battery', aliases: ['Energy'], pages: [{ anchor: 'currentSource', title: 'Low Power Mode', keywords: ['low power'] }] },
  { bundle: 'com.apple.systempreferences.GeneralSettings', name: 'General', pages: [], children: ['com.apple.LoginItems-Settings.extension'] },
  {
    bundle: 'com.apple.LoginItems-Settings.extension',
    name: 'Login Items',
    parent: 'General',
    aliases: ['Login Items & Extensions'],
    pages: [{ anchor: 'ExtensionItems', title: 'Extensions', keywords: ['extensions'] }],
  },
  { bundle: 'com.apple.Appearance-Settings.extension', name: 'Appearance', pages: [], aliases: ['dark mode', 'light mode'] },
  {
    bundle: 'com.apple.Displays-Settings.extension',
    name: 'Displays',
    pages: [
      { anchor: 'displaysSection', title: 'Display Settings', keywords: ['displays', 'monitors', 'screens'] },
      { anchor: 'nightShiftSection', title: 'Night Shift options', keywords: ['night', 'shift', 'warm'] },
      { anchor: 'resolutionSection', title: 'Screen Resolution', keywords: ['resolution', 'pixels'] },
      { anchor: 'ambienceSection', title: 'True Tone', keywords: ['white balance'] },
    ],
  },
  { bundle: 'com.apple.Lock-Screen-Settings.extension', name: 'Lock Screen', pages: [{ anchor: 'ScreenSaver', title: 'Start Screen Saver when inactive', keywords: ['screensavers'] }] },
  {
    bundle: 'com.apple.settings.PrivacySecurity.extension',
    name: 'Privacy & Security',
    pages: [
      { anchor: 'Privacy_AllFiles', title: 'Full Disk Access', keywords: ['Allow applications to access all user files', 'full disk access'] },
      { anchor: 'Privacy_ScreenCapture', title: 'Screen Recording', keywords: ['Allow applications to record your screen', 'record'] },
      { anchor: 'Privacy_Automation', title: 'Automation', keywords: ['Allow applications to automate your Mac'] },
      { anchor: 'Privacy_Accessibility', title: 'Accessibility', keywords: ['accessibility'] },
    ],
  },
];

const ALL_ROWS = 5;
const PER_PANE = 2;
const PREFIX = 'syspane:';

function words(text: string): string[] {
  return text
    .normalize('NFKD')
    .replace(/\p{M}/gu, '')
    .toLowerCase()
    .replace(/[-‐-―−]/g, '')
    .split(/[^\p{L}\p{N}]+/u)
    .filter((w) => w !== '');
}

/** `settings_panes::matching::singular`: `es` only after s, x, z, ch or sh — `notes` is `note`. */
function singular(w: string): string {
  if (w.length > 4 && w.endsWith('es') && /(s|x|z|ch|sh)$/u.test(w.slice(0, -2))) return w.slice(0, -2);
  if (w.length > 3 && w.endsWith('s') && !w.endsWith('ss')) return w.slice(0, -1);
  return w;
}

const same = (a: string, b: string) => a === b || singular(a) === singular(b);
const wordMatches = (q: string, h: string) => h.startsWith(q) || same(q, h) || (q.startsWith(h) && h.length >= 4 && q.length - h.length <= 3);

function claims(q: readonly string[], h: readonly string[]): boolean {
  const used = h.map(() => false);
  return q.every((qw) => {
    const i = h.findIndex((hw, k) => !used[k] && wordMatches(qw, hw));
    if (i < 0) return false;
    used[i] = true;
    return true;
  });
}

const phraseEq = (q: readonly string[], h: readonly string[]) => q.length === h.length && q.every((w, i) => same(w, h[i]!));

function tier(q: readonly string[], title: string, keywords: readonly string[]): { tier: number; matched: string | null } | null {
  const t = words(title);
  if (phraseEq(q, t)) return { tier: 0, matched: null };
  if (t.join(' ').startsWith(q.join(' '))) return { tier: 1, matched: null };
  const exact = keywords.find((k) => phraseEq(q, words(k)));
  if (exact !== undefined) return { tier: 2, matched: exact };
  if (claims(q, t)) return { tier: 3, matched: null };
  const some = keywords.find((k) => claims(q, words(k)));
  if (some !== undefined) return { tier: 4, matched: some };
  return null;
}

const paneId = (pane: MockPane) => `${PREFIX}${pane.bundle}`;
const pageId = (pane: MockPane, page: MockPage) => `${PREFIX}${pane.bundle}#${page.anchor}/${words(page.title).join(' ')}`;

function paneRow(pane: MockPane, t = 0, matched: string | null = null): SettingsPaneRow {
  return {
    id: paneId(pane),
    title: pane.name,
    parent: pane.parent ?? 'System Settings',
    tier: t,
    matched,
    isPane: true,
    hasPages: pane.pages.length > 0 || (pane.children?.length ?? 0) > 0,
    copyable: true,
  };
}

function pageRow(pane: MockPane, page: MockPage, t = 0, matched: string | null = null): SettingsPaneRow {
  return { id: pageId(pane, page), title: page.title, parent: pane.name, tier: t, matched, isPane: false, hasPages: false, copyable: true };
}

/** Every id this catalogue made, and what it opens. */
function lookup(id: string): { pane: MockPane; page?: MockPage } | null {
  for (const pane of panes) {
    if (paneId(pane) === id) return { pane };
    const page = pane.pages.find((p) => pageId(pane, p) === id);
    if (page !== undefined) return { pane, page };
  }
  return null;
}

let panes: readonly MockPane[] = PANES;
/** What `settings_panes_open` was asked, as Rust would have built it. */
export const mockSettingsPanesOpened: string[] = [];

/** For tests: the catalogue and the opens as they were at the start. */
export function resetMockSettingsPanes(): void {
  panes = PANES;
  mockSettingsPanesOpened.length = 0;
}

function search(query: string, scoped: boolean, inside: string | null): SettingsPaneRow[] {
  const q = words(query);
  if (inside !== null) {
    const host = panes.find((p) => paneId(p) === inside);
    if (host === undefined) return [];
    const children = (host.children ?? []).flatMap((b) => panes.filter((p) => p.bundle === b));
    if (q.length === 0) {
      return [paneRow(host), ...children.map((c) => paneRow(c)), ...[...host.pages].sort((a, b) => a.title.localeCompare(b.title)).map((p) => pageRow(host, p))];
    }
    return [host, ...children].flatMap((p) => match(p, q, p === host)).map((h) => h.row);
  }
  if (q.length === 0) return scoped ? panes.map((p) => paneRow(p)) : [];
  if (!scoped && q.join('').length < 2) return [];
  const hits = panes.flatMap((p) => match(p, q, true));
  hits.sort((a, b) => a.key - b.key);
  if (scoped) return hits.map((h) => h.row);
  const per = new Map<string, number>();
  const out: SettingsPaneRow[] = [];
  for (const hit of hits) {
    const n = per.get(hit.pane) ?? 0;
    if (n >= PER_PANE) continue;
    per.set(hit.pane, n + 1);
    out.push(hit.row);
    if (out.length >= ALL_ROWS) break;
  }
  return out;
}

function match(pane: MockPane, q: readonly string[], withPages: boolean): { key: number; pane: string; row: SettingsPaneRow }[] {
  const out: { key: number; pane: string; row: SettingsPaneRow }[] = [];
  const order = panes.indexOf(pane);
  const own = tier(q, pane.name, pane.aliases ?? []);
  if (own !== null) out.push({ key: own.tier * 1000 + order, pane: pane.bundle, row: paneRow(pane, own.tier, own.matched) });
  if (withPages) {
    pane.pages.forEach((page, j) => {
      const t = tier(q, page.title, page.keywords);
      if (t !== null) out.push({ key: t.tier * 1000 + 500 + order * 10 + j, pane: pane.bundle, row: pageRow(pane, page, t.tier, t.matched) });
    });
  }
  return out;
}

export function mockSettingsPanes(cmd: string, args: Record<string, unknown>, enabled: boolean): unknown {
  const gone = "That setting isn't on this Mac any more.";
  const off = 'System Settings are switched off in Settings › General.';
  switch (cmd) {
    case 'settings_panes_status': {
      const status: SettingsPanesStatus = enabled
        ? { enabled: true, ready: true, building: false, panes: panes.length }
        : { enabled: false, ready: false, building: false, panes: 0 };
      return status;
    }
    case 'settings_panes_search': {
      const reply: SettingsPanesReply = enabled
        ? { rows: search(String(args.query ?? ''), args.scoped === true, typeof args.pane === 'string' ? args.pane : null), ready: true }
        : { rows: [], ready: false };
      return reply;
    }
    case 'settings_panes_open':
    case 'settings_panes_copy_link': {
      if (!enabled) throw new Error(off);
      const id = String(args.id ?? '');
      const found = lookup(id);
      if (found === null) throw new Error(gone);
      const anchor = cmd === 'settings_panes_open' && args.wholePane === true ? undefined : found.page?.anchor;
      const url = `x-apple.systempreferences:${found.pane.bundle}${anchor === undefined ? '' : `?${anchor}`}`;
      if (cmd === 'settings_panes_open') mockSettingsPanesOpened.push(url);
      return undefined;
    }
    case 'settings_panes_icon':
      return null;
    default:
      throw new Error(`mock IPC: '${cmd}' is not a System Settings command`);
  }
}
