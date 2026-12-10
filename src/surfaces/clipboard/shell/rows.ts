/**
 * The `!` scope's list — pure, so its order and what each row offers are tests.
 *
 * In order:
 *
 * 1. **The action**: what ↵ does with the text — run it (with its risk badge), move the folder
 *    (`cd`), use a command Ask wrote, or, with the shell off, turn it on.
 * 2. **This session's runs**, newest first — blocks with their live output.
 * 3. **Pinned commands**, then **recent ones**, from `commands.db` — less any whose last run is
 *    already a block above, so a command is never listed twice for one run.
 * 4. **From your terminal history** (opt-in), less what is already listed.
 */
import type { ShellHistoryEntry, ShellSuggestion, ShellVerdict } from '@dibs/api';
import { stdinKeptFromAi, type Runs, type LiveRun, type StdinSource } from './runs';
import { aliasCommand, type ShellInput } from './shellInput';

export type ShellRow =
  | { readonly kind: 'enable'; readonly id: 'enable' }
  /** Naming a saved command: the field holds the name being typed. */
  | { readonly kind: 'name'; readonly id: 'name'; readonly command: string; readonly alias: string }
  | {
      readonly kind: 'run';
      readonly id: 'run';
      /** What will run, alias expanded. */
      readonly command: string;
      /** The alias that was typed, when one was: `gs` → `git status`. */
      readonly alias: string | null;
      /** `{query}` text for a saved command that takes it. */
      readonly query: string;
      readonly verdict: ShellVerdict | null;
      readonly stdin: StdinSource | 'clip-to-come' | null;
    }
  | { readonly kind: 'cd'; readonly id: 'cd'; readonly path: string }
  | { readonly kind: 'use'; readonly id: 'use'; readonly command: string }
  | { readonly kind: 'live'; readonly id: string; readonly run: LiveRun }
  | { readonly kind: 'history'; readonly id: string; readonly entry: ShellHistoryEntry }
  | { readonly kind: 'suggestion'; readonly id: string; readonly suggestion: ShellSuggestion };

export interface ShellSection {
  readonly id: 'action' | 'session' | 'pinned' | 'recent' | 'suggestions';
  readonly title: string;
  readonly rows: readonly ShellRow[];
}

export interface ShellRowsInput {
  readonly enabled: boolean;
  /** `chip` is `!`: commands run from here. `commands` is `@cmd`: the history, searched. */
  readonly scope: 'chip' | 'commands';
  readonly input: ShellInput;
  readonly verdict: ShellVerdict | null;
  readonly stdin: StdinSource | null;
  /** A command Ask wrote, offered as "Use". */
  readonly useCommand: string | null;
  /** The command being named (⌘K › Name it…), while the field holds its name. */
  readonly naming?: string | null;
  /** What the field holds — the name, while naming. */
  readonly text?: string;
  readonly runs: Runs;
  readonly history: readonly ShellHistoryEntry[];
  readonly suggestions: readonly ShellSuggestion[];
  /**
   * Entries found by the first word alone, for alias lookup: the history above is searched by
   * the whole text, and `gs -s` does not contain the alias `gs` as a command or alias would.
   */
  readonly aliases?: readonly ShellHistoryEntry[];
}

/** The alias `head` names, if the history holds one. */
export function aliasFor(head: string, history: readonly ShellHistoryEntry[]): ShellHistoryEntry | null {
  const wanted = head.toLowerCase();
  return history.find((e) => e.alias !== null && e.alias === wanted) ?? null;
}

