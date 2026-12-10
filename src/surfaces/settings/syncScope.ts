/**
 * Which settings can sync — Rust's rule (`src-tauri/src/sync/local.rs`), as Settings › Sync's
 * "Settings that sync" offers it.
 *
 * `sync.settings` stores setting keys. What syncs is decided in Rust (`Policy::syncs_setting`):
 * a key in `NEVER_SYNCED` never does, whatever the list says, and the ignored-apps list and its
 * allowlist switch travel as one pair, which syncs when either key is chosen. This module mirrors
 * the two constants that rule reads, so the checklist offers only what can sync and shows the pair
 * as one item; "Use the defaults" writes the schema's own default, which is
 * `local::DEFAULT_SYNCED_SETTINGS`. `syncScope.test.ts` reads `local.rs` and fails if the copies
 * here disagree with it.
 */
import type { SettingDef } from './schema';

/**
 * `local::NEVER_SYNCED`: settings that never sync. An entry ending in `.` is a prefix.
 * Keyboards, AI keys, the shell, Calendar and Reminders, Shortcuts, sync's own keys, the capture
 * pause, folders and paths, and launch at login belong to one Mac.
 */
export const NEVER_SYNCED: readonly string[] = [
  'hotkey.',
  'ai.',
  'shell.',
  'agenda.',
  'shortcuts.',
  'sync.',
  'clipboard.capturePaused',
  'vault.path',
  'launcher.searchPaths',
  'general.launchAtLogin',
];

/** `local::IGNORED_APPS` and `local::IGNORED_APPS_INVERTED`: one pair, which syncs whole. */
export const IGNORED_APPS_PAIR: readonly [string, string] = ['clipboard.ignoredApps', 'clipboard.ignoredAppsInverted'];

/** `local::never_synced`. */
export function neverSynced(key: string): boolean {
  return NEVER_SYNCED.some((entry) => (entry.endsWith('.') ? key.startsWith(entry) : key === entry));
}

/** One choice in the checklist: a setting, or the ignored-apps pair as one. */
export interface SyncChoice {
  /** The keys it stands for: one, or both halves of the pair. */
  readonly keys: readonly string[];
  /** The setting's own label (the pair's: the list's). */
  readonly label: string;
  /** For the pair: the switch that travels with the list, by its label. */
  readonly with: string | null;
  readonly section: string;
}

/**
 * Every setting that can sync, as choices: the schema less `NEVER_SYNCED`, with the pair as one
 * choice where the list is. A half of the pair the schema does not have is offered alone.
 */
export function syncChoices(defs: readonly SettingDef[]): SyncChoice[] {
  const [listKey, switchKey] = IGNORED_APPS_PAIR;
  const switchDef = defs.find((d) => d.key === switchKey);
  const listDef = defs.find((d) => d.key === listKey);
  const out: SyncChoice[] = [];
  for (const def of defs) {
    if (neverSynced(def.key)) continue;
    if (def.key === switchKey && listDef !== undefined) continue;
    if (def.key === listKey && switchDef !== undefined) {
      out.push({ keys: [listKey, switchKey], label: def.label, with: switchDef.label, section: def.section });
      continue;
    }
    out.push({ keys: [def.key], label: def.label, with: null, section: def.section });
  }
  return out;
}

/**
 * Whether a choice syncs, as Rust decides it from the stored list: the pair when either of its keys
 * is listed, any other setting when its key is.
 */
export function isChosen(choice: SyncChoice, stored: readonly string[]): boolean {
  return choice.keys.some((key) => stored.includes(key));
}

/**
 * The stored list with `choice` turned on or off. Every other entry stays as it was, in its place —
 * a key this build does not know, or one that never syncs, included: nothing here is dropped
 * unasked. On adds every key of the choice; off removes them all.
 */
export function withChoice(stored: readonly string[], choice: SyncChoice, on: boolean): string[] {
  const rest = stored.filter((key) => !choice.keys.includes(key));
  if (!on) return rest;
  return [...rest, ...choice.keys];
}

/**
 * Whether `stored` is the shipped list (`defaults`: the schema's default for `sync.settings`, which
 * is `local::DEFAULT_SYNCED_SETTINGS`), in any order.
 */
export function isDefault(stored: readonly string[], defaults: readonly string[]): boolean {
  const mine = new Set(stored);
  const shipped = new Set(defaults);
  return mine.size === shipped.size && [...shipped].every((key) => mine.has(key));
}
