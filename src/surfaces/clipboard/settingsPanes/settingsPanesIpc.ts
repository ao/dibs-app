/**
 * System Settings' calls into the core (`src-tauri/src/settings_panes/commands.rs`).
 *
 * Through `src/ipc/client`'s `invoke`, never `@tauri-apps/api` (`tests/architecture.rs`).
 *
 * **Every call sends an opaque id and nothing else.** No URL, bundle id or path ever crosses from
 * here: Rust looks the id up in the catalogue it read itself and writes the
 * `x-apple.systempreferences:` link — for ↵ and for ⌘C alike (design §8).
 */
import type { SettingsPaneRow } from '@dibs/api/generated/SettingsPaneRow';
import type { SettingsPanesReply } from '@dibs/api/generated/SettingsPanesReply';
import type { SettingsPanesStatus } from '@dibs/api/generated/SettingsPanesStatus';
import { invoke } from '../../../ipc/client';
import { cachedPaneIcon, rememberPaneIcon } from './paneIconCache';

export { cachedPaneIcon } from './paneIconCache';

export type { SettingsPaneRow, SettingsPanesReply, SettingsPanesStatus };

/** Where things stand — and a catalogue build, off the keystroke path, when one is due. */
export function settingsPanesStatus(): Promise<SettingsPanesStatus> {
  return invoke<SettingsPanesStatus>('settings_panes_status');
}

/** The rows `query` names: All's (`scoped` false), `@settings`' (`scoped`), or inside `pane`. */
export function searchSettingsPanes(query: string, scoped: boolean, pane: string | null): Promise<SettingsPanesReply> {
  return invoke<SettingsPanesReply>('settings_panes_search', { query, scoped, pane }).then(
    (reply) => reply ?? { rows: [], ready: false },
  );
}

/** ↵: System Settings at the row — or, with `wholePane`, at the page's pane. */
export function openSettingsPane(id: string, wholePane = false): Promise<void> {
  return invoke<void>('settings_panes_open', { id, wholePane });
}

/** ⌘C: Rust puts the row's link on the clipboard. */
export function copySettingsPaneLink(id: string): Promise<void> {
  return invoke<void>('settings_panes_copy_link', { id });
}

/**
 * The pane's own icon as a `data:image/` URL, or `null` for the row's glyph — asked once per pane
 * for the life of the panel, as `launcherIpc.appIcon` asks once per application. Anything that is
 * not a `data:image/` URL is refused: it reaches an `<img src>`.
 */
export async function settingsPaneIcon(id: string): Promise<string | null> {
  const held = cachedPaneIcon(id);
  if (held !== undefined) return held;
  try {
    const url = await invoke<string | null>('settings_panes_icon', { id });
    const icon = typeof url === 'string' && url.startsWith('data:image/') ? url : null;
    rememberPaneIcon(id, icon);
    return icon;
  } catch (err) {
    console.debug('[settings panes] icon unavailable', err);
    rememberPaneIcon(id, null);
    return null;
  }
}