export function buildShellSections(i: ShellRowsInput): ShellSection[] {
  if (!i.enabled) return [{ id: 'action', title: '', rows: [{ kind: 'enable', id: 'enable' }] }];
  if (i.naming) {
    return [{ id: 'action', title: '', rows: [{ kind: 'name', id: 'name', command: i.naming, alias: (i.text ?? '').trim() }] }];
  }

  const action: ShellRow[] = [];
  if (i.useCommand !== null) action.push({ kind: 'use', id: 'use', command: i.useCommand });
  if (i.scope === 'chip') {
    if (i.input.kind === 'cd') {
      action.push({ kind: 'cd', id: 'cd', path: i.input.path });
    } else if (i.input.kind === 'command') {
      const named = aliasFor(i.input.head, [...(i.aliases ?? []), ...i.history]);
      const expanded = named ? aliasCommand(named.command, i.input.rest) : null;
      action.push({
        kind: 'run',
        id: 'run',
        command: expanded ? expanded.command : i.input.command,
        alias: named ? i.input.head : null,
        query: expanded ? expanded.query : '',
        verdict: i.verdict,
        stdin: i.stdin,
      });
    } else if (i.input.kind === 'pipe' && i.input.command !== '') {
      action.push({
        kind: 'run',
        id: 'run',
        command: i.input.command,
        alias: null,
        query: '',
        verdict: i.verdict,
        stdin: i.stdin ?? 'clip-to-come',
      });
    }
  }

  const session = i.runs.map((run): ShellRow => ({ kind: 'live', id: run.runId, run }));
  const shownRuns = new Set(i.runs.map((r) => r.runId));
  const listed = i.history.filter((e) => e.lastRun === null || !shownRuns.has(e.lastRun.id));
  const pinned = listed.filter((e) => e.pinned).map((entry): ShellRow => ({ kind: 'history', id: `h:${entry.command}`, entry }));
  const recent = listed.filter((e) => !e.pinned).map((entry): ShellRow => ({ kind: 'history', id: `h:${entry.command}`, entry }));
  const known = new Set([...i.history.map((e) => e.command), ...i.runs.map((r) => r.command)]);
  const suggested = i.suggestions
    .filter((s) => !known.has(s.command))
    .map((suggestion): ShellRow => ({ kind: 'suggestion', id: `s:${suggestion.source}:${suggestion.command}`, suggestion }));

  const sections: ShellSection[] = [];
  if (action.length > 0) sections.push({ id: 'action', title: '', rows: action });
  if (session.length > 0) sections.push({ id: 'session', title: 'This session', rows: session });
  if (pinned.length > 0) sections.push({ id: 'pinned', title: 'Pinned', rows: pinned });
  if (recent.length > 0) sections.push({ id: 'recent', title: 'Recent', rows: recent });
  if (suggested.length > 0) sections.push({ id: 'suggestions', title: 'From your terminal history', rows: suggested });
  return sections;
}

export function flattenShell(sections: readonly ShellSection[]): ShellRow[] {
  return sections.flatMap((s) => s.rows);
}

/** The command a row is about, for ⌘E, ⌘⇧C, ⌘T, ⌥P and ⌥⌫. */
export function rowCommand(row: ShellRow): string | null {
  switch (row.kind) {
    case 'run':
    case 'use':
    case 'name':
      return row.command;
    case 'live':
      return row.run.command;
    case 'history':
      return row.entry.command;
    case 'suggestion':
      return row.suggestion.command;
    case 'cd':
    case 'enable':
      return null;
  }
}

/** The finished run a row shows the output of, if any — what ↵ pastes and `|` pipes on. */
export function rowRunId(row: ShellRow): string | null {
  if (row.kind === 'live') return row.run.exit !== null ? row.run.runId : null;
  if (row.kind === 'history') return row.entry.lastRun?.id ?? null;
  return null;
}

/**
 * Whether the run a row shows was given something Ask never reads, so ⌘↵ "Ask AI about it" is not
 * offered on it — Rust would refuse it (`Shell::ask_context`). A live run is told when it starts; a
 * history row by its last run's `stdinKind`.
 */
export function rowKeptFromAi(row: ShellRow): boolean {
  if (row.kind === 'live') return row.run.keptFromAi;
  if (row.kind === 'history') return stdinKeptFromAi(row.entry.lastRun?.stdinKind);
  return false;
}
