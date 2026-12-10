/**
 * The `!` scope's calls into the core (`src-tauri/src/shell/`, `ipc/commands.rs`'s `shell_*`).
 *
 * Through `src/ipc/client`'s `invoke` and `src/ipc/channel`'s `openChannel`, never
 * `@tauri-apps/api` (`tests/architecture.rs`). Every refusal — the shell off, a second ↵ owed,
 * four commands already running — comes back as Rust's own sentence, which the panel shows.
 */
import type {
  ShellArmed,
  ShellArmRequest,
  ShellCwd,
  ShellEnvInfo,
  ShellEvent,
  ShellExpansion,
  ShellHistoryEntry,
  ShellPart,
  ShellProvenance,
  ShellRunDetail,
  ShellRunRequest,
  ShellStarted,
  ShellSuggestion,
  ShellTerminalRequest,
  ShellVerdict,
} from '@dibs/api';
import { invoke } from '../../../ipc/client';
import { openChannel } from '../../../ipc/channel';

export function classifyCommand(command: string, provenance: ShellProvenance): Promise<ShellVerdict> {
  return invoke<ShellVerdict>('shell_classify', { command, provenance });
}

/**
 * The first ↵: the verdict for where the command really came from, what it would run that the field
 * does not show, and — when one ↵ is not enough — the token the second ↵ must carry.
 */
export function armCommand(request: ShellArmRequest): Promise<ShellArmed> {
  return invoke<ShellArmed>('shell_arm', { request });
}

/** Turn shell commands on — macOS asks first, in a dialog of its own. `false` when the user said no. */
export function enableShell(): Promise<boolean> {
  return invoke<boolean>('shell_enable');
}

/** Start a run; `onEvent` hears it start, print and end. */
export async function runCommand(request: ShellRunRequest, onEvent: (event: ShellEvent) => void): Promise<ShellStarted> {
  const channel = await openChannel<ShellEvent>(onEvent);
  return invoke<ShellStarted>('shell_run', { request, onEvent: channel });
}

export function killRun(runId: string): Promise<boolean> {
  return invoke<boolean>('shell_kill', { runId });
}

export function keepRunning(runId: string): Promise<boolean> {
  return invoke<boolean>('shell_keep_running', { runId });
}

export function shellHistory(query: string, limit = 50): Promise<ShellHistoryEntry[]> {
  return invoke<ShellHistoryEntry[]>('shell_history', { query, limit });
}

export function getRun(runId: string): Promise<ShellRunDetail | null> {
  return invoke<ShellRunDetail | null>('shell_get_run', { runId });
}

export function lastCommand(): Promise<string | null> {
  return invoke<string | null>('shell_last');
}

/** Pin, with where the command came from — a pinned paste is still a paste. */
export function pinCommand(command: string, pinned: boolean, provenance: ShellProvenance): Promise<void> {
  return invoke<void>('shell_pin', { command, pinned, provenance });
}

export function nameCommand(command: string, alias: string | null, provenance: ShellProvenance): Promise<void> {
  return invoke<void>('shell_alias', { command, alias, provenance });
}

export function deleteCommand(command: string): Promise<number> {
  return invoke<number>('shell_delete', { command });
}

export function refreshEnvironment(): Promise<ShellEnvInfo> {
  return invoke<ShellEnvInfo>('shell_env_refresh');
}

/** The folder chip, resolved; or, with `cd`, moved from `from`. */
export function shellCwd(cd: string | null = null, from: string | null = null): Promise<ShellCwd> {
  return invoke<ShellCwd>('shell_cwd', { cd, from });
}

export function expandCommand(command: string, query: string): Promise<ShellExpansion> {
  return invoke<ShellExpansion>('shell_expand', { command, query });
}

export function pasteOutput(runId: string): Promise<void> {
  return invoke<void>('shell_paste', { runId });
}

export function copyPart(runId: string, part: ShellPart): Promise<void> {
  return invoke<void>('shell_copy', { runId, part });
}

/** ⌘T, with the token its arming issued when it needed one. Resolves to the terminal's name. */
export function openInTerminal(request: ShellTerminalRequest): Promise<string> {
  return invoke<string>('shell_open_terminal', { request });
}

export function suggestions(query: string, limit = 8): Promise<ShellSuggestion[]> {
  return invoke<ShellSuggestion[]>('shell_suggestions', { query, limit });
}

export function askContext(runId: string): Promise<string> {
  return invoke<string>('shell_ask_context', { runId });
}

export interface RunsGivenClip {
  /** Every attributable run whose on-screen card may still hold stale output. */
  runIds: string[];
  /** The subset whose output has not already been removed by an earlier hide. */
  newlyMasked: number;
}

/**
 * The runs attributable to this clip — given it on stdin, in `{clipboard}`, or through a `|`.
 * The hide toast uses `newlyMasked`; shell cards use every `runId` after the hide.
 */
export async function runsGivenClip(clipId: string): Promise<RunsGivenClip> {
  return (await invoke<RunsGivenClip>('shell_runs_given_clip', { clipId })) ?? { runIds: [], newlyMasked: 0 };
}

/** A rejection's own words. */
export function reason(err: unknown): string {
  if (err instanceof Error) return err.message;
  if (typeof err === 'string') return err;
  return String(err);
}
