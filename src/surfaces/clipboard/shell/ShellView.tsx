/**
 * The `!` scope on screen: the list of commands and runs, and the pane beside it — the command
 * drawn fully visible, its risk, and its output as it streams.
 *
 * Everything it draws comes from `useShell`; the keys are that hook's. The rows use the panel's
 * own row classes so the scope reads as part of the window, not a terminal pasted into it.
 *
 * The output is drawn here and nowhere else — inside the panel, which keeps its screen-capture
 * exclusion (safety rule 9).
 */
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { destructiveActivation } from '../../../ui/DestructiveConfirmation';
import type { ShellHistoryEntry, ShellRunDetail, ShellUnseen, ShellVerdict } from '@dibs/api';
import { HIDDEN_OUTPUT, age, exitLabel, exitBadge, folderName, formatBytes, formatDuration, isRunning, stdinKeptFromAi, streamText, type LiveRun } from './runs';
import type { ShellRow } from './rows';
import type { Armed, ShellPane, UseShell } from './useShell';
import type { ShellAskState } from './useShellAsk';
import { commandFacts, hiddenCount, visibleOneLine, visibleSegments } from './visible';
import './shell.css';

export interface ShellViewProps {
  readonly shell: UseShell;
  readonly rowHeight: number;
  /** `shell.timeoutSecs`, for the running row's "stops in". */
  readonly timeoutSecs: number;
  /** The notice's "Turn on shell commands…": Rust's enable path, and macOS's own dialog. */
  readonly onTurnOn?: () => void;
  /** The notice's "Settings › Shell". */
  readonly onOpenSettings?: () => void;
}

/** The time, twice a second while anything is running — for elapsed times and "stops in". */
function useNow(ticking: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    setNow(Date.now());
    if (!ticking) return;
    const timer = setInterval(() => setNow(Date.now()), 500);
    return () => clearInterval(timer);
  }, [ticking]);
  return now;
}

export function ShellView({ shell, rowHeight, timeoutSecs, onTurnOn, onOpenSettings }: ShellViewProps) {
  const now = useNow(shell.rows.some((r) => r.kind === 'live' && isRunning(r.run)));
  const rowRefs = useRef<(HTMLDivElement | null)[]>([]);
  useEffect(() => {
    rowRefs.current[shell.selected]?.scrollIntoView?.({ block: 'nearest' });
  }, [shell.selected]);

  let flat = -1;
  return (
    <>
      <div className="dibs-hub-main dibs-hub-shell">
        <div className="dibs-hub-unified" role="listbox" aria-label="Shell commands">
          {shell.historyError !== null && <div className="dibs-hub-shell-error">{shell.historyError}</div>}
          {shell.sections.map((section) => (
            <div key={section.id} className="dibs-hub-group" role="group" aria-label={section.title || undefined}>
              {section.title !== '' && <div className="dibs-hub-groupheader">{section.title}</div>}
              {section.rows.map((row) => {
                flat += 1;
                const index = flat;
                return (
                  <div
                    key={`${row.kind}:${row.id}`}
                    ref={(el) => {
                      rowRefs.current[index] = el;
                    }}
                    className="dibs-row dibs-hub-row dibs-hub-shellrow"
                    role="option"
                    aria-selected={index === shell.selected}
                    data-kind={row.kind}
                    style={{ height: `${rowHeight}px` }}
                    onMouseDown={() => shell.select(index)}
                    onClick={() => shell.activate(index)}
                  >
                    <RowBody row={row} now={now} />
                  </div>
                );
              })}
            </div>
          ))}
          {shell.rows.length === 0 && (
            <div className="dibs-hub-shell-empty">
              No commands yet. Type one after <kbd>!</kbd> and press <kbd>↵</kbd>.
            </div>
          )}
        </div>
      </div>
      <aside className="dibs-hub-preview dibs-hub-shellpane" aria-label="Command and output">
        <div className="dibs-detail dibs-hub-shelldetail">
          {shell.ask !== null && <AskCard ask={shell.ask} />}
          <Pane
            pane={shell.pane}
            held={shell.held}
            timeoutSecs={timeoutSecs}
            now={now}
            onShowAll={shell.showAll}
            onTurnOn={onTurnOn}
            onOpenSettings={onOpenSettings}
          />
          {shell.menu !== null && (
            <div className="dibs-hub-shellmenu" role="menu" aria-label="Actions">
              {shell.menu.map((item, i) => (
                <div
                  key={item.id}
                  role="menuitem"
                  className="dibs-hub-shellmenu-item"
                  aria-selected={i === shell.menuSelected}
                  data-destructive={item.destructive || undefined}
                  onMouseDown={(e) => {
                    e.preventDefault();
                    item.run(destructiveActivation(e.nativeEvent, 'pointer'));
                  }}
                >
                  <span>{item.label}</span>
                  {item.keys !== null && <kbd>{item.keys}</kbd>}
                </div>
              ))}
            </div>
          )}
        </div>
      </aside>
    </>
  );
}

