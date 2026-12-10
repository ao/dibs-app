/**
 * Sync for `npm run dev:web`: one Mac and one other, synced through iCloud Drive, in memory.
 *
 * Mirrors `src-tauri/src/sync/commands.rs` in what the UI can see. A Mac with no key makes one when
 * its code is asked for; turning sync off stops this Mac and erases nothing; "Erase synced data"
 * retires the Nest and turns sync off; "A Mac was lost…" starts again under a new code; joining
 * checks the code's shape and refuses one with a mistake in it, the way the real parser's checksum
 * does. Every change emits `sync:status`, as a round does.
 *
 * Wired into `mock.ts` by one grouped `case` block (proposed with the integration commit), the
 * way `mockVault` and `mockShell` are.
 */
import type { SyncFolderChoice } from '@dibs/api/generated/SyncFolderChoice';
import type { SyncNote, SyncStatusView } from '../surfaces/sync/types';
import { emitMock } from './events';

const CODE = '7KQ2-M9XA-4RTD-P0WE-HN3C-ZB8F-V6JS';
/** The code "A Mac was lost…" starts the new synced copy with. */
export const NEW_MOCK_CODE = 'Q4MZ-8RXT-2KDA-W7PE-NC9H-3BZF-JV6S';
let code = CODE;
/** Every recovery code the mock has written to the clipboard, for tests. */
export const copiedCodes: string[] = [];

function seed(): SyncStatusView {
  return {
    enabled: true,
    state: 'synced',
    paused: null,
    problems: [],
    pending: 0,
    devices: [
      { deviceId: '3f2b1c0d-0000-8000-8000-000000000001', name: 'Studio', appVersion: '0.4.0', lastReadAt: '10:02', thisMac: true },
      { deviceId: 'aa11bb22-0000-8000-8000-000000000002', name: 'MacBook Air', appVersion: '0.4.0', lastReadAt: '09:58', thisMac: false },
    ],
    notes: [],
    keptHere: { hidden: 2 },
    lastRoundAt: '10:02',
    folder: '~/Library/Mobile Documents/com~apple~CloudDocs/Dibs Sync',
    folderIsICloud: true,
    keyStorage: 'thisMac',
    notice: null,
    noticeKind: null,
    hasKey: true,
    publishing: { allowed: true, reason: 'anotherMac', copyInFolder: false },
    provider: { kind: 'iCloudDrive', name: 'iCloud Drive', warning: null, pinHint: null, afterErase: 'iCloud Drive keeps deleted files in Recently Deleted for 30 days. To remove them now: iCloud.com › Drive › Recently Deleted › Delete All. Time Machine backups of your Macs may still hold copies.' },
    waitingFor: [],
    retirement: null,
  };
}

let status: SyncStatusView = seed();

/** The cloud folders the mock Mac has, as `sync_folder_choices` answers. */
const MOCK_CHOICES: SyncFolderChoice[] = [
  {
    path: '~/Library/Mobile Documents/com~apple~CloudDocs/Dibs Sync',
    isDefault: true,
    current: true,
    provider: { kind: 'iCloudDrive', name: 'iCloud Drive', warning: null, pinHint: null, afterErase: 'iCloud Drive keeps deleted files in Recently Deleted for 30 days. To remove them now: iCloud.com › Drive › Recently Deleted › Delete All. Time Machine backups of your Macs may still hold copies.' },
  },
  {
    path: '~/Library/CloudStorage/Dropbox/Dibs Sync',
    isDefault: false,
    current: false,
    provider: {
      kind: 'dropbox',
      name: 'Dropbox',
      warning: 'Dropbox Basic lets three devices sync, and each of your Macs counts toward that.',
      pinHint: null,
      afterErase: 'Dropbox keeps deleted files for 30 days (Basic, Plus, Family) or longer on other plans.',
    },
  },
];

/** The folders the mock Mac has: what `sync_check_folder` and `sync_set_folder` find there. */
const MOCK_FOLDERS = new Set([
  '~',
  '~/Library/Mobile Documents/com~apple~CloudDocs',
  '~/Library/CloudStorage',
  '~/Library/CloudStorage/Dropbox',
  '~/Dropbox',
  '~/Notes.nosync',
]);

