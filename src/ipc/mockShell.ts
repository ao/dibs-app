/**
 * The `shell_*` commands for the browser harness (`npm run dev:web`).
 *
 * **A browser cannot run a command, and this does not pretend to.** It runs exactly one program,
 * `echo`, so the scope's streaming, pasting, history and follow-ups can be exercised in a tab;
 * everything else is refused with a sentence saying why. Like the rest of `mock.ts`, it refuses
 * what Rust refuses: the shell off, an interactive command, and a command that owed a second ↵ —
 * which, as in Rust, is a one-shot token from `shell_arm` for exactly that command, never a flag.
 * Its classifier is a crude stand-in for `shell::classify` — enough to make the badges and the
 * second ↵ appear for the obvious cases — and errs towards flagging, as Rust's does.
 */
import type {
  ShellArmed,
  ShellArmRequest,
  ShellCwd,
  ShellEvent,
  ShellExit,
  ShellHistoryEntry,
  ShellProvenance,
  ShellRunDetail,
  ShellRunRequest,
  ShellRunSummary,
  ShellStdin,
  ShellTerminalRequest,
  ShellUnseen,
  ShellVerdict,
} from '@dibs/api';
import type { MockChannel } from './channel';
import { HIDDEN_OUTPUT, stdinKeptFromAi } from '../surfaces/clipboard/shell/runs';
import { CLIP_LINK } from '../surfaces/ask/links';

const HOME = '/Users/you';

interface StoredRun {
  summary: ShellRunSummary;
  stdout: string;
}

interface CommandRow {
  pinned: boolean;
  alias: string | null;
  runCount: number;
  lastRunId: string | null;
  lastAt: number;
  provenance: ShellProvenance;
}

/** What a token was issued for — the same things `Shell::arm` binds. */
interface Bound {
  command: string;
  cwd: string;
  stdin: string;
  args: string;
  terminal: boolean;
}

let runs: StoredRun[] = [];
let commands = new Map<string, CommandRow>();
let cwd: ShellCwd = { path: HOME, display: '~', origin: 'home' };
let sequence = 0;
let armed = new Map<string, Bound>();
/** One-use expansion tokens bound to the exact argument vector Rust filled. */
let expansions = new Map<string, string>();
/** Runs given a clip Ask never reads, or a run that was — recorded or not (`LiveRun.private_input`). */
let keptRuns = new Set<string>();
/**
 * Runs started and not yet recorded (`Shell::live` before `finish`): what each was given by id, and
 * whether a hide has found it — then it sends no more output and records {@link HIDDEN_OUTPUT}.
 */
let pending = new Map<string, { given: string[]; hidden: boolean }>();

/** Rust's `ShellError::KeptFromAi`, word for word. */
export const RUN_KEPT_FROM_AI =
  'This command was given a clip that is never sent to an AI provider, so what it printed is not sent either. Ask without it by typing your question.';
export const RUN_UNKNOWN_INPUT =
  'Dibs cannot tell what this command was given because its source clip or command is gone, so what it printed is not sent to an AI provider. Ask without it by typing your question.';

export function __resetMockShell(): void {
  runs = [];
  commands = new Map();
  cwd = { path: HOME, display: '~', origin: 'home' };
  sequence = 0;
  armed = new Map();
  expansions = new Map();
  keptRuns = new Set();
  pending = new Map();
}

const FOREIGN: readonly ShellProvenance[] = ['paste', 'clip', 'ai'];

/** A command's provenance at its worst: the panel's, or the one stored for the same text. */
function effective(command: string, requested: ShellProvenance): ShellProvenance {
  if (FOREIGN.includes(requested)) return requested;
  const stored = commands.get(command.trim())?.provenance;
  return stored !== undefined && FOREIGN.includes(stored) ? stored : requested;
}

function worse(row: CommandRow | undefined, provenance: ShellProvenance): ShellProvenance {
  const before = row?.provenance;
  return before !== undefined && FOREIGN.includes(before) ? before : provenance;
}

function stdinKey(stdin: ShellStdin): string {
  return stdin.kind === 'none' ? 'none' : stdin.kind === 'clip' ? `clip:${stdin.clipId}` : `run:${stdin.runId}`;
}