// ─── Rows ────────────────────────────────────────────────────────────────────

function RowBody({ row, now }: { readonly row: ShellRow; readonly now: number }) {
  switch (row.kind) {
    case 'enable':
      return (
        <div className="dibs-hub-shellline">
          <span className="dibs-row-kind dibs-hub-shellglyph" aria-hidden>
            !
          </span>
          <span className="dibs-hub-shellcmd dibs-hub-shellprose">Turn on shell commands</span>
          <span className="dibs-hub-shellmeta">↵</span>
        </div>
      );
    case 'name':
      return (
        <div className="dibs-hub-shellline">
          <span className="dibs-row-kind dibs-hub-shellglyph" aria-hidden>
            ★
          </span>
          <span className="dibs-hub-shellprose">{row.alias === '' ? 'Type a name for' : `Name “${row.alias}” for`}</span>
          <span className="dibs-hub-shellcmd">{visibleOneLine(row.command)}</span>
        </div>
      );
    case 'run':
      return (
        <div className="dibs-hub-shellline">
          <span className="dibs-row-kind dibs-hub-shellglyph" aria-hidden>
            ▶
          </span>
          {row.alias !== null && <span className="dibs-hub-shellalias">{row.alias} →</span>}
          <span className="dibs-hub-shellcmd" title={visibleOneLine(row.command)}>
            {visibleOneLine(row.command)}
          </span>
          {row.verdict !== null && <RiskBadge verdict={row.verdict} />}
          {row.stdin !== null && (
            <span className="dibs-hub-shellmeta">← {row.stdin === 'clip-to-come' ? 'a clip' : row.stdin.label}</span>
          )}
        </div>
      );
    case 'cd':
      return (
        <div className="dibs-hub-shellline">
          <span className="dibs-row-kind dibs-hub-shellglyph" aria-hidden>
            ⌂
          </span>
          <span className="dibs-hub-shellcmd dibs-hub-shellprose">
            Move to <code>{row.path === '' ? '~' : row.path}</code>
          </span>
          <span className="dibs-hub-shellmeta">no command runs</span>
        </div>
      );
    case 'use':
      return (
        <div className="dibs-hub-shellline">
          <span className="dibs-row-kind dibs-hub-shellglyph" aria-hidden>
            ✦
          </span>
          <span className="dibs-hub-shellprose">Use</span>
          <span className="dibs-hub-shellcmd">{visibleOneLine(row.command)}</span>
          <span className="dibs-hub-shellmeta">from Ask</span>
        </div>
      );
    case 'live':
      return <RunLine run={row.run} now={now} />;
    case 'history':
      return <HistoryLine entry={row.entry} now={now} />;
    case 'suggestion':
      return (
        <div className="dibs-hub-shellline">
          <span className="dibs-row-kind dibs-hub-shellglyph" aria-hidden>
            ↺
          </span>
          <span className="dibs-hub-shellcmd">{visibleOneLine(row.suggestion.command)}</span>
          <span className="dibs-hub-shellmeta">
            {row.suggestion.source === 'atuin' ? 'Atuin' : 'shell history'}
            {row.suggestion.at !== null ? ` · ${age(row.suggestion.at * 1000, now)}` : ''}
          </span>
        </div>
      );
  }
}

function RunLine({ run, now }: { readonly run: LiveRun; readonly now: number }) {
  const running = isRunning(run);
  const lastLine = run.hidden ? HIDDEN_OUTPUT : (run.stdoutTail?.text ?? run.stdout).trimEnd().split('\n').pop() ?? '';
  return (
    <div className="dibs-hub-shellline">
      <StatusGlyph run={run} />
      <span className="dibs-hub-shellcmd">{visibleOneLine(run.command)}</span>
      <span className="dibs-hub-shellfirst">{lastLine}</span>
      <span className="dibs-hub-shellmeta">
        {running ? formatDuration(now - run.startedAt) : run.exit ? formatDuration(run.exit.exit.ms) : ''}
      </span>
    </div>
  );
}