/** Where Rust puts the sync folder for `path` (`SyncService::placed_folder`): a `Dibs Sync` inside
 * any folder not already named so. */
function placedFolder(path: string): string {
  return path.endsWith('/Dibs Sync') ? path : `${path}/Dibs Sync`;
}

/** Why Rust refuses `path` as the sync folder, in its words, or null — in its order: a full path
 * (`typed_folder`), `providers::refusal`, then a folder that is there, or a `Dibs Sync` not made
 * yet in one that is (`validate_folder`). */
function mockRefusal(path: string): string | null {
  if (!path.startsWith('~/') && !path.startsWith('/')) {
    return `“${path}” is not a full path to a folder. Choose the folder with Choose folder… instead.`;
  }
  const folder = placedFolder(path);
  const parts = folder.split('/');
  const parent = parts.slice(0, -1).join('/');
  if (path === '~/Library/CloudStorage' || parent === '~/Library/CloudStorage') {
    return "~/Library/CloudStorage holds each cloud service's own folder and nothing else: choose the folder of one of them, such as Dropbox or OneDrive, and Dibs makes its folder inside.";
  }
  const unsynced = parts.find((part) => part.endsWith('.nosync') || part.endsWith('.tmp'));
  if (unsynced !== undefined) {
    return `iCloud Drive and Box do not upload a folder whose name ends .nosync or .tmp, so “${unsynced}” cannot hold the sync folder.`;
  }
  const chosenParent = path.split('/').slice(0, -1).join('/');
  const there = MOCK_FOLDERS.has(path) || (path.endsWith('/Dibs Sync') && MOCK_FOLDERS.has(chosenParent));
  return there ? null : `“${path}” can't be the sync folder: that folder does not exist`;
}

/** What "Choose folder…" answers next (`setMockChosenFolder`); `null`: the window is cancelled. */
let chosenFolder: string | null = '~/Dropbox/Dibs Sync';

/** For tests: the folder the system's chooser hands back next, or `null` for Cancel. */
export function setMockChosenFolder(path: string | null): void {
  chosenFolder = path;
}

/** The cloud folder, by its provider's name, where the code a join types opens a synced copy
 * instead of this Mac's folder (`SyncService::found_elsewhere`); `null`: here. */
let joinElsewhere: string | null = null;

/** For tests: the code opens a synced copy in this provider's folder, not this Mac's. */
export function setMockJoinElsewhere(provider: string | null): void {
  joinElsewhere = provider;
}

/** Why "Try again" on an unsent erase is still refused, as Rust says it (`retry_erase`), or `null`. */
let stillUnsent: string | null = null;

/** For tests: Try again finds the erase still not sendable — the Keychain still refusing — or sends it. */
export function setMockStillUnsent(why: string | null): void {
  stillUnsent = why;
}

/** Whether macOS's folder window, opened on a folder, hands back the one the test chose instead
 * (`setMockChosenFolder`): a subfolder single-clicked there. */
let windowKeepsChoice = false;

/** For tests: the window opened on a folder hands back the chosen folder, not that one. */
export function setMockWindowKeepsChoice(keeps: boolean): void {
  windowKeepsChoice = keeps;
}

/** For tests: back to the seeded state. */
export function resetMockSync(): void {
  joinElsewhere = null;
  windowKeepsChoice = false;
  chosenFolder = '~/Dropbox/Dibs Sync';
  stillUnsent = null;
  status = seed();
  code = CODE;
  copiedCodes.length = 0;
}

/** For tests and the harness: a note, as if a round had produced it. */
export function addMockSyncNote(note: SyncNote): void {
  status = { ...status, notes: [...status.notes, note] };
  emitMock('sync:status', status);
}

/** Whether a Mac publishes, as Rust says it (`SyncService`'s `publishing`, the owner's ruling 1):
 * once another Mac is in its sync, or with the backup on. */
