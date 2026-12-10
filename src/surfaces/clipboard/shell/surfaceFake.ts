/**
 * The clipboard surface's test double (`../testing.ts`) with the `shell_*` commands added — so a
 * test can type `!` into the real field and drive a run's events by hand.
 *
 * Everything but `invoke` is `testing.ts`'s own (a local export shadows the star re-export).
 * The classifier is the browser harness's (`src/ipc/mockShell.ts`'s `mockClassify`), which refuses
 * what Rust refuses for the cases these tests use; `shell_run` refuses a run that owed a second ↵
 * unless it carries the token `shell_arm` issued for exactly that command, folder, stdin and
 * arguments — as `Shell::start` does — so a test cannot pass by the UI skipping it.
 */
import type {
  FileHit,
  ShellArmed,
  ShellArmRequest,
  ShellEvent,
  ShellHistoryEntry,
  ShellProvenance,
  ShellRunDetail,
  ShellRunRequest,
  ShellStarted,
  ShellStdin,
  ShellTerminalRequest,
  ShellUnseen,
} from '@dibs/api';
import { RUN_KEPT_FROM_AI, RUN_UNKNOWN_INPUT, mockClassify } from '../../../ipc/mockShell';
import { uncertainInMock } from '../../../ipc/mockPrivacy';
import type { MockChannel } from '../../../ipc/channel';
import { stdinKeptFromAi } from './runs';
import { fake, invoke as baseInvoke } from '../testing';

export * from '../testing';

export interface ShellFakeRun {
  readonly request: ShellRunRequest;
  readonly started: ShellStarted;
  readonly channel: MockChannel<ShellEvent>;
}

export const shellFake = {
  runs: [] as ShellFakeRun[],
  history: [] as ShellHistoryEntry[],
  last: null as string | null,
  pasted: [] as string[],
  copied: [] as { runId: string; part: string }[],
  killed: [] as string[],
  terminal: [] as { command: string; cwd: string | null; token: string | null }[],
  /** One-shot tokens `shell_arm` issued, and what each was for. */
  armed: new Map<string, string>(),
  /** One-use tokens `shell_expand` issued for exact argument vectors. */
  expansions: new Map<string, string>(),
  /** What a clip piped in holds, for the "not in the field" panel. */
  stdinText: 'echo from-the-clip',
  /** The native enable dialog's answer. */
  enableAnswer: true,
  /** What `files_search` finds: every file whose path starts with the query, `~` as `/Users/me`. */
  files: [] as FileHit[],
  opened: [] as { path: string; reveal: boolean }[],
  /** `shell_runs_given_clip`'s attributable run ids by clip; this fake has no pre-hidden output. */
  givenClip: {} as Record<string, string[]>,
  /** `shell_get_run`'s answers by run id: what Rust holds of each. */
  details: {} as Record<string, ShellRunDetail>,
  sequence: 0,
};

export function resetShellFake(): void {
  shellFake.runs = [];
  shellFake.history = [];
  shellFake.last = null;
  shellFake.pasted = [];
  shellFake.copied = [];
  shellFake.killed = [];
  shellFake.terminal = [];
  shellFake.armed = new Map();
  shellFake.expansions = new Map();
  shellFake.stdinText = 'echo from-the-clip';
  shellFake.enableAnswer = true;
  shellFake.files = [];
  shellFake.opened = [];
  shellFake.givenClip = {};
  shellFake.details = {};
  shellFake.sequence = 0;
}

/**
 * `Shell::start`'s `private_input`, for what this fake can know: a clip piped in that is gone,
 * hidden, or one Ask never reads (`uncertainInMock`), or a run that was given one — so a test of the
 * run menu sees what Rust would tell the panel (AGENTS.md §1.5).
 */
function keptFromAi(stdin: ShellStdin): boolean {
  if (stdin.kind === 'clip') {
    const { clipId } = stdin;
    const clip = fake.clips.find((c) => c.id === clipId);
    return clip === undefined || (clip.meta as { secret?: unknown } | null)?.secret === true || uncertainInMock(clip);
  }
  if (stdin.kind === 'run') {
    const { runId } = stdin;
    const live = shellFake.runs.find((r) => r.started.runId === runId);
    if (live) return live.started.keptFromAi;
    return stdinKeptFromAi(shellFake.history.find((e) => e.lastRun?.id === runId)?.lastRun?.stdinKind);
  }
  return false;
}

function unknownInput(runId: string, depth = 16): boolean {
  const live = shellFake.runs.find((run) => run.started.runId === runId);
  const liveKind = live?.request.stdin.kind === 'clip'
    ? `clip:${live.request.stdin.clipId}`
    : live?.request.stdin.kind === 'run'
      ? `run:${live.request.stdin.runId}`
      : null;
  const kind = liveKind ?? shellFake.history.find((entry) => entry.lastRun?.id === runId)?.lastRun?.stdinKind ?? null;
  if (kind === 'clip' || kind === 'run') return true;
  if (kind === null) return false;
  return kind.split(',').some((token) => {
    if (token.startsWith('clip:')) return !fake.clips.some((clip) => clip.id === token.slice('clip:'.length));
    if (!token.startsWith('run:')) return false;
    const parent = token.slice('run:'.length);
    const known = shellFake.runs.some((run) => run.started.runId === parent)
      || shellFake.history.some((entry) => entry.lastRun?.id === parent);
    return depth === 0 || !known || unknownInput(parent, depth - 1);
  });
}

