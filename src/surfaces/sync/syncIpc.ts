/**
 * Sync's calls into the core (`src-tauri/src/sync/commands.rs`).
 *
 * The webview never holds the Nest's secret except in one place, on purpose: `syncRecoveryCode`,
 * which the Settings row calls only when the user presses "Show recovery code", because showing
 * it to the user is the point. It is never cached here, never logged, and never sent back except
 * as the text the user typed into "Join".
 */
import { invoke } from '../../ipc/client';
import type { SyncFolderCheck, SyncFolderChoice, SyncStatusView } from './types';

export function syncStatus(): Promise<SyncStatusView> {
  return invoke<SyncStatusView>('sync_status');
}

/** Turn sync on (a new Nest if this Mac has no key) or off (this Mac stops; nothing is erased). */
export function syncSetEnabled(enabled: boolean): Promise<SyncStatusView> {
  return invoke<SyncStatusView>('sync_set_enabled', { enabled });
}

/** The system's folder chooser; `null` when cancelled. */
export function syncChooseFolder(start?: string): Promise<string | null> {
  // `start`: the folder the window opens on — a cloud service's own, whose choosing is how macOS
  // lets Dibs use it (providers.md R35).
  return invoke<string | null>('sync_choose_folder', start === undefined ? {} : { start });
}

/** The cloud folders this Mac could sync through, by name, iCloud Drive first where it is on. */
export function syncFolderChoices(): Promise<SyncFolderChoice[]> {
  return invoke<SyncFolderChoice[]>('sync_folder_choices');
}

/** What syncing through `path` would do — or a rejection saying why it cannot. Makes nothing. */
export function syncCheckFolder(path: string): Promise<SyncFolderCheck> {
  return invoke<SyncFolderCheck>('sync_check_folder', { path });
}

/**
 * Use `path` as the Nest, or `null` for the default iCloud Drive folder. Rust validates it. Where
 * other Macs sync with this one Rust refuses until `confirmed`: Settings › Sync asks first.
 */
export function syncSetFolder(path: string | null, confirmed = false): Promise<SyncStatusView> {
  return invoke<SyncStatusView>('sync_set_folder', { path, confirmed });
}

/**
 * The recovery code, to show to the user who asked for it. On a Mac with no key yet this sets sync
 * up (the key is made only when asked for — the owner's ruling 1).
 */
export function syncRecoveryCode(): Promise<string> {
  return invoke<string>('sync_recovery_code');
}

/** The code on the clipboard as Dibs's own concealed write, which no clipboard history keeps. */
export function syncCopyRecoveryCode(): Promise<void> {
  return invoke<void>('sync_copy_recovery_code');
}

/** Whether this Mac holds a sync key, read now (Settings › Sync with sync off). */
export function syncCheckKey(): Promise<SyncStatusView> {
  return invoke<SyncStatusView>('sync_check_key');
}

/** "A Mac was lost…": retire the old code everywhere and start a new synced copy here. */
export function syncLostMac(): Promise<SyncStatusView> {
  return invoke<SyncStatusView>('sync_lost_mac');
}

/**
 * "Forget that Mac": the way out of the stop for a Mac whose files have all gone (`problem.kind ===
 * 'vanished'`), `device` being the id the problem names. This Mac syncs again and tells the others.
 */
export function syncForgetMac(device: string): Promise<SyncStatusView> {
  return invoke<SyncStatusView>('sync_forget_mac', { device });
}

/** "Start a new synced copy here": the way out when the folder holds a Nest this Mac cannot join. */
export function syncStartHere(): Promise<SyncStatusView> {
  return invoke<SyncStatusView>('sync_start_here');
}

/**
 * Join the Nest another Mac made, with its recovery code. Rejects with the reason a code is wrong —
 * including a code that opens nothing in the folder, before this Mac leaves its own sync.
 */
export function syncJoin(code: string, through = false, folder?: string): Promise<SyncStatusView> {
  // `through`: join in the cloud folder a first try named (`joinThroughName`); `folder`: the one
  // "Find it…" chose in macOS's window (FX-P2's P2).
  if (folder !== undefined) return invoke<SyncStatusView>('sync_join', { code, folder });
  return invoke<SyncStatusView>('sync_join', through ? { code, through } : { code });
}

/** Sync through the folder this Mac's key opens in: the one found ("Sync through Dropbox"), or
 * `path`, chosen in macOS's window ("Find it…"). */
export function syncFollowKey(path?: string): Promise<SyncStatusView> {
  return invoke<SyncStatusView>('sync_follow_key', path === undefined ? {} : { path });
}

/** Run a round now. */
export function syncNow(): Promise<SyncStatusView> {
  return invoke<SyncStatusView>('sync_now');
}

export function syncPause(paused: boolean): Promise<SyncStatusView> {
  return invoke<SyncStatusView>('sync_pause', { paused });
}

/**
 * "Erase synced data": retire the Nest for every Mac. Local history is untouched. Rejects, keeping
 * the key, when the folder cannot be reached.
 */
export function syncEraseSyncedData(): Promise<SyncStatusView> {
  return invoke<SyncStatusView>('sync_erase_synced_data');
}

/** "Try again" on an erase the other Macs were not told of. */
export function syncRetryErase(): Promise<SyncStatusView> {
  return invoke<SyncStatusView>('sync_retry_erase');
}

export function syncDismissNote(id: string): Promise<void> {
  return invoke<void>('sync_dismiss_note', { id });
}

/** "Remove the copy": what turning the backup off asks on a Mac alone (the orchestrator's ruling 6). */
export function syncRemoveCopy(): Promise<SyncStatusView> {
  return invoke<SyncStatusView>('sync_remove_copy');
}

/** About how many bytes of this Mac's history a join sends. */
export function syncUploadSize(): Promise<number> {
  return invoke<number>('sync_upload_size');
}

/** "OK" on a Mac that left this sync folder: the user meant it. */
export function syncDismissLeft(device: string): Promise<SyncStatusView> {
  return invoke<SyncStatusView>('sync_dismiss_left', { device });
}

/**
 * A move this Mac's copy in the folder was asked about (the re-check's #3): confirmed, and with
 * `removeCopy` its copy there is retired first, as "Remove the copy" does; without, it stays.
 */
export function syncMoveFolder(path: string | null, removeCopy: boolean): Promise<SyncStatusView> {
  return invoke<SyncStatusView>('sync_set_folder', { path, confirmed: true, removeCopy });
}
