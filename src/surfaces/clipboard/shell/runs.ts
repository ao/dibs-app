/**
 * The runs started this session, as the panel holds them — a pure reducer over `ShellEvent`s.
 *
 * Rust sends each stream's first 128 KB in full and, past that, the latest 16 KB four times a
 * second (`shell::run`), so what is held here is bounded however much a command prints. The
 * whole output — up to Rust's 1 MB — is one `shell_get_run` away ("Show all").
 */
import type { ShellCwd, ShellEvent, ShellExit, ShellExitEvent, ShellProvenance, ShellVerdict } from '@dibs/api';

/**
 * `commands.db`'s `stdin_kind` for input Ask refuses: known private input (`privateClip`,
 * `privateRun`) or legacy input whose exact source cannot be told (`clip`, `run`). Rust refuses ⌘↵
 * on all four, so the panel does not advertise a control that can only fail (AGENTS.md §1.1).
 */
const REFUSED_BY_AI_STDIN: readonly string[] = ['privateClip', 'privateRun', 'clip', 'run'];

/** Whether a recorded run's `stdinKind` says Ask refuses what it was given. */
export function stdinKeptFromAi(stdinKind: string | null | undefined): boolean {
  return stdinKind != null && REFUSED_BY_AI_STDIN.includes(stdinKind.split(',')[0] ?? '');
}

/**
 * `shell::store::HIDDEN_OUTPUT`, word for word: what a run keeps in place of its output once a clip
 * it was given is hidden (`shell::forget_output_given`, owner decision 2026-11-05).
 */
export const HIDDEN_OUTPUT = 'This run was given a clip you have since hidden, so Dibs no longer keeps what it printed.';

export interface StdinSource {
  readonly kind: 'clip' | 'run';
  readonly id: string;
  /** What the chip says: a clip's name, or the command whose output it is. */
  readonly label: string;
}

export interface LiveRun {
  readonly runId: string;
  readonly command: string;
  readonly cwd: ShellCwd;
  readonly startedAt: number;
  readonly verdict: ShellVerdict;
  readonly stdin: StdinSource | null;
  readonly parentRunId: string | null;
  readonly stdout: string;
  readonly stderr: string;
  /** Set once a stream passed its live head: its latest end, replacing the last one. */
  readonly stdoutTail: { readonly text: string; readonly total: number } | null;
  readonly stderrTail: { readonly text: string; readonly total: number } | null;
  readonly exit: ShellExitEvent | null;
  /** It could not be started after all. */
  readonly failed: string | null;
  /** Where its text came from — what a re-run or an edit of it keeps. */
  readonly provenance: ShellProvenance;
  /** Given something Ask never reads (`ShellStarted.keptFromAi`): ⌘↵ is not offered on it. */
  readonly keptFromAi: boolean;
  /**
   * The shell exited and left a background job running in its process group: still running, until
   * the job ends or ⌃C stops it (`shell::run`). How the shell itself ended.
   */
  readonly background: { readonly code: number | null; readonly signal: number | null } | null;
  /**
   * A clip it was given has been hidden since ({@link hideRuns}): what it printed is gone, here and
   * in Rust, and nothing more it prints is shown.
   */
  readonly hidden: boolean;
}

export interface RunMeta {
  readonly stdin: StdinSource | null;
  readonly parentRunId: string | null;
  readonly provenance: ShellProvenance;
}

/** Newest first. */
export type Runs = readonly LiveRun[];

/** Runs kept in the panel, newest first; older ones are still in the history. */
export const SESSION_RUNS = 12;

export function applyEvent(runs: Runs, event: ShellEvent, meta: RunMeta): Runs {
  switch (event.kind) {
    case 'started': {
      if (runs.some((r) => r.runId === event.runId)) return runs;
      const run: LiveRun = {
        runId: event.runId,
        command: event.command,
        cwd: event.cwd,
        startedAt: event.startedAt,
        verdict: event.verdict,
        stdin: meta.stdin,
        parentRunId: meta.parentRunId,
        stdout: '',
        stderr: '',
        stdoutTail: null,
        stderrTail: null,
        exit: null,
        failed: null,
        provenance: meta.provenance,
        keptFromAi: event.keptFromAi,
        background: null,
        hidden: false,
      };
      return [run, ...runs].slice(0, SESSION_RUNS);
    }
    case 'background':
      return update(runs, event.runId, (r) => ({ ...r, background: { code: event.code, signal: event.signal } }));
    // A hidden run's output stays gone: Rust stops sending it, and what was already on its way is dropped.
    case 'output':
      return update(runs, event.runId, (r) =>
        r.hidden ? r : event.stream === 'stdout' ? { ...r, stdout: r.stdout + event.text } : { ...r, stderr: r.stderr + event.text },
      );
    case 'tail':
      return update(runs, event.runId, (r) =>
        r.hidden
          ? r
          : event.stream === 'stdout'
            ? { ...r, stdoutTail: { text: event.text, total: event.total } }
            : { ...r, stderrTail: { text: event.text, total: event.total } },
      );
    case 'exit':
      return update(runs, event.runId, (r) => ({ ...r, exit: event }));
    case 'failed':
      return update(runs, event.runId, (r) => ({ ...r, failed: event.message }));
  }
}

