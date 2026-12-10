/**
 * The Obsidian vault's calls into the core (`src-tauri/src/vault/commands.rs`).
 *
 * Every write names a **clip id**, never its text: Rust reads the clip, refuses a hidden one,
 * and writes. The webview never holds a clip's full text to send, so it cannot send the wrong
 * one, or a hidden one.
 */
import type { AppendTarget } from '@dibs/api/generated/AppendTarget';
import type { MigrationReport } from '@dibs/api/generated/MigrationReport';
import type { VaultHit } from '@dibs/api/generated/VaultHit';
import type { VaultStatus } from '@dibs/api/generated/VaultStatus';
import type { VaultTemplate } from '@dibs/api/generated/VaultTemplate';
import type { VaultWrite } from '@dibs/api/generated/VaultWrite';
import { invoke } from '../../ipc/client';

export type { AppendTarget, MigrationReport, VaultHit, VaultStatus, VaultTemplate, VaultWrite };

/** The event Rust emits whenever the vault's status changes. */
export const VAULT_CHANGED_EVENT = 'vault:changed';

export function vaultStatus(): Promise<VaultStatus> {
  return invoke<VaultStatus>('vault_status');
}

/** Notes matching `query`; the most recently edited for an empty one. */
export function vaultSearch(query: string, limit = 20): Promise<VaultHit[]> {
  return invoke<VaultHit[]>('vault_search', { query, limit }).then((hits) => hits ?? []);
}

/** Open a note in Obsidian (or, without Obsidian, the file). */
export function vaultOpen(path: string): Promise<void> {
  return invoke<void>('vault_open', { path });
}

/** Open the note an Ask citation names — `[[Folder/Note#Heading]]` or a bare title. */
export function vaultOpenLink(link: string): Promise<void> {
  return invoke<void>('vault_open_link', { link });
}

/** `[[Note]]` or `[Note](Note.md)`, as the vault's own settings write a link. */
export function vaultLink(path: string, heading?: string | null): Promise<string> {
  return invoke<string>('vault_link', { path, heading: heading ?? null });
}

export function vaultTemplates(): Promise<VaultTemplate[]> {
  return invoke<VaultTemplate[]>('vault_templates').then((t) => t ?? []);
}

/** Append a clip to the end of today's note or a chosen note. */
export function vaultAppendClip(
  clipId: string,
  target: AppendTarget,
  vaultRoot?: string | null,
): Promise<VaultWrite> {
  return invoke<VaultWrite>('vault_append_clip', { clipId, target, vaultRoot: vaultRoot ?? null });
}

/**
 * `vaultRoot`: the vault the sheet was opened on, so a write still lands there if the
 * configured vault changes while the sheet is up (Rust refuses a note outside it).
 */
export function vaultCreateFromClip(
  clipId: string,
  title: string,
  template: string | null,
  vaultRoot?: string | null,
): Promise<VaultWrite> {
  return invoke<VaultWrite>('vault_create_from_clip', { clipId, title, template, vaultRoot: vaultRoot ?? null });
}

/** The system's folder chooser; `null` when cancelled. */
export function vaultChooseFolder(): Promise<string | null> {
  return invoke<string | null>('vault_choose_folder').then((p) => p ?? null);
}

export function vaultRebuild(): Promise<VaultStatus> {
  return invoke<VaultStatus>('vault_rebuild');
}

export function vaultEraseIndex(): Promise<VaultStatus> {
  return invoke<VaultStatus>('vault_erase_index');
}

/** DIBS-118's copy of Dibs's notes into `<vault>/Dibs/`: a plan, or the copy itself. */
export function vaultNotesMigrate(apply: boolean): Promise<MigrationReport> {
  return invoke<MigrationReport>('vault_notes_migrate', { apply });
}

/** Whether a status means there are notes to search. */
export function vaultSearchable(status: VaultStatus | null): boolean {
  return status !== null && status.enabled && (status.state === 'ready' || status.state === 'indexing');
}

/** The first line of a clip, as a new note's title. */
export function titleFromText(text: string): string {
  const first = text.trim().split('\n')[0]?.trim() ?? '';
  const words = first.replace(/^#+\s*/, '').replace(/\s+/g, ' ');
  return words.length > 60 ? `${words.slice(0, 60).trimEnd()}…` : words;
}
