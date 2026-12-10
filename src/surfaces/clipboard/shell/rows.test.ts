import type { ShellHistoryEntry, ShellRunSummary, ShellVerdict } from '@dibs/api';
import { describe, expect, it } from 'vitest';
import { buildShellSections, flattenShell, rowKeptFromAi, rowRunId } from './rows';
import { applyEvent } from './runs';
import { parseShellInput } from './shellInput';

function summary(id: string, command: string): ShellRunSummary {
  return {
    id,
    command,
    cwd: '/tmp',
    startedAt: 1,
    exit: { code: 0, signal: null, ms: 3, timedOut: false, killed: false },
    firstLine: '',
    redacted: false,
    outputCut: false,
    outputPurged: false,
    provenance: 'typed',
    stdinKind: null,
    parentRunId: null,
    threadId: id,
  };
}

function entry(command: string, extra: Partial<ShellHistoryEntry> = {}): ShellHistoryEntry {
  return { command, pinned: false, alias: null, runCount: 1, provenance: 'typed', lastRun: summary(`r-${command}`, command), ...extra };
}

const base = {
  enabled: true,
  scope: 'chip' as const,
  verdict: null,
  stdin: null,
  useCommand: null,
  runs: [],
  history: [],
  suggestions: [],
};

describe('buildShellSections', () => {
  it('offers only the switch while the shell is off', () => {
    const sections = buildShellSections({ ...base, enabled: false, input: parseShellInput('ls') });
    expect(flattenShell(sections).map((r) => r.kind)).toEqual(['enable']);
  });

  it('puts the run row first, then pinned commands, then recent ones', () => {
    const sections = buildShellSections({
      ...base,
      input: parseShellInput('git'),
      history: [entry('git status', { pinned: true }), entry('git push')],
    });
    expect(sections.map((s) => s.id)).toEqual(['action', 'pinned', 'recent']);
    expect(flattenShell(sections)[0]).toMatchObject({ kind: 'run', command: 'git' });
  });

  it('expands an alias on the run row, so what will run is what is shown', () => {
    const sections = buildShellSections({
      ...base,
      input: parseShellInput('gs -s'),
      history: [entry('git status', { pinned: true, alias: 'gs' })],
    });
    expect(flattenShell(sections)[0]).toMatchObject({ kind: 'run', command: 'git status -s', alias: 'gs' });
  });

  it('expands an alias followed by arguments, found by the first word alone', () => {
    // The history is searched by the whole text — `gs -s` — which no alias matches.
    const sections = buildShellSections({
      ...base,
      input: parseShellInput('gs -s'),
      history: [],
      aliases: [entry('git status', { pinned: true, alias: 'gs' })],
    });
    expect(flattenShell(sections)[0]).toMatchObject({ kind: 'run', command: 'git status -s', alias: 'gs' });
  });

  it('lists a run of this session once — as its block, not again from the history', () => {
    const runs = applyEvent(
      [],
      {
        kind: 'started',
        runId: 'r-ls',
        command: 'ls',
        cwd: { path: '/tmp', display: '/tmp', origin: 'chosen' },
        startedAt: 1,
        verdict: { risk: 'normal', reasons: [], interactive: null, multiline: false, hiddenChars: 0, needsConfirmation: false },
        keptFromAi: false,
      },
      { stdin: null, parentRunId: null, provenance: 'typed' },
    );
    const sections = buildShellSections({ ...base, input: parseShellInput(''), runs, history: [entry('ls'), entry('pwd')] });
    expect(flattenShell(sections).map((r) => r.id)).toEqual(['r-ls', 'h:pwd']);
  });

  // S-PRIV fix round 4, ruling 3 (AGENTS.md §1.1): Rust refuses ⌘↵ on a run given a clip Ask never
  // reads, so the panel must know which rows those are — a live run from what `ShellStarted` says,
  // a history row from its last run's `stdinKind` — and nothing else is one.
  it('knows a run Rust never asks about, live or from the history, and no other', () => {
    const verdict: ShellVerdict = { risk: 'normal', reasons: [], interactive: null, multiline: false, hiddenChars: 0, needsConfirmation: false };
    const live = (keptFromAi: boolean) =>
      applyEvent(
        [],
        { kind: 'started', runId: 'r', command: 'cat', cwd: { path: '/tmp', display: '/tmp', origin: 'chosen' }, startedAt: 1, verdict, keptFromAi },
        { stdin: null, parentRunId: null, provenance: 'typed' },
      )[0]!;
    expect(rowKeptFromAi({ kind: 'live', id: 'r', run: live(true) })).toBe(true);
    expect(rowKeptFromAi({ kind: 'live', id: 'r', run: live(false) })).toBe(false);
    const kept = (stdinKind: string | null) => {
      const e = entry('cat');
      return rowKeptFromAi({ kind: 'history', id: 'h:cat', entry: { ...e, lastRun: { ...e.lastRun!, stdinKind } } });
    };
    expect([kept('privateClip'), kept('privateRun'), kept('clip'), kept('run'), kept(null)]).toEqual([true, true, true, true, false]);
    expect(rowKeptFromAi({ kind: 'history', id: 'h:x', entry: entry('x', { lastRun: null }) })).toBe(false);
  });

  it('shows cd as a move, and a pipe with the clip still to come', () => {
    expect(flattenShell(buildShellSections({ ...base, input: parseShellInput('cd ~') }))[0]).toMatchObject({ kind: 'cd', path: '~' });
    expect(flattenShell(buildShellSections({ ...base, input: parseShellInput('| jq .') }))[0]).toMatchObject({
      kind: 'run',
      command: 'jq .',
      stdin: 'clip-to-come',
    });
  });

  it('offers no run row in the @cmd scope, which only searches', () => {
    const sections = buildShellSections({ ...base, scope: 'commands', input: parseShellInput(''), history: [entry('ls')] });
    expect(flattenShell(sections).map((r) => r.kind)).toEqual(['history']);
  });

  it('a history row pastes its last run, and a never-run pinned command has none', () => {
    const [ran] = flattenShell(buildShellSections({ ...base, input: parseShellInput(''), history: [entry('ls')] }));
    expect(rowRunId(ran!)).toBe('r-ls');
    const [pinned] = flattenShell(
      buildShellSections({ ...base, input: parseShellInput(''), history: [entry('brew upgrade', { pinned: true, lastRun: null, runCount: 0 })] }),
    );
    expect(rowRunId(pinned!)).toBeNull();
  });
});
