/**
 * The `!` scope's chips in the search row — the scope itself, what is piped in, and the folder —
 * and its hints in the footer.
 *
 * The chip is the only sign that ↵ will *run* something rather than paste a clip, so it is drawn
 * where the eye already is, at the start of the field, and it reads `!` — the key that made it.
 */
import type { ShellCwd } from '@dibs/api';
import type { StdinSource } from './runs';
import type { ShellRow } from './rows';

export function ShellChip({ label }: { readonly label: string }) {
  return (
    <span className="dibs-hub-scopechip" data-scope={label.toLowerCase()} title={`${label} — Backspace leaves it`}>
      {label === 'Shell' ? '!' : label}
    </span>
  );
}

export function StdinChip({ stdin }: { readonly stdin: StdinSource }) {
  const label = stdin.label.length > 28 ? `${stdin.label.slice(0, 27)}…` : stdin.label;
  return (
    <span className="dibs-hub-stdinchip" title={stdin.kind === 'clip' ? `Input: the clip “${stdin.label}”` : `Input: the output of ${stdin.label}`}>
      {stdin.kind === 'clip' ? '⎘' : '|'} {label}
    </span>
  );
}

const ORIGIN: Readonly<Record<ShellCwd['origin'], string>> = {
  finder: 'from the Finder window in front',
  terminal: 'from the terminal in front',
  lastUsed: 'where the last command ran',
  home: 'your home folder',
  chosen: 'chosen with cd',
};

export function CwdChip({ cwd }: { readonly cwd: ShellCwd }) {
  return (
    <span className="dibs-hub-cwdchip" title={`Runs in ${cwd.path} — ${ORIGIN[cwd.origin]}. !cd changes it.`}>
      {cwd.display}
    </span>
  );
}

/** The footer's keys for the selected row — only ones that row can use (AGENTS.md §1.1). */
export function ShellHints({ row }: { readonly row: ShellRow | undefined }) {
  if (row === undefined) return null;
  const hint = (keys: string, what: string) => (
    <span className="dibs-hub-hint" key={keys}>
      <kbd>{keys}</kbd> {what}
    </span>
  );
  switch (row.kind) {
    case 'enable':
      return <span className="dibs-hub-hints">{hint('↵', 'turn on shell commands')}</span>;
    case 'run':
      return (
        <span className="dibs-hub-hints">
          {hint('↵', row.verdict?.interactive ? 'open in terminal' : 'run')}
          {hint('⌥S', 'run, unsaved')}
          {hint('⌘T', 'terminal')}
          {hint('⌘↵', 'ask AI')}
        </span>
      );
    case 'cd':
      return <span className="dibs-hub-hints">{hint('↵', 'move the folder')}</span>;
    case 'name':
      return <span className="dibs-hub-hints">{hint('↵', 'save the name')}{hint('⎋', 'cancel')}</span>;
    case 'use':
    case 'suggestion':
      return <span className="dibs-hub-hints">{hint('↵', 'put in the field')}{hint('⌘T', 'terminal')}</span>;
    case 'live':
      return row.run.exit === null && row.run.failed === null ? (
        <span className="dibs-hub-hints">
          {hint('⌃C', 'stop')}
          {hint('⎋', 'hide, keep running')}
          {hint('⌘K', 'actions')}
        </span>
      ) : (
        <span className="dibs-hub-hints">
          {hint('↵', 'paste output')}
          {hint('⌘C', 'copy')}
          {hint('⌘R', 'again')}
          {hint('|', 'pipe on')}
          {hint('⌘K', 'actions')}
        </span>
      );
    case 'history':
      return (
        <span className="dibs-hub-hints">
          {hint('↵', row.entry.lastRun === null ? 'put in the field' : 'paste output')}
          {hint('⌘R', 'run again')}
          {hint('⌘E', 'edit')}
          {hint('⌘K', 'actions')}
        </span>
      );
  }
}
