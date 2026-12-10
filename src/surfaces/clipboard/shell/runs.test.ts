import type { ShellEvent, ShellVerdict } from '@dibs/api';
import { describe, expect, it } from 'vitest';
import { HIDDEN_OUTPUT, age, applyEvent, collapseLines, exitLabel, folderName, formatDuration, hideRuns, isRunning, stdinKeptFromAi, streamText, type Runs } from './runs';

const verdict: ShellVerdict = {
  risk: 'normal',
  reasons: [],
  interactive: null,
  multiline: false,
  hiddenChars: 0,
  needsConfirmation: false,
};
const meta = { stdin: null, parentRunId: null, provenance: 'typed' as const };

function started(runId: string, command = 'ls', keptFromAi = false): ShellEvent {
  return { kind: 'started', runId, command, cwd: { path: '/tmp', display: '/tmp', origin: 'chosen' }, startedAt: 1, verdict, keptFromAi };
}

describe('applyEvent', () => {
  it('keeps what Rust said at the start: whether the run was given something Ask never reads', () => {
    // S-PRIV fix round 4, ruling 3: the run menu leaves ⌘↵ out on such a run, and this is how it knows.
    expect(applyEvent([], started('a', 'cat', true), meta)[0]!.keptFromAi).toBe(true);
    expect(applyEvent([], started('b', 'cat'), meta)[0]!.keptFromAi).toBe(false);
  });

  it('keeps a run going, and says so, while a background job it left holds its group', () => {
    let runs: Runs = applyEvent([], started('a', 'sleep 30 & echo started'), { ...meta, provenance: 'paste' });
    runs = applyEvent(runs, { kind: 'background', runId: 'a', code: 0, signal: null }, meta);
    expect(runs[0]!.background).toEqual({ code: 0, signal: null });
    expect(isRunning(runs[0]!)).toBe(true);
    expect(runs[0]!.provenance).toBe('paste');
  });

  it('ignores what arrives for a run the panel no longer holds — an erase took it', () => {
    const runs: Runs = [];
    expect(applyEvent(runs, { kind: 'background', runId: 'gone', code: 0, signal: null }, meta)).toBe(runs);
  });

  it('builds a run from its events, newest first, output in order', () => {
    let runs: Runs = [];
    runs = applyEvent(runs, started('a'), meta);
    runs = applyEvent(runs, started('b'), meta);
    runs = applyEvent(runs, { kind: 'output', runId: 'a', stream: 'stdout', text: 'one\n' }, meta);
    runs = applyEvent(runs, { kind: 'output', runId: 'a', stream: 'stdout', text: 'two\n' }, meta);
    runs = applyEvent(runs, { kind: 'output', runId: 'a', stream: 'stderr', text: 'warn\n' }, meta);
    expect(runs.map((r) => r.runId)).toEqual(['b', 'a']);
    expect(runs[1]!.stdout).toBe('one\ntwo\n');
    expect(runs[1]!.stderr).toBe('warn\n');
    expect(isRunning(runs[1]!)).toBe(true);
    runs = applyEvent(
      runs,
      {
        kind: 'exit',
        runId: 'a',
        exit: { code: 0, signal: null, ms: 5, timedOut: false, killed: false },
        outputBytes: 13,
        outputCut: false,
        recorded: true,
        redacted: false,
      },
      meta,
    );
    expect(isRunning(runs[1]!)).toBe(false);
  });

  it('ignores an event for a run it does not hold, and a second start', () => {
    const runs = applyEvent([], started('a'), meta);
    expect(applyEvent(runs, { kind: 'output', runId: 'zz', stream: 'stdout', text: 'x' }, meta)).toBe(runs);
    expect(applyEvent(runs, started('a'), meta)).toBe(runs);
  });

  it('a failed start is not running', () => {
    let runs = applyEvent([], started('a'), meta);
    runs = applyEvent(runs, { kind: 'failed', runId: 'a', message: 'no such folder' }, meta);
    expect(isRunning(runs[0]!)).toBe(false);
    expect(runs[0]!.failed).toBe('no such folder');
  });
});