function bound(command: string, folder: string | null, stdin: ShellStdin, args: readonly string[], terminal: boolean): Bound {
  return { command: command.trim(), cwd: folder ?? cwd.path, stdin: stdinKey(stdin), args: JSON.stringify(args), terminal };
}

function same(a: Bound, b: Bound): boolean {
  return a.command === b.command && a.cwd === b.cwd && a.stdin === b.stdin && a.args === b.args && a.terminal === b.terminal;
}

/** `Shell::redeem`: the token, once, for exactly what it was issued for. */
function redeem(token: string | null | undefined, wanted: Bound): void {
  const found = token ? armed.get(token) : undefined;
  if (found === undefined || !token) throw new Error('This command needs a second ↵ — read it first.');
  armed.delete(token);
  if (!same(found, wanted)) throw new Error('What this command would run has changed since you read it — read it again, then press ↵.');
}

function checkExpansion(token: string | null | undefined, args: readonly string[], consume: boolean): void {
  if (!token && args.length === 0) return;
  const found = token ? expansions.get(token) : undefined;
  if (found === undefined || !token) {
    throw new Error('The filled values are no longer available — press ↵ again to fill and review them.');
  }
  if (found !== JSON.stringify(args)) {
    throw new Error('What this command would run has changed since you read it — read it again, then press ↵.');
  }
  if (consume) expansions.delete(token);
}

/** `Shell::arm`, for the harness: the verdict, the arguments shown as unseen text, the token. */
export function mockArm(request: ShellArmRequest): ShellArmed {
  checkExpansion(request.expansionToken, request.args, false);
  const command = request.command.trim();
  if (command === '') throw new Error('There is no command to run.');
  const provenance = effective(command, request.provenance);
  const verdict = mockClassify(command, provenance);
  const terminal = request.terminal || verdict.interactive !== null;
  if (terminal && !request.terminal && (request.stdin.kind !== 'none' || request.args.length > 0)) {
    throw new Error(`${verdict.interactive ?? 'It'} needs a terminal — ⌘T opens it there.`);
  }
  if (terminal && verdict.multiline) {
    throw new Error("A command of more than one line can't go to a terminal: it would run each line as it arrived. Run it here instead.");
  }
  const unseen: ShellUnseen[] = request.args.map((text, i) => ({
    source: 'argument',
    label: `$${i + 1}`,
    text,
    bytes: new TextEncoder().encode(text).length,
    lines: Math.max(1, text.split('\n').length),
  }));
  let token: string | null = null;
  if (verdict.needsConfirmation) {
    sequence += 1;
    token = `token-${sequence}`;
    armed.set(token, bound(command, request.cwd, terminal ? { kind: 'none' } : request.stdin, terminal ? [] : request.args, terminal));
  }
  return { token, verdict, provenance, unseen, terminal };
}

/** ⌘T in the harness: judged and armed like a run, then refused — a tab has no terminal. */
export function mockTerminal(request: ShellTerminalRequest): never {
  const command = request.command.trim();
  const verdict = mockClassify(command, effective(command, request.provenance));
  if (verdict.multiline) {
    throw new Error("A command of more than one line can't go to a terminal: it would run each line as it arrived. Run it here instead.");
  }
  if (verdict.needsConfirmation) redeem(request.token, bound(command, request.cwd, { kind: 'none' }, [], true));
  throw new Error('The browser harness has no terminal to open.');
}

const SHELL_OFF = 'Shell commands are off. Turn them on in Settings › Shell.';

const INTERACTIVE = /^(sudo|ssh|vim?|nvim|nano|emacs|less|more|top|htop|python3?|node|irb|psql|mysql|tmux|bash|zsh|sh)$/;

function hiddenChars(command: string): number {
  let n = 0;
  for (const ch of command) {
    const c = ch.codePointAt(0) ?? 0;
    if ((c <= 0x1f && c !== 0x09 && c !== 0x0a) || (c >= 0x7f && c <= 0x9f) || (c >= 0x200b && c <= 0x200f) || (c >= 0x202a && c <= 0x202e) || (c >= 0x2066 && c <= 0x2069) || c === 0xfeff) n += 1;
  }
  return n;
}