function HistoryLine({ entry, now }: { readonly entry: ShellHistoryEntry; readonly now: number }) {
  const last = entry.lastRun;
  return (
    <div className="dibs-hub-shellline">
      <span className="dibs-row-kind dibs-hub-shellglyph" aria-hidden data-pinned={entry.pinned || undefined}>
        {entry.pinned ? '★' : '!'}
      </span>
      {entry.alias !== null && <span className="dibs-hub-shellalias">{entry.alias}</span>}
      <span className="dibs-hub-shellcmd">{visibleOneLine(entry.command)}</span>
      {last !== null && <span className="dibs-hub-shellfirst">{last.firstLine}</span>}
      {last !== null && (
        <span className="dibs-hub-shellmeta" title={`Ran in ${last.cwd}`}>
          {folderName(last.cwd)} · <span data-exit={exitBadge(last.exit)}>{exitLabel(last.exit)}</span>{' '}
          {formatDuration(last.exit.ms)} · {age(last.startedAt, now)}
        </span>
      )}
    </div>
  );
}

function StatusGlyph({ run }: { readonly run: LiveRun }) {
  if (run.failed !== null) {
    return (
      <span className="dibs-row-kind dibs-hub-shellglyph" data-exit="failed" aria-label="could not start">
        ✗
      </span>
    );
  }
  if (run.exit === null) {
    return (
      <span className="dibs-row-kind dibs-hub-shellglyph dibs-hub-shellspin" aria-label="running">
        ◌
      </span>
    );
  }
  const badge = exitBadge(run.exit.exit);
  return (
    <span className="dibs-row-kind dibs-hub-shellglyph" data-exit={badge} aria-label={exitLabel(run.exit.exit)}>
      {badge === 'ok' ? '✓' : '✗'}
    </span>
  );
}

const RISK_LABEL: Readonly<Record<ShellVerdict['risk'], string | null>> = {
  normal: null,
  interactive: 'Opens in terminal',
  opaque: 'Can’t be read in full',
  destructive: 'Destructive',
  lure: 'Looks like a lure',
};

function RiskBadge({ verdict }: { readonly verdict: ShellVerdict }) {
  const label = RISK_LABEL[verdict.risk];
  if (label === null) return null;
  return (
    <span className="dibs-hub-shellrisk" data-risk={verdict.risk} title={verdict.reasons.join('\n')}>
      {label}
    </span>
  );
}

// ─── The pane ────────────────────────────────────────────────────────────────

/**
 * A command, every character visible: line breaks as `↵` and a break, hidden ones as marks, long
 * padding as a counted mark — and, under it, how long it is and how many lines.
 */
export function VisibleCommand({ command, label = 'The command, as it will run' }: { readonly command: string; readonly label?: string }) {
  return (
    <>
      <VisibleText text={command} label={label} />
      <p className="dibs-hub-shellfacts">{commandFacts(command).text}</p>
    </>
  );
}

function VisibleText({ text, label }: { readonly text: string; readonly label: string }) {
  return (
    <pre className="dibs-hub-shellvisible" aria-label={label}>
      {visibleSegments(text).map((s, i) => {
        switch (s.kind) {
          case 'text':
            return <span key={i}>{s.text}</span>;
          case 'newline':
            return (
              <span key={i}>
                <span className="dibs-hub-shellmark" title="line break — the next line runs too">
                  ↵
                </span>
                {'\n'}
              </span>
            );
          case 'tab':
            return (
              <span key={i} className="dibs-hub-shellmark" title="tab">
                ⇥
              </span>
            );
          case 'blanks':
            return (
              <span key={i} className="dibs-hub-shellmark" data-hidden title={`${s.count} blanks in a row — text after them could sit out of sight`}>
                ␣×{s.count}
              </span>
            );
          case 'hidden':
            return (
              <span key={i} className="dibs-hub-shellmark" data-hidden title={`${s.name} (U+${s.code.toString(16).toUpperCase().padStart(4, '0')})`}>
                {s.mark}
              </span>
            );
        }
      })}
    </pre>
  );
}

