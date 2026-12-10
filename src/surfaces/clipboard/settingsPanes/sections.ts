/**
 * Where System Settings' rows go in All's list, and what the field's launch group does with them —
 * pure, so the order is a test (design §1.2).
 *
 * - **A section of its own**, "System Settings", because scores from different sources are not
 *   comparable (`rows.ts`). Rust caps it in All: five rows, two from one pane.
 * - **Launch intent** (`looksLikeALaunch`): a pane's exact name, or a page's whole title of more than
 *   one word, at any length (`displays`, `display settings`, `full disk access`) — an exact name is a
 *   statement of intent. Never the start of a name or one word of a page: those are the words people
 *   search their clips for (`panesLookLikeALaunch`).
 * - **The launch group's order** is Applications, Commands, System Settings, reordered only when
 *   one section's first row is a strictly better *name* match — exact, then the start of the name,
 *   then the start of a word, then a keyword. So `display` puts **Displays** (its exact name) on the
 *   cursor, never **Sleep Displays** (the start of a word), whose ↵ would blank the screens of
 *   someone who asked for settings. Ties keep the order — `lock screen` still runs the command —
 *   except a tie where neither row is named by the text: then the setting, which only opens a
 *   window, goes before the command, which acts. And a Finder window of a pane's very name — Finder's
 *   Network beside the Network pane — goes after the pane (`windowTier`).
 * - **↵ waits for this section** while its reply for the text is still to come
 *   (`useSettingsPanes.pending`, `ClipboardSurface`'s `heldEnter`): the rows it brings can outrank
 *   the row under the cursor, and ↵ acts on the list the text settles to (re-check UI #2).
 * - Without launch intent the section sits beside Commands (`[clips, notes, vault, meaning, apps,
 *   commands, sysPanes, chats]`), and the same tie rule orders the two: `monitor` — a keyword of
 *   both Sleep Displays and Display Settings — puts the setting first.
 */
import type { SettingsPaneRow, SettingsPanesStatus } from './settingsPanesIpc';

/** One row of System Settings, as a row of All's list. Its id is Rust's opaque one. */
export interface SettingsPaneRowItem {
  readonly type: 'settingsPane';
  readonly id: string;
  readonly pane: SettingsPaneRow;
}

export function paneRowItem(pane: SettingsPaneRow): SettingsPaneRowItem {
  return { type: 'settingsPane', id: pane.id, pane };
}

export const PANES_TITLE = 'System Settings';

/** How a name answers the text, best first: the scale the launch group compares sections on. */
export const NAME_TIER = { exact: 0, prefix: 1, word: 2, keyword: 3, none: 4 } as const;

/**
 * Rust's tiers (`settings_panes::matching`) on that scale: T0 the name exactly, T1 its start, T3
 * every typed word starting a word of it; T2, T4 and T5 matched a keyword.
 */
export function paneNameTier(row: SettingsPaneRow): number {
  switch (row.tier) {
    case 0:
      return NAME_TIER.exact;
    case 1:
      return NAME_TIER.prefix;
    case 3:
      return NAME_TIER.word;
    default:
      return NAME_TIER.keyword;
  }
}

/**
 * An application's or a command's title on the same scale — `launcherIpc`'s tiers 0–2, and
 * anything else that put the row in the list (initials, the middle of a word, a keyword) as a
 * keyword.
 */
export function titleNameTier(title: string, query: string): number {
  const needle = query.trim().toLowerCase();
  const lower = title.toLowerCase();
  if (needle === '') return NAME_TIER.none;
  if (lower === needle) return NAME_TIER.exact;
  if (lower.startsWith(needle)) return NAME_TIER.prefix;
  if (lower.split(/[^\p{L}\p{N}]+/u).some((word) => word !== '' && word.startsWith(needle))) return NAME_TIER.word;
  return NAME_TIER.keyword;
}