export function mockClassify(command: string, provenance: ShellProvenance): ShellVerdict {
  const text = command.replace(/[\r\n]+$/, '');
  const reasons: string[] = [];
  let risk = 'normal' as ShellVerdict['risk'];
  const raise = (r: ShellVerdict['risk'], why: string) => {
    const order = ['normal', 'interactive', 'opaque', 'destructive', 'lure'];
    if (order.indexOf(r) > order.indexOf(risk)) risk = r;
    reasons.push(why);
  };
  if (/\b(curl|wget)\b[^|]*\|\s*(sudo\s+)?(sh|bash|zsh|python3?)\b/.test(text)) raise('lure', 'downloads a script and runs it — the shape of a ClickFix attack');
  if (/base64\s+(-d|-D|--decode)[^|]*\|\s*(sh|bash|zsh)\b/.test(text)) raise('lure', 'decodes hidden text and runs it — the shape of a ClickFix attack');
  if (/\bosascript\b/.test(text)) raise('lure', 'osascript can show a fake password dialog');
  if (/xattr\s+-[a-z]*[dc]/.test(text)) raise('lure', 'removes the quarantine Gatekeeper checks downloads with');
  if (/\brm\s+-[a-zA-Z]*[rRf]/.test(text)) raise('destructive', 'rm -r deletes whole folders, and not to the Trash');
  if (/git\s+push\s+.*(-f\b|--force)/.test(text)) raise('destructive', 'git push --force rewrites the remote’s history');
  if (/git\s+reset\s+--hard/.test(text)) raise('destructive', 'git reset --hard throws away uncommitted changes');
  if (/\b(python3?|perl|ruby|node)\s+-[ce]\b/.test(text) || /^\s*(\$\(|`|\$[A-Za-z{])/.test(text) || /\beval\b/.test(text)) {
    raise('opaque', 'runs code this check cannot read — read it yourself');
  }
  if (/[ \t]{8,}/.test(text.trim())) raise('opaque', 'has a long run of blanks — anything after them may be out of sight');
  const hidden = hiddenChars(text);
  if (hidden > 0) raise('lure', `contains ${hidden} invisible character${hidden === 1 ? '' : 's'} — shown as marks in the field`);
  const program = text.trim().split(/\s+/)[0] ?? '';
  const interactive = INTERACTIVE.test(program) && (program === 'sudo' || program === 'ssh' || text.trim().split(/\s+/).length === 1 || /^(vim?|nvim|nano|emacs|less|more)$/.test(program)) ? program : null;
  if (interactive !== null) raise('interactive', `${interactive} needs a terminal — ⌘T opens it there`);
  const multiline = /[\n\r]/.test(text);
  return {
    risk,
    reasons,
    interactive,
    multiline,
    hiddenChars: hidden,
    needsConfirmation:
      multiline ||
      hidden > 0 ||
      risk === 'opaque' ||
      risk === 'destructive' ||
      risk === 'lure' ||
      provenance === 'paste' ||
      provenance === 'clip' ||
      provenance === 'ai',
  };
}

function entry(command: string): ShellHistoryEntry {
  const row = commands.get(command);
  const last = row?.lastRunId ? runs.find((r) => r.summary.id === row.lastRunId)?.summary ?? null : null;
  return {
    command,
    pinned: row?.pinned ?? false,
    alias: row?.alias ?? null,
    runCount: row?.runCount ?? 0,
    provenance: row?.provenance ?? 'typed',
    lastRun: last,
  };
}

function history(query: string, limit: number): ShellHistoryEntry[] {
  const q = query.trim().toLowerCase();
  return [...commands.entries()]
    .filter(([command, row]) => q === '' || command.toLowerCase().includes(q) || (row.alias ?? '').includes(q))
    .sort(([, a], [, b]) => Number(b.pinned) - Number(a.pinned) || b.lastAt - a.lastAt)
    .slice(0, limit)
    .map(([command]) => entry(command));
}

function echoOutput(command: string): string | null {
  const match = /^echo(?:\s+([\s\S]*))?$/.exec(command.trim());
  if (!match) return null;
  return `${(match[1] ?? '').replace(/^(['"])(.*)\1$/, '$2')}\n`;
}

/**
 * `Shell::private_input`: a run piped a clip Ask never reads (`clipKeptFromAi`, the mock's
 * `ShellClips::kept_from_ai`), or the output of a run that was. The harness fills no `{clipboard}`.
 */
function givenKeptInput(stdin: ShellStdin, clipKeptFromAi: (clipId: string) => boolean): boolean {
  if (stdin.kind === 'clip') return clipKeptFromAi(stdin.clipId);
  if (stdin.kind === 'run') return keptFromAiNow(stdin.runId, clipKeptFromAi);
  return false;
}

/** `GIVEN_DEPTH`: how far ⌘↵ follows a run's `|` input back; past it, the run counts as kept. */
const GIVEN_DEPTH = 16;

/**
 * `Shell::run_is_private`: a run given something Ask never reads — then, or **now**: a clip it was
 * given may have been hidden since it started (the bug hunt), so its recorded `clip:<id>`/`run:<id>`
 * are asked again. A kind recorded before ids were (`clip`, `run`) or one not known counts as kept.
 */
function keptFromAiNow(runId: string, clipKeptFromAi: (clipId: string) => boolean, depth = GIVEN_DEPTH): boolean {
  if (keptRuns.has(runId)) return true;
  const kind = runs.find((r) => r.summary.id === runId)?.summary.stdinKind ?? null;
  if (kind === null) return false;
  if (stdinKeptFromAi(kind)) return true;
  return kind.split(',').some((token) => {
    if (token.startsWith('clip:')) return clipKeptFromAi(token.slice('clip:'.length));
    if (token.startsWith('run:')) {
      const parent = token.slice('run:'.length);
      // A parent whose record is gone cannot say what it was given (the bug hunt's review M2).
      if (!runs.some((r) => r.summary.id === parent)) return true;
      return depth === 0 || keptFromAiNow(parent, clipKeptFromAi, depth - 1);
    }
    return true;
  });
}

function inputUnknownNow(runId: string, clipKnown: (clipId: string) => boolean, depth = GIVEN_DEPTH): boolean {
  const kind = runs.find((r) => r.summary.id === runId)?.summary.stdinKind ?? null;
  if (kind === 'clip' || kind === 'run') return true;
  if (kind === null) return false;
  return kind.split(',').some((token) => {
    if (token.startsWith('clip:')) return !clipKnown(token.slice('clip:'.length));
    if (!token.startsWith('run:')) return false;
    const parent = token.slice('run:'.length);
    return depth === 0 || !runs.some((r) => r.summary.id === parent) || inputUnknownNow(parent, clipKnown, depth - 1);
  });
}

/** `Shell::clips_given`: every clip a run was given, through the runs piped into it, each once. */
function clipsGiven(runId: string, depth = GIVEN_DEPTH, out: string[] = []): string[] {
  const kind = runs.find((r) => r.summary.id === runId)?.summary.stdinKind ?? null;
  for (const token of kind === null ? [] : kind.split(',')) {
    if (token.startsWith('clip:')) {
      const id = token.slice('clip:'.length);
      if (!out.includes(id)) out.push(id);
    } else if (token.startsWith('run:') && depth > 0) {
      clipsGiven(token.slice('run:'.length), depth - 1, out);
    }
  }
  return out;
}

/** `Shell::given`: what a run is given, by id. The harness fills no `{clipboard}`. */
function givenTokens(stdin: ShellStdin): string[] {
  if (stdin.kind === 'clip') return [`clip:${stdin.clipId}`];
  if (stdin.kind === 'run') return [`run:${stdin.runId}`];
  return [];
}

/** `commands.db`'s `stdin_kind`, as `Shell::finish` writes it: private first, then what was given by id. */
function stdinKind(stdin: ShellStdin, kept: boolean): string | null {
  const kind = [...(kept ? [stdin.kind === 'run' ? 'privateRun' : 'privateClip'] : []), ...givenTokens(stdin)];
  return kind.length === 0 ? null : kind.join(',');
}

/** What a hide left of a recorded run's output (`shell::store::is_hidden_output`). */
function outputHidden(runId: string): boolean {
  return runs.find((r) => r.summary.id === runId)?.stdout === HIDDEN_OUTPUT;
}

/**
 * `shell::given_clip`: the runs given `clipId` — recorded or still going — naming it exactly, then
 * every run piped from one, each once.
 */
function givenClip(clipId: string): string[] {
  const all = runs.map((r): [string, string[]] => [r.summary.id, (r.summary.stdinKind ?? '').split(',')]);
  for (const [id, run] of pending) if (!runs.some((r) => r.summary.id === id)) all.push([id, run.given]);
  const reached: string[] = [];
  const next = all.filter(([, given]) => given.includes(`clip:${clipId}`)).map(([id]) => id);
  while (next.length > 0) {
    const id = next.shift();
    if (id === undefined || reached.includes(id)) continue;
    reached.push(id);
    for (const [child, given] of all) if (given.includes(`run:${id}`)) next.push(child);
  }
  return reached;
}

/**
 * `shell::forget_output_given`, which every hide reaches (`mock.ts`'s `setClipSecret`): each run
 * given the clip keeps {@link HIDDEN_OUTPUT}, its first line too, and one still going is marked.
 */
export function forgetMockShellOutputGiven(clipId: string): number {
  const reached = givenClip(clipId);
  for (const id of reached) {
    const stored = runs.find((r) => r.summary.id === id);
    if (stored) {
      stored.stdout = HIDDEN_OUTPUT;
      stored.summary = { ...stored.summary, firstLine: HIDDEN_OUTPUT };
    }
    const live = pending.get(id);
    if (live) live.hidden = true;
  }
  return reached.length;
}

/** `Shell::given_hidden_now`: a clip given is hidden now, or a run given was, at most `depth` back. */
function givenHiddenNow(given: readonly string[], clipHidden: (clipId: string) => boolean, depth = GIVEN_DEPTH): boolean {
  return given.some((token) => {
    if (token.startsWith('clip:')) return clipHidden(token.slice('clip:'.length));
    if (!token.startsWith('run:') || depth === 0) return false;
    const runId = token.slice('run:'.length);
    if (pending.get(runId)?.hidden === true || outputHidden(runId)) return true;
    const kind = runs.find((r) => r.summary.id === runId)?.summary.stdinKind ?? pending.get(runId)?.given.join(',') ?? '';
    return givenHiddenNow(kind.split(','), clipHidden, depth - 1);
  });
}

function run(request: ShellRunRequest, channel: MockChannel<ShellEvent> | undefined, deps: MockShellDeps): unknown {
  const { clipKeptFromAi } = deps;
  const command = request.command.trim();
  if (command === '') throw new Error('There is no command to run.');
  const provenance = effective(command, request.provenance);
  const verdict = mockClassify(command, provenance);
  if (verdict.interactive !== null) throw new Error(`${verdict.interactive} needs a terminal — ⌘T opens it there.`);
  if (verdict.needsConfirmation) redeem(request.token, bound(command, request.cwd, request.stdin, request.args, false));
  checkExpansion(request.expansionToken, request.args, true);
  // `Shell::stdin_for`: a run a hide took the output of is not piped on.
  if (request.stdin.kind === 'run' && (outputHidden(request.stdin.runId) || pending.get(request.stdin.runId)?.hidden === true)) {
    throw new Error(HIDDEN_OUTPUT);
  }
  const out = echoOutput(command);
  if (out === null) {
    throw new Error('The browser harness runs only `echo` — run Dibs itself (npm run dev:signed) to try other commands.');
  }
  sequence += 1;
  const runId = `run-${sequence}`;
  const startedAt = Date.now();
  const folder = request.cwd ?? cwd.path;
  const kept = givenKeptInput(request.stdin, clipKeptFromAi);
  if (kept) keptRuns.add(runId);
  const given = givenTokens(request.stdin);
  pending.set(runId, { given, hidden: false });
  const started = {
    runId,
    command,
    cwd: { path: folder, display: folder.replace(HOME, '~'), origin: 'chosen' as const },
    startedAt,
    verdict,
    keptFromAi: kept,
  };
  channel?.onmessage({ kind: 'started', ...started });
  const exit: ShellExit = { code: 0, signal: null, ms: 7, timedOut: false, killed: false };
  setTimeout(() => {
    // `Shell::finish`: a run whose clip was hidden while it ran — found by the hide, or asked again
    // here — sends nothing more and records the sentence.
    const hidden = pending.get(runId)?.hidden === true || givenHiddenNow(given, deps.clipHidden);
    pending.delete(runId);
    if (!hidden) channel?.onmessage({ kind: 'output', runId, stream: 'stdout', text: out });
    if (request.record) {
      const summary: ShellRunSummary = {
        id: runId,
        command,
        cwd: folder,
        startedAt,
        exit,
        firstLine: hidden ? HIDDEN_OUTPUT : out.trim(),
        redacted: false,
        outputCut: false,
        outputPurged: false,
        provenance,
        stdinKind: stdinKind(request.stdin, kept),
        parentRunId: request.parentRunId,
        threadId: request.parentRunId ?? runId,
      };
      runs.push({ summary, stdout: hidden ? HIDDEN_OUTPUT : out });
      const row = commands.get(command);
      const base = row ?? { pinned: false, alias: null, runCount: 0, lastRunId: null, lastAt: 0, provenance };
      commands.set(command, { ...base, runCount: base.runCount + 1, lastRunId: runId, lastAt: startedAt, provenance: worse(row, provenance) });
    }
    channel?.onmessage({ kind: 'exit', runId, exit, outputBytes: out.length, outputCut: false, recorded: request.record, redacted: false });
  }, 8);
  return started;
}

function detail(runId: string): ShellRunDetail | null {
  const found = runs.find((r) => r.summary.id === runId);
  if (!found) return null;
  const thread = runs.filter((r) => r.summary.threadId === found.summary.threadId).map((r) => r.summary);
  return { summary: found.summary, stdout: found.stdout, stderr: '', outputBytes: found.stdout.length, thread };
}

/** What the shell reads of the rest of the harness. No defaults: a lenient one is a fake accepting what Rust refuses. */
export interface MockShellDeps {
  /** `ShellClips::kept_from_ai`: hidden, one Ask never reads, or gone. */
  readonly clipKeptFromAi: (clipId: string) => boolean;
  /** Whether a cited clip still exists, so gone input is unknown rather than called private. */
  readonly clipKnown: (clipId: string) => boolean;
  /** `ShellClips::hidden`: hidden now — not gone, not a password manager's. */
  readonly clipHidden: (clipId: string) => boolean;
  /** `ai::selection::for_a_command`: the selection, `null` for none, or a throw in Rust's words. */
  readonly commandSelection: () => string | null;
}

/** One `shell_*` command, as `mock.ts`'s switch hands it over. */
export function mockShell(cmd: string, args: Record<string, unknown>, enabled: boolean, deps: MockShellDeps): unknown {
  if (cmd === 'shell_classify') {
    return mockClassify(String(args.command ?? ''), (args.provenance as ShellProvenance | undefined) ?? 'typed');
  }
  if (cmd === 'shell_kill' || cmd === 'shell_keep_running') return false;
  // `Shell::runs_given_clip`, with the shell off too: `commands.db` outlives the switch.
  if (cmd === 'shell_runs_given_clip') {
    const runIds = givenClip(String(args.clipId ?? ''));
    const newlyMasked = runIds.filter((id) => !outputHidden(id) && pending.get(id)?.hidden !== true).length;
    return { runIds, newlyMasked };
  }
  if (!enabled) throw new Error(SHELL_OFF);
  switch (cmd) {
    case 'shell_arm':
      return mockArm(args.request as ShellArmRequest);
    case 'shell_run':
      return run(args.request as ShellRunRequest, args.onEvent as MockChannel<ShellEvent> | undefined, deps);
    case 'shell_history':
      return history(String(args.query ?? ''), Number(args.limit ?? 50));
    case 'shell_get_run':
      return detail(String(args.runId ?? ''));
    case 'shell_last': {
      const last = runs[runs.length - 1];
      return last ? last.summary.command : null;
    }
    case 'shell_pin': {
      const command = String(args.command ?? '').trim();
      if (command === '') throw new Error('there is no command to pin');
      const provenance = (args.provenance as ShellProvenance | undefined) ?? 'typed';
      const row = commands.get(command);
      const base = row ?? { pinned: false, alias: null, runCount: 0, lastRunId: null, lastAt: 0, provenance };
      commands.set(command, { ...base, pinned: Boolean(args.pinned), provenance: worse(row, provenance) });
      return undefined;
    }
    case 'shell_alias': {
      const command = String(args.command ?? '').trim();
      const alias = args.alias === null || args.alias === undefined ? null : String(args.alias).trim().toLowerCase();
      if (alias !== null && !/^[a-z0-9_-]{1,24}$/.test(alias)) throw new Error('an alias is letters, digits, - and _');
      for (const [other, row] of commands) {
        if (other !== command && row.alias === alias && alias !== null) throw new Error(`“${alias}” already names \`${other}\``);
      }
      const provenance = (args.provenance as ShellProvenance | undefined) ?? 'typed';
      const row = commands.get(command);
      const base = row ?? { pinned: false, alias: null, runCount: 0, lastRunId: null, lastAt: 0, provenance };
      commands.set(command, { ...base, alias, pinned: alias !== null ? true : base.pinned, provenance: worse(row, provenance) });
      return undefined;
    }
    case 'shell_delete': {
      const command = String(args.command ?? '');
      const before = runs.length;
      runs = runs.filter((r) => r.summary.command !== command);
      commands.delete(command);
      return before - runs.length;
    }
    case 'shell_env_refresh':
      return { source: { kind: 'fallback', reason: 'the browser harness has no shell' }, shell: '/bin/zsh', capturedAt: Date.now(), pathFolders: 4 };
    case 'shell_cwd': {
      if (args.cd !== null && args.cd !== undefined) {
        const target = String(args.cd).trim();
        const path = target === '' || target === '~' ? HOME : target.startsWith('/') ? target : `${HOME}/${target.replace(/^~\//, '')}`;
        cwd = { path, display: path.replace(HOME, '~'), origin: 'chosen' };
      }
      return cwd;
    }
    case 'shell_expand': {
      const command = String(args.command ?? '');
      const query = String(args.query ?? '');
      if (command.includes('{clipboard}')) throw new Error('The browser harness cannot read the clipboard.');
      // As Rust does: each placeholder is the script's `$n`, in the order first named, never
      // spliced into it — and `{selection}` is read behind the Selection row's refusals.
      const names = (['query', 'selection'] as const)
        .filter((name) => command.includes(`{${name}}`))
        .sort((a, b) => command.indexOf(`{${a}}`) - command.indexOf(`{${b}}`));
      const filled = names.map((name) => {
        if (name === 'query') {
          if (query.trim() === '') throw new Error('This command takes text after it — type it after the name.');
          return query.trim();
        }
        const selected = deps.commandSelection();
        if (selected === null || selected.trim() === '') throw new Error('Nothing is selected in the app behind Dibs.');
        return selected;
      });
      const script = names.reduce((text, name, at) => text.split(`{${name}}`).join(`"\${${at + 1}}"`), command);
      sequence += 1;
      const token = `expansion-${sequence}`;
      expansions.set(token, JSON.stringify(filled));
      return {
        token,
        command: script,
        args: filled,
        filled: [...names],
        provenance: names.includes('selection') ? 'clip' : 'typed',
      };
    }
    case 'shell_paste':
    case 'shell_copy': {
      const runId = String(args.runId ?? '');
      if (!detail(runId)) throw new Error('That run is gone.');
      // `ShellError::OutputHidden`: ↵ and ⌘C refuse, rather than paste the sentence.
      if (args.part !== 'command' && outputHidden(runId)) throw new Error(HIDDEN_OUTPUT);
      return undefined;
    }
    case 'shell_open_terminal':
      return mockTerminal(args.request as ShellTerminalRequest);
    case 'shell_suggestions':
      return [];
    case 'shell_ask_context': {
      const runId = String(args.runId ?? '');
      // `Shell::ask_context`'s first check: `cat` would hand the provider the clip itself.
      // `Shell::ask_context` distinguishes an unknown old or missing source from known private input.
      if (inputUnknownNow(runId, deps.clipKnown)) throw new Error(RUN_UNKNOWN_INPUT);
      if (keptFromAiNow(runId, deps.clipKeptFromAi)) throw new Error(RUN_KEPT_FROM_AI);
      const found = detail(runId);
      if (!found) throw new Error('That run is gone.');
      // `Shell::ask_context`'s `Given:` line: the clips the run was given, by their links (the bug hunt).
      const given = clipsGiven(runId);
      const givenLine = given.length === 0 ? '' : `Given: ${given.map((id) => `${CLIP_LINK}${id}`).join(', ')}\n`;
      return `Command: ${found.summary.command}\nFolder: ${found.summary.cwd}\n${givenLine}Result: exit status ${found.summary.exit.code ?? '?'}\nOutput:\n${found.stdout}`;
    }
    default:
      throw new Error(`mock IPC: ${cmd} is not a shell command`);
  }
}

/** "Erase everything" takes the shell's history with it, as it does in Rust. */
export function eraseMockShell(): void {
  runs = [];
  commands = new Map();
  armed = new Map();
  expansions = new Map();
  keptRuns = new Set();
  pending = new Map();
}