/** Send a run more of its life: output, then an exit. */
export function emitRun(index: number, event: ShellEvent): void {
  shellFake.runs[index]?.channel.onmessage(event);
}

const OFF = 'Shell commands are off. Turn them on in Settings › Shell.';

const FOREIGN: readonly ShellProvenance[] = ['paste', 'clip', 'ai'];

/** Tokens issued — counted apart from runs, so run ids stay `run-1`, `run-2`… */
let tokens = 0;

function stdinKey(stdin: ShellStdin): string {
  return stdin.kind === 'none' ? 'none' : stdin.kind === 'clip' ? `clip:${stdin.clipId}` : `run:${stdin.runId}`;
}

function boundKey(command: string, cwd: string | null, stdin: ShellStdin, args: readonly string[], terminal: boolean): string {
  return JSON.stringify([command.trim(), cwd ?? '/Users/me', stdinKey(stdin), args, terminal]);
}

function effective(command: string, requested: ShellProvenance): ShellProvenance {
  if (FOREIGN.includes(requested)) return requested;
  const stored = shellFake.history.find((h) => h.command === command.trim())?.provenance;
  return stored !== undefined && FOREIGN.includes(stored) ? stored : requested;
}

function checkExpansion(token: string | null | undefined, args: readonly string[], consume: boolean): void {
  if (!token && args.length === 0) return;
  const found = token ? shellFake.expansions.get(token) : undefined;
  if (found === undefined || !token) throw new Error('The filled values are no longer available — press ↵ again to fill and review them.');
  if (found !== JSON.stringify(args)) throw new Error('What this command would run has changed since you read it — read it again, then press ↵.');
  if (consume) shellFake.expansions.delete(token);
}

/** `Shell::arm`'s judgement for these tests: the mock classifier, plus code piped into a shell. */
function arm(request: ShellArmRequest): ShellArmed {
  checkExpansion(request.expansionToken, request.args, false);
  const provenance = effective(request.command, request.provenance);
  let verdict = mockClassify(request.command, provenance);
  const unseen: ShellUnseen[] = [];
  const piped = request.stdin.kind !== 'none';
  if (piped && /^(sh|bash|zsh|python3?|xargs)\b/.test(request.command.trim())) {
    // Read by a shell: the text is code the field does not show — and not interactive.
    unseen.push({ source: request.stdin.kind === 'run' ? 'run' : 'clip', label: 'stdin', text: shellFake.stdinText, bytes: shellFake.stdinText.length, lines: 1 });
    verdict = { ...verdict, interactive: null, risk: 'opaque', needsConfirmation: true, reasons: ['runs the text piped into it as code — shown in full above', ...verdict.reasons] };
  }
  request.args.forEach((text, i) => unseen.push({ source: 'argument', label: `$${i + 1}`, text, bytes: text.length, lines: 1 }));
  const terminal = request.terminal || verdict.interactive !== null;
  if (terminal && !request.terminal && (piped || request.args.length > 0)) throw new Error(`${verdict.interactive} needs a terminal — ⌘T opens it there.`);
  let token: string | null = null;
  if (verdict.needsConfirmation) {
    tokens += 1;
    token = `token-${tokens}`;
    shellFake.armed.set(
      token,
      boundKey(request.command, request.cwd, terminal ? { kind: 'none' } : request.stdin, terminal ? [] : request.args, terminal),
    );
  }
  return { token, verdict, provenance, unseen, terminal };
}

function redeem(token: string | null, key: string): void {
  const found = token === null ? undefined : shellFake.armed.get(token);
  if (found === undefined || token === null) throw new Error('This command needs a second ↵ — read it first.');
  shellFake.armed.delete(token);
  if (found !== key) throw new Error('What this command would run has changed since you read it — read it again, then press ↵.');
}