function Reasons({ verdict }: { readonly verdict: ShellVerdict }) {
  if (verdict.reasons.length === 0) return null;
  return (
    <ul className="dibs-hub-shellreasons" data-risk={verdict.risk}>
      {verdict.reasons.map((r) => (
        <li key={r}>{r}</li>
      ))}
    </ul>
  );
}

/** The verdict, said before the command it is about — read first, then the command. */
function ArmedBanner({ armed }: { readonly armed: Armed }) {
  const key = armed.trigger === 'rerun' ? '⌘R' : armed.trigger === 'terminal' ? '⌘T' : '↵';
  return (
    <div className="dibs-hub-shellarmed" data-risk={armed.verdict.risk} role="alert">
      <strong>
        Press {key} again to {armed.terminal ? 'open it in the terminal, where it runs' : 'run it'}.
      </strong>{' '}
      {armed.note ??
        (armed.provenance === 'paste'
          ? 'It was pasted, so read it first.'
          : armed.provenance === 'ai'
            ? 'Ask wrote it, so read it first.'
            : armed.provenance === 'clip'
              ? 'It came from a clip, so read it first.'
              : 'Read it first.')}{' '}
      ⎋ cancels.
      <Reasons verdict={armed.verdict} />
    </div>
  );
}

/** Text the command would use that is not in the field, in full — above the command, before its second ↵. */
function Unseen({ unseen, filled }: { readonly unseen: readonly ShellUnseen[]; readonly filled: readonly string[] }) {
  if (unseen.length === 0) return null;
  let argument = 0;
  return (
    <div className="dibs-hub-shellunseen">
      {unseen.map((u, i) => {
        const placeholder = u.source === 'argument' ? filled[argument++] ?? null : null;
        return (
          <section key={`${u.label}:${i}`} data-source={u.source}>
            <p className="dibs-hub-shellwarn">{unseenTitle(u, placeholder)}</p>
            <VisibleText text={u.text} label={`What it would also use: ${u.label}`} />
            <p className="dibs-hub-shellfacts">
              {formatBytes(u.bytes)} · {u.lines} line{u.lines === 1 ? '' : 's'} — all of it is shown
            </p>
          </section>
        );
      })}
    </div>
  );
}

function unseenTitle(u: ShellUnseen, placeholder: string | null): string {
  switch (u.source) {
    case 'clip':
      return 'It runs this clip as code — it is not in the field:';
    case 'run':
      return 'It runs this output of an earlier command as code — it is not in the field:';
    case 'clipboard':
      return 'It runs what is on the clipboard — this, which is not in the field:';
    case 'argument':
      return `${u.label}${placeholder !== null ? ` (${placeholder})` : ''} — handed to it as data, never as part of the command:`;
  }
}

