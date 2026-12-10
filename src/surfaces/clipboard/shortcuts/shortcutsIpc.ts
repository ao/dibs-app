/**
 * Apple Shortcuts' calls into the core (`src-tauri/src/shortcuts/commands.rs`).
 *
 * Through `src/ipc/client`'s `invoke` and `src/ipc/channel`'s `openChannel`, never
 * `@tauri-apps/api` (`tests/architecture.rs`). Every refusal — Shortcuts off, a shortcut no longer
 * in the library, four already running — is Rust's own sentence, which the card shows.
 *
 * **Nothing here sends output back.** ↵ and ⌘C on the card name the run; Rust pastes or copies
 * what it kept for it.
 */
import type { ShortcutEvent } from '@dibs/api/generated/ShortcutEvent';
import type { ShortcutInput } from '@dibs/api/generated/ShortcutInput';
import type { ShortcutOutcome } from '@dibs/api/generated/ShortcutOutcome';
import type { ShortcutRow } from '@dibs/api/generated/ShortcutRow';
import type { ShortcutsStatus } from '@dibs/api/generated/ShortcutsStatus';
import type { ShortcutStarted } from '@dibs/api/generated/ShortcutStarted';
import { invoke } from '../../../ipc/client';
import { openChannel } from '../../../ipc/channel';

export type { ShortcutEvent, ShortcutInput, ShortcutOutcome, ShortcutRow, ShortcutsStatus, ShortcutStarted };

/** The library's state — and a new listing, off the keystroke path, when the last one is stale. */
export function shortcutsStatus(): Promise<ShortcutsStatus> {
  return invoke<ShortcutsStatus>('shortcuts_status');
}

/** The shortcuts `query` names: All's rule (`scoped` false) or `@shortcuts`'. Reads Rust's cache. */
export function searchShortcuts(query: string, scoped: boolean): Promise<ShortcutRow[]> {
  return invoke<ShortcutRow[]>('shortcuts_search', { query, scoped }).then((rows) => rows ?? []);
}

/** Run one; `onEvent` hears it end. */
export async function runShortcut(
  shortcutId: string,
  input: ShortcutInput,
  onEvent: (event: ShortcutEvent) => void,
): Promise<ShortcutStarted> {
  const channel = await openChannel<ShortcutEvent>(onEvent);
  return invoke<ShortcutStarted>('shortcuts_run', { request: { shortcutId, input }, onEvent: channel });
}

export function cancelShortcut(runId: string): Promise<void> {
  return invoke<void>('shortcuts_cancel', { runId });
}

/** ⌘. with no run on the card: Rust stops every shortcut running on a clip, and names them. */
export function stopShortcutVerbs(): Promise<string[]> {
  return invoke<string[]>('shortcuts_stop_verbs').then((names) => names ?? []);
}

/** ↵ on the card: Rust pastes the output it kept for `runId`. */
export function pasteShortcutOutput(runId: string): Promise<void> {
  return invoke<void>('shortcuts_paste', { runId });
}

/** ⌘C on the card: Rust copies the output it kept for `runId`. */
export function copyShortcutOutput(runId: string): Promise<void> {
  return invoke<void>('shortcuts_copy', { runId });
}

/** The input a row hands its shortcut: what followed its whole name in the field, or nothing. */
export function inputOf(row: ShortcutRow): ShortcutInput {
  return row.input === null || row.input.trim() === '' ? { kind: 'none' } : { kind: 'text', text: row.input };
}
