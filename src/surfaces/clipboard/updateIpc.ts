/**
 * The updater's four commands (`src-tauri/src/ipc/commands.rs`, "Updates").
 *
 * Same shape as `appIpc.ts`: everything goes through `src/ipc/client`'s `invoke`, never
 * `@tauri-apps/api`. Rust owns the whole updater — the plugin's own `check`/`install`
 * commands are not granted to the webview by any capability — so the webview can ask what
 * the state is and ask for the three things the user can do, and nothing else.
 */
import type { UpdateStatus } from '@dibs/api';
import { invoke } from '../../ipc/client';

/** What the updater knows right now. Rejects on a build with no updater (not macOS). */
export function updateStatus(): Promise<UpdateStatus> {
  return invoke<UpdateStatus>('update_status');
}

/**
 * Ask the server now. Resolves to the status afterwards, **including when the check
 * failed** — a failed check is a line in About, never a toast.
 */
export function checkForUpdates(): Promise<UpdateStatus> {
  return invoke<UpdateStatus>('check_for_updates');
}

/**
 * Download, verify, install and relaunch. On success the process exits and this never
 * resolves; on failure it rejects *and* the failure has already arrived as an
 * `update:status` event, which is what the banner renders — so callers need not show the
 * rejection a second time.
 */
export function installUpdate(): Promise<void> {
  return invoke<void>('install_update');
}

/** "Later": hide the banner for the version on offer until the next launch. */
export function dismissUpdate(): Promise<UpdateStatus> {
  return invoke<UpdateStatus>('dismiss_update');
}