describe('what the pane draws', () => {
  it('shows the head, then how much is missing, then the latest tail', () => {
    const text = streamText('a'.repeat(10), { text: 'zz', total: 1000 });
    expect(text).toMatch(/^a{10}\n… 988 bytes not shown …\nzz$/);
  });

  it('joins a tail that follows straight on from the head', () => {
    expect(streamText('abc', { text: 'def', total: 6 })).toBe('abcdef');
  });

  it('keeps only the last redraw of a line', () => {
    expect(collapseLines('10%\r50%\r100%\ndone\r\n')).toBe('100%\ndone\n');
  });

  it('says how a run ended and how long it took', () => {
    expect(exitLabel({ code: 0, signal: null, ms: 1, timedOut: false, killed: false })).toBe('✓');
    expect(exitLabel({ code: 2, signal: null, ms: 1, timedOut: false, killed: false })).toBe('✗ 2');
    expect(exitLabel({ code: null, signal: 15, ms: 1, timedOut: true, killed: false })).toBe('✗ timed out');
    expect(formatDuration(130)).toBe('130ms');
    expect(formatDuration(1234)).toBe('1.2s');
    expect(formatDuration(125_000)).toBe('2m 05s');
    expect(age(0, 3 * 3600 * 1000)).toBe('3h');
    expect(folderName('/Users/me/src/dibs')).toBe('dibs');
    expect(folderName('/')).toBe('/');
  });
});

describe('a clip hidden while its runs are on screen (owner decision 2026-11-05)', () => {
  const piped = { stdin: { kind: 'clip' as const, id: 'c1', label: 'the token is ghp_' }, parentRunId: null, provenance: 'typed' as const };

  it('takes the output of the runs Rust lists and of a run piped the clip, and drops what arrives after', () => {
    let runs: Runs = applyEvent([], started('piped', 'cat'), piped);
    runs = applyEvent(runs, started('braces', 'printf %s "${1}"'), meta);
    runs = applyEvent(runs, started('other', 'ls'), meta);
    for (const runId of ['piped', 'braces', 'other']) {
      runs = applyEvent(runs, { kind: 'output', runId, stream: 'stdout', text: `${runId}-printed\n` }, meta);
      runs = applyEvent(runs, { kind: 'tail', runId, stream: 'stderr', text: `${runId}-tail`, total: 99 }, meta);
    }
    // Rust's list names the `{clipboard}` run, which the panel cannot know of; the piped run it can.
    const hidden = hideRuns(runs, 'c1', new Set(['braces']));
    const byId = (id: string) => hidden.find((r) => r.runId === id)!;
    for (const id of ['piped', 'braces']) {
      expect(byId(id)).toMatchObject({ hidden: true, keptFromAi: true, stdout: '', stderr: '', stdoutTail: null, stderrTail: null });
    }
    expect(byId('piped').stdin?.label, 'its chip named the clip by its first words').toBe('');
    expect(byId('other')).toMatchObject({ hidden: false, stdout: 'other-printed\n' });
    // What Rust had already sent lands nowhere.
    let after = applyEvent(hidden, { kind: 'output', runId: 'piped', stream: 'stdout', text: 'late\n' }, meta);
    after = applyEvent(after, { kind: 'tail', runId: 'braces', stream: 'stdout', text: 'late', total: 4 }, meta);
    expect(after.find((r) => r.runId === 'piped')!.stdout).toBe('');
    expect(after.find((r) => r.runId === 'braces')!.stdoutTail).toBeNull();
    // A hide that touches none of them changes nothing.
    expect(hideRuns(runs, 'c9', new Set())).toBe(runs);
  });

  it('reads a private run as private with its ids after the kind, and mirrors Rust’s sentence', () => {
    expect(stdinKeptFromAi('privateClip,clip:c1')).toBe(true);
    expect(stdinKeptFromAi('privateRun,run:r1')).toBe(true);
    expect(stdinKeptFromAi('privateClip')).toBe(true);
    expect(stdinKeptFromAi('clip:c1')).toBe(false);
    expect(stdinKeptFromAi(null)).toBe(false);
    expect(HIDDEN_OUTPUT).toBe('This run was given a clip you have since hidden, so Dibs no longer keeps what it printed.');
  });
});