function publishingFor(devices: SyncStatusView['devices']): SyncStatusView['publishing'] {
  return devices.some((d) => !d.thisMac)
    ? { allowed: true, reason: 'anotherMac', copyInFolder: false }
    : { allowed: false, reason: 'oneMac', copyInFolder: false };
}

/** For tests and the harness: force a state. `publishing` follows the devices unless it is given. */
export function setMockSyncStatus(next: Partial<SyncStatusView>): void {
  const devices = next.devices ?? status.devices;
  status = { ...status, publishing: publishingFor(devices), ...next };
  emitMock('sync:status', status);
}

function changed(next: SyncStatusView): SyncStatusView {
  const turned = next.enabled !== status.enabled;
  status = next;
  emitMock('sync:status', status);
  // Rust says so when sync turns itself on or off (`SyncService::with_settings_changed`).
  if (turned) emitMock('settings:changed', { key: 'sync.enabled', value: status.enabled });
  return status;
}

/** Answer one sync command. Unknown commands throw, like the real dispatcher's default. */
export function mockSync<T>(cmd: string, args: Record<string, unknown>): T {
  switch (cmd) {
    case 'sync_status':
      return status as T;
    case 'sync_set_enabled': {
      const enabled = args.enabled === true;
      return changed({ ...status, enabled, state: enabled ? 'synced' : 'off', problems: [] }) as T;
    }
    case 'sync_choose_folder':
      // Opened on a folder (`start`), the window hands that one back unless it is cancelled.
      return (chosenFolder === null ? null : typeof args.start === 'string' && !windowKeepsChoice ? args.start : chosenFolder) as T;
    case 'sync_folder_choices':
      return MOCK_CHOICES.map((c) => ({ ...c, current: c.isDefault ? status.folderIsICloud : c.path === status.folder })) as T;
    case 'sync_check_folder': {
      // As Rust refuses one (`providers::refusal`), and says what will happen in one it accepts.
      const typed = String(args.path ?? '');
      const refused = mockRefusal(typed);
      if (refused !== null) throw new Error(refused);
      const path = placedFolder(typed);
      const provider = MOCK_CHOICES.find((c) => c.path === path)?.provider ?? {
        kind: 'thisMac',
        name: 'a folder on this Mac',
        warning: 'Nothing copies this folder to your other Macs unless you set up a sync app for it.',
        pinHint: null,
        afterErase: 'Files are deleted at once, but their (encrypted) data stays on the disk until it is overwritten.',
      };
      return {
        folder: path,
        provider,
        sentences: [
          `Dibs will make a folder “Dibs Sync” in ${provider.name} and sync your Macs through it.`,
          "Each file is written beside Dibs's own data on this disk, then moved into the folder whole with an exclusive rename — this disk has one, checked just now — so your other Macs never see half of one.",
          ...(provider.warning !== null ? [provider.warning] : []),
          ...(path.startsWith('~/Library/CloudStorage/')
            ? [`When you press Continue, a window opens on ${provider.name}’s folder: choose Use This Folder there, so macOS lets Dibs use it.`]
            : []),
        ],
      } as T;
    }
    case 'sync_set_folder': {
      const typed = typeof args.path === 'string' && args.path !== '' ? args.path : null;
      const refused = typed === null ? null : mockRefusal(typed);
      if (refused !== null) throw new Error(refused);
      const path = typed === null ? null : placedFolder(typed);
      // Rust asks first where other Macs sync with this one (`SyncService::move_folder`).
      if (status.devices.some((d) => !d.thisMac) && args.confirmed !== true && path !== status.folder) {
        throw new Error('Your other Macs sync with this one through its sync folder. To move it, choose Choose folder… in Settings › Sync, which says first what happens to them.');
      }
      // And alone with its copy in the folder (`SyncService::move_folder_with`, the re-check's #3).
      const copyHere = status.publishing.copyInFolder || (status.publishing.allowed && status.publishing.reason === 'backup');
      if (!status.devices.some((d) => !d.thisMac) && copyHere && args.confirmed !== true && path !== status.folder) {
        throw new Error("This Mac's encrypted copy is in its sync folder. To move it, choose Choose folder… in Settings › Sync, which asks first whether to remove that copy.");
      }
      if (args.removeCopy === true) {
        status = { ...status, hasKey: false, publishing: { allowed: false, reason: 'oneMac', copyInFolder: false } };
      }
      // Rust stores the folder itself, and says so (`SyncService::set_folder`).
      emitMock('settings:changed', { key: 'sync.folder', value: path ?? '' });
      return changed({
        ...status,
        folder: path ?? seed().folder,
        folderIsICloud: path === null,
      }) as T;
    }
    case 'sync_recovery_code':
      if (!status.hasKey && !status.enabled) throw new Error('Sync is off on this Mac. Turn it on to set it up and see its recovery code.');
      if (status.noticeKind === 'anotherMac') {
        throw new Error('This folder already has synced data from another Mac. To join it, type the recovery code shown in Settings › Sync on that Mac. If none of your Macs syncs here any more, or its code is lost, choose Start a new synced copy here.');
      }
      if (!status.hasKey) changed({ ...status, hasKey: true, notice: null, noticeKind: null, state: 'synced' });
      return code as T;
    case 'sync_copy_recovery_code':
      copiedCodes.push(code);
      return undefined as T;
    case 'sync_check_key':
      return changed({ ...status, hasKey: status.hasKey ?? true }) as T;
    case 'sync_start_here':
      return changed({ ...status, enabled: true, hasKey: true, notice: null, noticeKind: null, state: 'synced', devices: status.devices.filter((d) => d.thisMac) }) as T;
    case 'sync_lost_mac':
      if (!status.hasKey) throw new Error('This Mac has no sync key, so there is no synced copy to start again.');
      code = NEW_MOCK_CODE;
      return changed({ ...status, enabled: true, state: 'synced', devices: status.devices.filter((d) => d.thisMac), problems: [] }) as T;
    case 'sync_join': {
      const typed = String(args.code ?? '').replace(/[\s-]/g, '').toUpperCase();
      if (typed.length !== 28) throw new Error(`a recovery code is 28 letters and digits; that was ${typed.length}`);
      if (typed !== code.replace(/-/g, '')) throw new Error('that code has a mistake in it — check each group of four');
      // "Find it…": joined in the folder macOS's window chose (`SyncService::join_in_folder`).
      if (typeof args.folder === 'string') {
        const folder = placedFolder(args.folder);
        emitMock('settings:changed', { key: 'sync.folder', value: folder });
        return changed({ ...status, enabled: true, hasKey: true, notice: null, noticeKind: null, state: 'syncing', pending: 12, problems: [], folder, folderIsICloud: false }) as T;
      }
      if (joinElsewhere !== null) {
        const there = MOCK_CHOICES.find((c) => c.provider.name === joinElsewhere);
        if (there === undefined) {
          throw new Error(
            'That code opens nothing in iCloud Drive › Dibs Sync, so this Mac was left as it was. If your other Mac syncs through another folder — Dropbox, OneDrive, a shared folder — choose Find it… and choose that folder.',
          );
        }
        // As `SyncService::join_in` says it, and moves only when asked.
        if (args.through !== true) {
          throw new Error(
            `That code opens nothing in ${status.provider?.name ?? 'iCloud Drive'}, but your other Mac syncs through ${joinElsewhere}: it opens its synced copy there. To sync through ${joinElsewhere} on this Mac too, choose Join through ${joinElsewhere}.`,
          );
        }
        emitMock('settings:changed', { key: 'sync.folder', value: there.path });
        // A join starts sync, which clears the notice (`SyncService::start`).
        return changed({ ...status, enabled: true, hasKey: true, notice: null, noticeKind: null, state: 'syncing', pending: 12, problems: [], folder: there.path, folderIsICloud: false, provider: there.provider }) as T;
      }
      return changed({ ...status, enabled: true, state: 'syncing', pending: 12, problems: [] }) as T;
    }
    case 'sync_follow_key': {
      // `SyncService::follow_key`: the folder found (Dropbox, in the mock), or the one chosen.
      const there = typeof args.path === 'string' ? placedFolder(args.path) : MOCK_CHOICES.find((c) => c.provider.kind === 'dropbox')?.path ?? null;
      if (there === null) throw new Error('If your other Mac syncs through another folder — Dropbox, OneDrive, a shared folder — choose Find it… and choose that folder.');
      emitMock('settings:changed', { key: 'sync.folder', value: there });
      return changed({ ...status, notice: null, noticeKind: null, state: 'syncing', folder: there, folderIsICloud: false }) as T;
    }
    case 'sync_now':
      return changed({ ...status, state: status.enabled ? 'synced' : 'off', pending: 0 }) as T;
    case 'sync_pause': {
      const paused = args.paused === true;
      return changed({ ...status, state: paused ? 'paused' : 'synced', paused: paused ? { reason: 'user' } : null }) as T;
    }
    case 'sync_erase_synced_data':
      if (!status.hasKey) throw new Error('This Mac has no sync key, so there is no synced copy of its own to erase.');
      return changed({ ...status, enabled: false, state: 'off', devices: [], pending: 0, problems: [], hasKey: false }) as T;
    case 'sync_forget_mac': {
      const device = String(args.device ?? '');
      if (!status.problems.some((p) => p.kind === 'vanished' && p.device === device)) {
        throw new Error("Dibs is not waiting for that Mac's files, so there is nothing to forget.");
      }
      const problems = status.problems.filter((p) => !(p.kind === 'vanished' && p.device === device));
      return changed({ ...status, problems, state: problems.length === 0 ? 'synced' : status.state }) as T;
    }
    case 'sync_retry_erase':
      // As `SyncService::retry_erase`: with sync off it is kept, and said (the re-check's #13).
      if (!status.enabled && status.problems.some((p) => p.kind === 'eraseNotSent')) {
        throw new Error('Sync is off on this Mac. Turn it on, and the erase is sent to your other Macs then.');
      }
      // As `SyncService::retry_erase`: still not sendable, it is kept, and the refusal says why.
      if (stillUnsent !== null && status.problems.some((p) => p.kind === 'eraseNotSent')) {
        const problems = status.problems.map((p) => (p.kind === 'eraseNotSent' ? { ...p, why: stillUnsent as string } : p));
        changed({ ...status, problems });
        throw new Error(`Still not sent: ${stillUnsent}.`);
      }
      return changed({ ...status, state: status.enabled ? 'synced' : 'off', problems: status.problems.filter((p) => p.kind !== 'eraseNotSent') }) as T;
    case 'sync_dismiss_note': {
      const id = String(args.id ?? '');
      status = { ...status, notes: status.notes.filter((n) => n.id !== id) };
      return undefined as T;
    }
    case 'sync_remove_copy':
      // As `SyncService::remove_copy`: the copy retired, the key forgotten, sync stays on and Ready.
      if (status.devices.some((d) => !d.thisMac)) {
        throw new Error('Another of your Macs syncs with this one through the folder, so the copy there is theirs too. To remove it from every Mac, choose Erase synced data.');
      }
      return changed({
        ...status,
        state: 'off',
        hasKey: false,
        devices: [],
        notice: 'Sync is ready. Nothing from your history leaves this Mac until it syncs with another of your Macs, or you keep a copy in the sync folder.',
        noticeKind: 'ready',
        publishing: { allowed: false, reason: 'oneMac', copyInFolder: false },
      }) as T;
    case 'sync_upload_size':
      return 1_234_000_000 as T;
    case 'sync_dismiss_left': {
      const device = String(args.device ?? '');
      const problems = status.problems.filter((p) => !(p.kind === 'leftFolder' && p.device === device));
      return changed({ ...status, problems, state: problems.length === 0 && status.enabled ? 'synced' : status.state }) as T;
    }
    default:
      throw new Error(`mockSync: unhandled command '${cmd}'`);
  }
}