function Pane({
  pane,
  held,
  timeoutSecs,
  now,
  onShowAll,
  onTurnOn,
  onOpenSettings,
}: {
  readonly pane: ShellPane;
  readonly held: string | null;
  readonly timeoutSecs: number;
  readonly now: number;
  readonly onShowAll: (runId: string) => void;
  readonly onTurnOn?: (() => void) | undefined;
  readonly onOpenSettings?: (() => void) | undefined;
}) {
  switch (pane.kind) {
    case 'empty':
      return (
        <p className="dibs-hub-shellnote">
          Type a command after <kbd>!</kbd> and press <kbd>↵</kbd>. It runs in the folder on the right of the field.
        </p>
      );
    case 'enable':
      return (
        <section className="dibs-hub-shellenable">
          <h3>Run shell commands from here</h3>
          <p>
            Type <kbd>!</kbd>, then a command, and press <kbd>↵</kbd>. The output shows here; <kbd>↵</kbd> again
            pastes it.
          </p>
          <p className="dibs-hub-shellwarn">
            Commands run as you, with Dibs’s privacy permissions: anything you have allowed Dibs — Accessibility,
            Full Disk Access, your files and folders — a command can use too.
          </p>
          <p>
            Dibs never types a password; commands that need one, or a terminal, open in your terminal app. Their
            history is kept in <code>commands.db</code> beside your clips, as plain text only you can read, with secrets
            taken out. It is never synced, and Erase everything erases it.
          </p>
          <p>
            <kbd>↵</kbd> turns shell commands on. You can turn them off in Settings › Shell.
          </p>
          {/* Right where it says they are off: the same native dialog as ↵ and Settings'
              switch (`shell_enable`). The field keeps the keyboard until the dialog takes it. */}
          <div className="dibs-hub-shellenable-actions">
            {onTurnOn && (
              <button
                type="button"
                className="dibs-hub-shellenable-on"
                tabIndex={-1}
                onMouseDown={(e) => e.preventDefault()}
                onClick={onTurnOn}
              >
                Turn on shell commands…
              </button>
            )}
            {onOpenSettings && (
              <button
                type="button"
                className="dibs-hub-shellenable-settings"
                tabIndex={-1}
                onMouseDown={(e) => e.preventDefault()}
                onClick={onOpenSettings}
              >
                Settings › Shell
              </button>
            )}
          </div>
        </section>
      );
    case 'name':
      return (
        <section>
          <VisibleCommand command={pane.command} />
          <p className="dibs-hub-shellnote">
            {pane.alias === ''
              ? 'Type a short name — letters, digits, - and _ — then ↵. Typing ! and the name runs it; what follows the name goes where the command says {query}, or after it.'
              : `↵ names it “${pane.alias.toLowerCase()}”: !${pane.alias.toLowerCase()} runs it. A named command is pinned.`}{' '}
            ⎋ cancels.
          </p>
        </section>
      );
    case 'cd':
      return (
        <p className="dibs-hub-shellnote">
          <kbd>↵</kbd> moves the folder to <code>{pane.path === '' ? '~' : pane.path}</code>. No command runs.
        </p>
      );
    case 'use':
      return (
        <section>
          <VisibleCommand command={pane.command} />
          <p className="dibs-hub-shellnote">
            <kbd>↵</kbd> puts it in the field. It does not run: Ask wrote it, so read it, and <kbd>↵</kbd> twice runs it.
          </p>
        </section>
      );
    case 'suggestion':
      return (
        <section>
          <VisibleCommand command={pane.suggestion.command} />
          <p className="dibs-hub-shellnote">
            From your {pane.suggestion.source === 'atuin' ? 'Atuin history' : 'shell history file'}
            {pane.suggestion.cwd ? `, in ${pane.suggestion.cwd}` : ''}. <kbd>↵</kbd> puts it in the field.
            {pane.suggestion.redacted ? ' A secret was taken out of it — put it back before you run it.' : ''}
          </p>
        </section>
      );
    case 'run': {
      const { row, armed } = pane;
      const command = armed?.command ?? row.command;
      const hidden = hiddenCount(command);
      return (
        <section>
          {row.alias !== null && (
            <p className="dibs-hub-shellnote">
              <code>{row.alias}</code> is your name for this command.
            </p>
          )}
          {/* The verdict first, then what it would run unseen, then the command itself. */}
          {armed !== null ? <ArmedBanner armed={armed} /> : row.verdict !== null && <Reasons verdict={row.verdict} />}
          {hidden > 0 && (
            <p className="dibs-hub-shellwarn">
              It has {hidden} invisible character{hidden === 1 ? '' : 's'}, marked below.
            </p>
          )}
          {armed !== null && <Unseen unseen={armed.unseen} filled={armed.filled} />}
          <VisibleCommand command={command} />
          {held !== null && held === row.command && (
            <p className="dibs-hub-shellnote">
              Held here: the field holds one line, and this is {commandFacts(held).lines} — every one of them runs. ⌫ or ⎋ drops it.
            </p>
          )}
          {row.stdin !== null && (
            <p className="dibs-hub-shellnote">
              Input:{' '}
              {row.stdin === 'clip-to-come'
                ? 'the clip under the cursor, or the newest'
                : row.stdin.kind === 'clip'
                  ? `the clip “${row.stdin.label}”`
                  : `the output of \`${row.stdin.label}\``}
            </p>
          )}
          {armed !== null ? null : row.verdict?.interactive ? (
            <p className="dibs-hub-shellnote">
              <kbd>↵</kbd> opens it in your terminal — {row.verdict.interactive} needs one.
            </p>
          ) : (
            <p className="dibs-hub-shellnote">
              <kbd>↵</kbd> runs it · <kbd>⌥S</kbd> runs it without saving it · <kbd>⌘T</kbd> in the terminal ·{' '}
              <kbd>⌘↵</kbd> asks AI for a command that does what you typed
            </p>
          )}
        </section>
      );
    }
    case 'live':
      return <LivePane run={pane.run} detail={pane.detail} armed={pane.armed} timeoutSecs={timeoutSecs} now={now} onShowAll={onShowAll} />;
    case 'history':
      return <HistoryPane entry={pane.entry} detail={pane.detail} armed={pane.armed} now={now} />;
  }
}