export async function invoke<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  if (cmd === 'files_search') {
    fake.calls.push({ cmd, args });
    const query = String(args.query ?? '').replace(/^~/, '/Users/me');
    return shellFake.files.filter((f) => f.path.startsWith(query)) as T;
  }
  if (cmd === 'files_open') {
    fake.calls.push({ cmd, args });
    shellFake.opened.push({ path: String(args.path), reveal: Boolean(args.reveal) });
    // As `Files::open`: what would run code is revealed, even on ↵.
    return (Boolean(args.reveal) || shellFake.files.some((f) => f.path === args.path && f.reveals)) as T;
  }
  if (cmd === 'set_setting' && args.key === 'shell.enabled' && args.value === true && fake.settings['shell.enabled'] !== true) {
    fake.calls.push({ cmd, args });
    throw new Error("Shell commands are turned on in a dialog of macOS's own — use the switch in Settings › Shell, or ! in the panel.");
  }
  if (!cmd.startsWith('shell_')) return baseInvoke<T>(cmd, args);
  fake.calls.push({ cmd, args });
  const on = fake.settings['shell.enabled'] === true;
  if (cmd === 'shell_enable') {
    if (on) return true as T;
    if (!shellFake.enableAnswer) return false as T;
    fake.settings['shell.enabled'] = true;
    return true as T;
  }
  if (cmd === 'shell_classify') {
    return mockClassify(String(args.command ?? ''), (args.provenance as never) ?? 'typed') as T;
  }
  // With the shell off too, as Rust answers: `commands.db` outlives the switch.
  if (cmd === 'shell_runs_given_clip') {
    const runIds = [...(shellFake.givenClip[String(args.clipId)] ?? [])];
    return { runIds, newlyMasked: runIds.length } as T;
  }
  if (!on) throw new Error(OFF);
  switch (cmd) {
    case 'shell_arm':
      return arm(args.request as ShellArmRequest) as T;
    case 'shell_run': {
      const request = args.request as ShellRunRequest;
      const judged = arm({ ...request, terminal: false });
      // `arm` issued a token for the judgement; a run spends the one it was handed instead.
      if (judged.token !== null) shellFake.armed.delete(judged.token);
      const verdict = judged.verdict;
      if (verdict.interactive !== null) throw new Error(`${verdict.interactive} needs a terminal — ⌘T opens it there.`);
      if (verdict.needsConfirmation) redeem(request.token, boundKey(request.command, request.cwd, request.stdin, request.args, false));
      checkExpansion(request.expansionToken, request.args, true);
      shellFake.sequence += 1;
      const started: ShellStarted = {
        runId: `run-${shellFake.sequence}`,
        command: request.command,
        cwd: { path: request.cwd ?? '/Users/me', display: '~', origin: 'chosen' },
        startedAt: Date.now(),
        verdict,
        keptFromAi: keptFromAi(request.stdin),
      };
      const channel = args.onEvent as MockChannel<ShellEvent>;
      shellFake.runs.push({ request, started, channel });
      // As Rust does: the start goes down the channel before the call returns.
      channel.onmessage({ kind: 'started', ...started });
      return started as T;
    }
    case 'shell_history':
      return shellFake.history as T;
    case 'shell_suggestions':
      return [] as T;
    case 'shell_cwd':
      return { path: '/Users/me', display: '~', origin: 'home' } as T;
    case 'shell_last':
      return shellFake.last as T;
    case 'shell_paste':
      shellFake.pasted.push(String(args.runId));
      return undefined as T;
    case 'shell_copy':
      shellFake.copied.push({ runId: String(args.runId), part: String(args.part) });
      return undefined as T;
    case 'shell_kill':
      shellFake.killed.push(String(args.runId));
      return true as T;
    case 'shell_open_terminal': {
      const request = args.request as ShellTerminalRequest;
      const verdict = mockClassify(request.command, effective(request.command, request.provenance));
      if (verdict.multiline) throw new Error("A command of more than one line can't go to a terminal.");
      if (verdict.needsConfirmation) redeem(request.token, boundKey(request.command, request.cwd, { kind: 'none' }, [], true));
      shellFake.terminal.push({ command: request.command, cwd: request.cwd, token: request.token });
      return 'iTerm2' as T;
    }
    case 'shell_get_run':
      return (shellFake.details[String(args.runId)] ?? null) as T;
    case 'shell_expand': {
      // As Rust does: each placeholder becomes a reference to an argument, never the text itself.
      const command = String(args.command);
      // No app is in front here, so nothing is selected — what Rust says then.
      if (command.includes('{selection}')) throw new Error('Nothing is selected in the app behind Dibs.');
      const takes = command.includes('{query}');
      const values = takes ? [String(args.query ?? '')] : [];
      tokens += 1;
      const token = `expansion-${tokens}`;
      shellFake.expansions.set(token, JSON.stringify(values));
      return {
        token,
        command: command.split('{query}').join('"${1}"'),
        args: values,
        filled: takes ? ['query'] : [],
        provenance: 'typed',
      } as T;
    }
    case 'shell_ask_context': {
      // `Shell::ask_context`'s first check: a run given something Ask never reads is never asked about.
      const runId = String(args.runId ?? '');
      const live = shellFake.runs.find((r) => r.started.runId === runId);
      const kept = live ? live.started.keptFromAi : stdinKeptFromAi(shellFake.history.find((e) => e.lastRun?.id === runId)?.lastRun?.stdinKind);
      if (unknownInput(runId)) throw new Error(RUN_UNKNOWN_INPUT);
      if (kept) throw new Error(RUN_KEPT_FROM_AI);
      return 'Command: x' as T;
    }
    default:
      return undefined as T;
  }
}