function update(runs: Runs, runId: string, change: (run: LiveRun) => LiveRun): Runs {
  let changed = false;
  const next = runs.map((r) => {
    if (r.runId !== runId) return r;
    changed = true;
    return change(r);
  });
  return changed ? next : runs;
}

/**
 * A clip hidden while its runs are on screen: `given` is Rust's list of the runs it was given to
 * (`shell_runs_given_clip` — on stdin, in `{clipboard}`, through a `|`), and a run piped it here is
 * one too. Each keeps none of what it printed, is not asked about, and stops showing more; a run
 * whose chip named the clip loses the name, which may be the clip's first words.
 */
export function hideRuns(runs: Runs, clipId: string, given: ReadonlySet<string>): Runs {
  let changed = false;
  const next = runs.map((r) => {
    const piped = r.stdin?.kind === 'clip' && r.stdin.id === clipId;
    if (!piped && !given.has(r.runId)) return r;
    changed = true;
    return {
      ...r,
      stdin: piped && r.stdin !== null ? { ...r.stdin, label: '' } : r.stdin,
      stdout: '',
      stderr: '',
      stdoutTail: null,
      stderrTail: null,
      keptFromAi: true,
      hidden: true,
    };
  });
  return changed ? next : runs;
}

export function isRunning(run: LiveRun): boolean {
  return run.exit === null && run.failed === null;
}

/**
 * One stream as the pane draws it: the live head, and — once that was spent — the latest tail with
 * a line saying how much is not shown. Each line keeps only what follows its last carriage return,
 * which is what a terminal would be showing.
 */
export function streamText(head: string, tail: { text: string; total: number } | null): string {
  if (tail === null) return collapseLines(head);
  const shownHead = head.length;
  const missing = Math.max(0, tail.total - shownHead - tail.text.length);
  if (missing === 0) return collapseLines(head + tail.text);
  return `${collapseLines(head)}\n… ${formatBytes(missing)} not shown …\n${collapseLines(tail.text)}`;
}

/** Each line, only what follows its last `\r` — a progress bar's last redraw. */
export function collapseLines(text: string): string {
  if (!text.includes('\r')) return text;
  return text
    .split('\n')
    .map((line) => {
      const trimmed = line.endsWith('\r') ? line.slice(0, -1) : line;
      const at = trimmed.lastIndexOf('\r');
      return at < 0 ? trimmed : trimmed.slice(at + 1);
    })
    .join('\n');
}

export function formatBytes(n: number): string {
  if (n >= 1e9) return `${(n / 1e9).toFixed(1)} GB`;
  if (n >= 1e6) return `${(n / 1e6).toFixed(1)} MB`;
  if (n >= 1e3) return `${Math.round(n / 1e3)} KB`;
  return n === 1 ? '1 byte' : `${n} bytes`;
}

/** `1.2s`, `45s`, `2m 05s`, `130ms` — how long a run took. */
export function formatDuration(ms: number): string {
  if (ms < 1000) return `${Math.max(0, Math.round(ms))}ms`;
  const s = ms / 1000;
  if (s < 10) return `${s.toFixed(1)}s`;
  if (s < 60) return `${Math.round(s)}s`;
  const m = Math.floor(s / 60);
  return `${m}m ${String(Math.round(s % 60)).padStart(2, '0')}s`;
}

export type ExitBadge = 'ok' | 'failed' | 'stopped' | 'timedOut';

/** ✓, ✗, or why it stopped. */
export function exitBadge(exit: ShellExit): ExitBadge {
  if (exit.timedOut) return 'timedOut';
  if (exit.killed) return 'stopped';
  return exit.code === 0 ? 'ok' : 'failed';
}

export function exitLabel(exit: ShellExit): string {
  switch (exitBadge(exit)) {
    case 'ok':
      return '✓';
    case 'timedOut':
      return '✗ timed out';
    case 'stopped':
      return '✗ stopped';
    case 'failed':
      return exit.code !== null ? `✗ ${exit.code}` : `✗ signal ${exit.signal ?? '?'}`;
  }
}

/** `5m`, `3h`, `2d` ago. */
export function age(at: number, now: number): string {
  const s = Math.max(0, Math.round((now - at) / 1000));
  if (s < 60) return 'now';
  const m = Math.round(s / 60);
  if (m < 60) return `${m}m`;
  const h = Math.round(m / 60);
  if (h < 48) return `${h}h`;
  return `${Math.round(h / 24)}d`;
}

/** The last part of a folder's path — the history row's short "where": `dibs` for `~/src/dibs`. */
export function folderName(path: string): string {
  const parts = path.split('/').filter(Boolean);
  return parts.length === 0 ? '/' : parts[parts.length - 1] ?? '/';
}