function Output({ stdout, stderr }: { readonly stdout: string; readonly stderr: string }) {
  if (stdout === '' && stderr === '') return <p className="dibs-hub-shellnote">No output.</p>;
  return (
    <pre className="dibs-hub-shellout" tabIndex={-1}>
      {stdout}
      {stderr !== '' && <span className="dibs-hub-shellstderr">{stdout !== '' && !stdout.endsWith('\n') ? '\n' : ''}{stderr}</span>}
    </pre>
  );
}

function LivePane({
  run,
  detail,
  armed,
  timeoutSecs,
  now,
  onShowAll,
}: {
  readonly run: LiveRun;
  readonly detail: ShellRunDetail | null;
  readonly armed: Armed | null;
  readonly timeoutSecs: number;
  readonly now: number;
  readonly onShowAll: (runId: string) => void;
}) {
  const running = isRunning(run);
  const elapsed = now - run.startedAt;
  const left = Math.round(timeoutSecs - elapsed / 1000);
  const stdout = detail ? detail.stdout : streamText(run.stdout, run.stdoutTail);
  const stderr = detail ? detail.stderr : streamText(run.stderr, run.stderrTail);
  return (
    <section>
      {armed !== null && <ArmedBanner armed={armed} />}
      {armed !== null && <Unseen unseen={armed.unseen} filled={armed.filled} />}
      <VisibleCommand command={run.command} />
      <p className="dibs-hub-shellstatus">
        {run.cwd.display}
        {run.stdin !== null &&
          ` · input: ${run.stdin.kind === 'clip' ? (run.stdin.label === '' ? 'a hidden clip' : `the clip “${run.stdin.label}”`) : `the output of \`${run.stdin.label}\``}`}
        {' · '}
        {run.failed !== null ? (
          <span data-exit="failed">{run.failed}</span>
        ) : running ? (
          <span>
            {run.background !== null
              ? `the shell ended (${run.background.code !== null ? `exit ${run.background.code}` : `signal ${run.background.signal ?? '?'}`}) but left a job running in the background — still running ${formatDuration(elapsed)}`
              : `running ${formatDuration(elapsed)}`}
            {left <= 30 && left > 0 ? ` · stops in ${left}s (⌘K › Keep running)` : ''}
          </span>
        ) : run.exit ? (
          <span data-exit={exitBadge(run.exit.exit)}>
            {exitLabel(run.exit.exit)} in {formatDuration(run.exit.exit.ms)}
            {!run.exit.recorded ? ' · not saved' : ''}
          </span>
        ) : null}
      </p>
      {run.hidden ? <p className="dibs-hub-shellnote">{HIDDEN_OUTPUT}</p> : <Output stdout={stdout} stderr={stderr} />}
      {run.exit?.outputCut && detail === null && !run.hidden && (
        <button type="button" className="dibs-button dibs-hub-shellshowall" onClick={() => onShowAll(run.runId)}>
          Show all ({formatBytes(run.exit.outputBytes)})
        </button>
      )}
      <Hints running={running} done={run.exit !== null} askable={!run.keptFromAi} />
    </section>
  );
}

function HistoryPane({
  entry,
  detail,
  armed,
  now,
}: {
  readonly entry: ShellHistoryEntry;
  readonly detail: ShellRunDetail | null;
  readonly armed: Armed | null;
  readonly now: number;
}) {
  const last = entry.lastRun;
  return (
    <section>
      {armed !== null && <ArmedBanner armed={armed} />}
      {armed !== null && <Unseen unseen={armed.unseen} filled={armed.filled} />}
      {entry.provenance !== 'typed' && entry.provenance !== 'history' && (
        <p className="dibs-hub-shellnote">
          {entry.provenance === 'paste' ? 'It was pasted' : entry.provenance === 'ai' ? 'Ask wrote it' : entry.provenance === 'clip' ? 'It came from a clip' : 'It came from your terminal’s history'}
          {entry.provenance === 'imported' ? '.' : ' — it still asks for a second ↵.'}
        </p>
      )}
      <VisibleCommand command={entry.command} />
      {last === null ? (
        <p className="dibs-hub-shellnote">
          Pinned{entry.alias ? ` as ${entry.alias}` : ''}, never run. <kbd>↵</kbd> puts it in the field, and{' '}
          <kbd>↵</kbd> there runs it.
        </p>
      ) : (
        <>
          <p className="dibs-hub-shellstatus">
            {last.cwd} · <span data-exit={exitBadge(last.exit)}>{exitLabel(last.exit)}</span> in{' '}
            {formatDuration(last.exit.ms)} · {age(last.startedAt, now)} ago · ran {entry.runCount}×
          </p>
          {last.redacted && <p className="dibs-hub-shellwarn">A secret was taken out of it when it was saved.</p>}
          {last.outputPurged ? (
            <p className="dibs-hub-shellnote">Its output was erased after 30 days.</p>
          ) : detail === null ? (
            <p className="dibs-hub-shellnote">…</p>
          ) : hiddenOutput(detail) ? (
            <p className="dibs-hub-shellnote">{HIDDEN_OUTPUT}</p>
          ) : (
            <Output stdout={detail.stdout} stderr={detail.stderr} />
          )}
          {last.outputCut && detail !== null && !hiddenOutput(detail) && (
            <p className="dibs-hub-shellnote">
              Only its start and end were kept, of {formatBytes(detail.outputBytes)}. <kbd>⌘R</kbd> runs it again for
              all of it.
            </p>
          )}
          {detail !== null && detail.thread.length > 1 && <Thread runs={detail.thread} current={last.id} />}
          <Hints running={false} done askable={!stdinKeptFromAi(last.stdinKind) && !(detail !== null && hiddenOutput(detail))} />
        </>
      )}
    </section>
  );
}

/** What a hide left of a recorded run's output (`shell::store::is_hidden_output`). */
function hiddenOutput(detail: ShellRunDetail): boolean {
  return detail.stdout === HIDDEN_OUTPUT && detail.stderr === '';
}

function Thread({ runs, current }: { readonly runs: ShellRunDetail['thread']; readonly current: string }) {
  return (
    <ol className="dibs-hub-shellthread" aria-label="Piped from">
      {runs.map((r) => (
        <li key={r.id} data-current={r.id === current || undefined}>
          <code>{visibleOneLine(r.command)}</code> <span data-exit={exitBadge(r.exit)}>{exitLabel(r.exit)}</span>
        </li>
      ))}
    </ol>
  );
}

/** `askable` is false on a run given a clip Ask never reads: Rust refuses its ⌘↵ (AGENTS.md §1.1). */
function Hints({ running, done, askable }: { readonly running: boolean; readonly done: boolean; readonly askable: boolean }): ReactNode {
  if (running) {
    return (
      <p className="dibs-hub-shellnote">
        <kbd>⌃C</kbd> stops it · <kbd>⎋</kbd> hides Dibs and it keeps running
      </p>
    );
  }
  if (!done) return null;
  return (
    <p className="dibs-hub-shellnote">
      <kbd>↵</kbd> pastes the output · <kbd>⌘C</kbd> copies it · <kbd>|</kbd> pipes it on · <kbd>⌘R</kbd> again ·{' '}
      {askable && (
        <>
          <kbd>⌘↵</kbd> asks AI ·{' '}
        </>
      )}
      <kbd>⌘K</kbd> more
    </p>
  );
}

function AskCard({ ask }: { readonly ask: ShellAskState }) {
  return (
    <section className="dibs-hub-shellask" aria-live="polite">
      <h4>
        {ask.request.title}
        {ask.via !== null && <span className="dibs-hub-shellmeta"> · {ask.via}</span>}
      </h4>
      {ask.blocked !== null ? (
        <p className="dibs-hub-shellwarn">{ask.blocked}</p>
      ) : ask.error !== null ? (
        <p className="dibs-hub-shellwarn">{ask.error}</p>
      ) : (
        <pre className="dibs-hub-shellanswer">{ask.answer === '' && ask.streaming ? '…' : ask.answer}</pre>
      )}
      {ask.command !== null && (
        <p className="dibs-hub-shellnote">
          The command in it is the “Use” row: <kbd>↵</kbd> there puts it in the field. ⎋ closes this.
        </p>
      )}
    </section>
  );
}