/**
 * Whether the text **names** a pane or a page — the launch-intent half System Settings adds: a
 * pane's name exactly (`displays`, `bluetooth`, `network`, `login items`), or the whole title of a
 * page of more than one word (`display settings`, `screen recording`).
 *
 * Nothing less. About 750 page titles and 45 pane names start with, or hold, the ordinary words
 * people search their clips for — `address`, `account`, `date`, `link`, `login`, `share`, `user`,
 * `report`, `number` — and a one-word page is often one of them ("Name"). Counting those put System
 * Settings above Clips, so ↵ opened a pane for a search that was a paste (re-check UI #5,
 * `sections.test.ts`' corpus, measured on macOS 26.7.1). Where a name's start is meant — `disp`,
 * `blue` — a command already says so (Sleep Displays, Toggle Bluetooth), and the tier order then
 * puts the pane first.
 */
export function panesLookLikeALaunch(query: string, panes: readonly SettingsPaneRow[]): boolean {
  if (query.trim().length < 2) return false;
  return panes.some(
    (pane) => paneNameTier(pane) === NAME_TIER.exact && (pane.isPane || pane.title.trim().split(/[^\p{L}\p{N}]+/u).filter(Boolean).length > 1),
  );
}

/**
 * An application's tier, a half below its name's when it is a window another application keeps
 * (`actions/apps.rs`'s `WINDOW_ICON`): it then follows a pane its equal — Finder's Network window
 * after the Network pane — and still leads one it beats (Finder's AirDrop before "AirDrop &
 * Continuity"). An application proper keeps its place: Passwords, Siri, Time Machine.
 */
export function windowTier(tier: number, window: boolean): number {
  return window ? tier + 0.5 : tier;
}

/** The least the launch group's ordering reads of a section. */
export interface LaunchSection<R> {
  readonly id: string;
  readonly rows: readonly R[];
}

/**
 * Applications, Commands and System Settings, each placed by its first row's name tier — stable,
 * so a tie keeps the order given — with one exception: at the keyword tier, where the text names
 * neither row, a setting goes before a command.
 */
export function orderLaunchGroup<S extends LaunchSection<R>, R>(sections: readonly S[], tierOf: (section: S) => number): S[] {
  const keyed = sections.map((section, index) => {
    const tier = section.rows.length === 0 ? NAME_TIER.none : tierOf(section);
    const settingFirst = tier === NAME_TIER.keyword && section.id === 'sysPanes';
    const commandIndex = sections.findIndex((s) => s.id === 'commands');
    return { section, tier, at: settingFirst && commandIndex >= 0 && commandIndex < index ? commandIndex - 0.5 : index };
  });
  keyed.sort((a, b) => a.tier - b.tier || a.at - b.at);
  return keyed.map((entry) => entry.section);
}

/**
 * Why `@settings` shows no rows, or what its empty line says beside "search everything": switched
 * off, still being read, or nothing matched — with Dibs's own settings pointed to, since `>` is
 * where those are.
 */
export function settingsScopeNote(
  enabled: boolean,
  status: SettingsPanesStatus | null,
  ready: boolean,
  query: string,
  inside: string | null,
): string {
  if (!enabled) return 'System Settings are switched off in Settings › General';
  if (!ready && (status === null || !status.ready)) return 'Reading System Settings…';
  const typed = query.trim();
  const where = inside ?? PANES_TITLE;
  const lead = typed === '' ? `Nothing in ${where}` : `Nothing in ${where} for '${typed}'`;
  return `${lead} · Dibs's own settings: >`;
}

/** What ↵, → and ⌥⌫ do on a row, for the footer (`boards/hints.ts`' shape). */
export function paneRowHints(row: SettingsPaneRowItem): { readonly enter: string; readonly right: string | null; readonly remove: null } {
  return { enter: 'open', right: row.pane.isPane && row.pane.hasPages ? 'pages' : null, remove: null };
}
