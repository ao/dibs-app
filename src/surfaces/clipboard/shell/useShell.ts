/**
 * The `!` scope: the chip, the list, the runs, and every key — one hook, so `ClipboardSurface`
 * only has to say when the scope is up and where its keys go.
 *
 * ## The safety rules this file keeps
 *
 * - **Nothing runs without ↵ on a fully visible command** (rule 1). The Run row and the pane draw
 *   the command through `visible.ts`; a saved command's placeholders are filled by Rust and shown
 *   before anything runs (the first ↵ fills, the second runs).
 * - **A second ↵** (rule 2) for a command that came from a paste, a clip or AI, spans lines,
 *   carries hidden characters, or that `classify` flags — the first ↵ is `shell_arm`, which judges
 *   it as it will really run (its stored provenance, what is piped into it, the clipboard it
 *   reads) and hands back a one-shot token; the pane says why above the command, and shows in
 *   full anything it would run that the field does not. The second ↵ carries the token, and Rust
 *   refuses a run without it (`Shell::start`). Any edit disarms; a held ↵ is not a second one.
 * - **Where a command came from never gets better** (rule 2): a paste, a drop, an autocorrect
 *   (`beforeinput`'s input types) makes it foreign until a run or a hide starts afresh — emptying
 *   the field and ⌘Z bring nothing back as typed; a pin and an edit keep the row's provenance.
 * - **A command of several lines is held, not typed**: the field cannot hold a line break, so a
 *   pasted or edited multi-line command is kept here and drawn in full, line by line, in the pane.
 * - **Interactive commands go to the terminal** (rule 5): ↵ on one is ⌘T.
 * - **⌥S** runs without a record (rule 8). **⌘↵** is the only way output reaches Ask.
 *
 * ## Keys
 *
 * ↵ run / paste the output · ⌘C copy the output · ⌘⇧C copy the command · ⌘R run again (its own
 * folder) · ⌘E edit · ⌥P pin · ⌥⌫ delete (twice) · ⌘K actions · ⌘T terminal · ⌃C stop ·
 * ⌘↵ ask · `|` on a finished run: pipe its output on · ⎋ hides Dibs; the command keeps running.
 * ⌥P, ⌥⌫ and ⌥S are the user's own `hotkey.pin`, `hotkey.delete` and `hotkey.secret`.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent as ReactKeyboardEvent } from 'react';
import type {
  ShellCwd,
  ShellUnseen,
  ShellHistoryEntry,
  ShellProvenance,
  ShellRunDetail,
  ShellStdin,
  ShellSuggestion,
  ShellVerdict,
} from '@dibs/api';
import {
  destructiveActivation,
  destructiveKeyboardDecisionIsFresh,
  useDestructiveConfirmation,
  type DestructiveActivation,
} from '../../../ui/DestructiveConfirmation';
import { INFO_TOAST_DURATION_MS } from '../../../ui/Toast';
import { onDibsEvent } from '../../../ipc/events';
import { isImeKeystroke, matchesChord, parseAccelerator, type KeyEventLike } from '../accelerator';
import { copyText } from '../clipboardIpc';
import { opensShellChip } from '../prefix';
import { buildShellSections, flattenShell, rowCommand, rowKeptFromAi, rowRunId, type ShellRow, type ShellSection } from './rows';
import { applyEvent, hideRuns, isRunning, type LiveRun, type Runs, type StdinSource } from './runs';
import { commandRequest, runRequest } from './shellAsk';
import * as ipc from './shellIpc';
import { hasPlaceholder, parseShellInput } from './shellInput';
import { useShellAsk, type ShellAskState } from './useShellAsk';

export type ShellScope = 'chip' | 'commands' | null;

/** `beforeinput` types that put text in the field the user did not type key by key. */
const FOREIGN_INPUT = new Set([
  'insertFromPaste',
  'insertFromPasteAsQuotation',
  'insertFromDrop',
  'insertFromYank',
  'insertReplacementText',
  'insertLink',
]);

export interface ShellOptions {
  /** `shell.enabled`. */
  readonly enabled: boolean;
  /** The `!` chip, which the surface holds because the field's routing reads it first. */
  readonly chip: boolean;
  readonly setChip: (on: boolean) => void;
  /** The field's whole text. */
  readonly fieldText: string;
  /** All is the tab on screen — the only place the scope exists. */
  readonly inAll: boolean;
  /** Whether `!` may make the chip now: All, with nothing modal over it. */
  readonly chipAllowed: boolean;
  /** Replace what the field holds (the query follows). */
  readonly setFieldText: (text: string) => void;
  /** The clip `!|` pipes in: the one the cursor was on, else the newest. */
  readonly clipForPipe: () => StdinSource | null;
  readonly accelerators: { readonly pin: string; readonly remove: string; readonly secret: string };
  readonly notify: (message: string, variant?: 'info' | 'error') => number;
  /** Identity of the toast currently visible, or `null`; read synchronously on the second press. */
  readonly currentToastIdentity: () => number | null;
  /** Hide the window. */
  readonly close: () => void;
  /**
   * ⎋ with nothing of the shell's own left to peel — the hub's next layer (design G8: the text,
   * then the chip, then the window). Without it, ⎋ closes the window, as it did.
   */
  readonly escape?: () => void;
  readonly turnOn: () => void;
  /** Paste a run's stdout the way a clip is pasted — the surface's toasts and refusals. */
  readonly pasteRun: (runId: string) => void;
  readonly aiEnabled: boolean;
  readonly settings: Readonly<Record<string, unknown>>;
}

/** What the pane shows for the selected row. */
export type ShellPane =
  | { readonly kind: 'enable' }
  | { readonly kind: 'name'; readonly command: string; readonly alias: string }
  | { readonly kind: 'run'; readonly row: Extract<ShellRow, { kind: 'run' }>; readonly armed: Armed | null }
  | { readonly kind: 'cd'; readonly path: string }
  | { readonly kind: 'use'; readonly command: string }
  | { readonly kind: 'live'; readonly run: LiveRun; readonly detail: ShellRunDetail | null; readonly armed: Armed | null }
  | { readonly kind: 'history'; readonly entry: ShellHistoryEntry; readonly detail: ShellRunDetail | null; readonly armed: Armed | null }
  | { readonly kind: 'suggestion'; readonly suggestion: ShellSuggestion }
  | { readonly kind: 'empty' };

/** A run waiting for its second ↵ (or ⌘R). */
export interface Armed {
  readonly rowId: string;
  /** What was typed or chosen; any change to it disarms. */
  readonly source: string;
  /** What will run — placeholders filled. */
  readonly command: string;
  readonly provenance: ShellProvenance;
  readonly verdict: ShellVerdict;
  /** The key that armed it, and so the key that runs it: ↵, ⌘R, or ⌘T. */
  readonly trigger: 'enter' | 'rerun' | 'terminal';
  readonly record: boolean;
  readonly cwd: string | null;
  /** Why a second press is owed when the verdict alone would not say: "its placeholders were filled". */
  readonly note: string | null;
  /** It goes to the terminal rather than running here — ⌘T, or a command that needs one. */
  readonly terminal: boolean;
  readonly stdin: StdinSource | null;
  /** What the second ↵ hands Rust (`Shell::arm`); `null` when Rust needs none. */
  readonly token: string | null;
  /** The one-use proof binding `args` to the clips Rust filled them from. */
  readonly expansionToken: string | null;
  /** A saved command's filled placeholders: `$1`, `$2`… */
  readonly args: readonly string[];
  /** Which placeholder each argument fills. */
  readonly filled: readonly string[];
  /** What it would run that the field does not show — drawn in full above the command. */
  readonly unseen: readonly ShellUnseen[];
  /** When it was armed, for `destructiveKeyboardDecisionIsFresh`. */
  readonly armedAt: number;
}

export interface MenuItem {
  readonly id: string;
  readonly label: string;
  readonly keys: string | null;
  readonly destructive?: boolean;
  readonly run: (activation?: DestructiveActivation) => void;
}

export interface UseShell {
  /** Which shell view is up, if one is. */
  readonly scope: ShellScope;
  /** The scope is on screen: its view replaces All's list, and its keymap All's. */
  readonly active: boolean;
  readonly chip: boolean;
  /** A saved command is being named: the field holds its name. */
  readonly naming: string | null;
  readonly cwd: ShellCwd | null;
  readonly stdin: StdinSource | null;
  readonly provenance: ShellProvenance;
  readonly sections: readonly ShellSection[];
  readonly rows: readonly ShellRow[];
  readonly selected: number;
  readonly select: (index: number) => void;
  readonly activate: (index: number) => void;
  readonly pane: ShellPane;
  readonly ask: ShellAskState | null;
  readonly menu: readonly MenuItem[] | null;
  readonly menuSelected: number;
  readonly historyError: string | null;
  readonly showAll: (runId: string) => void;
  /** The search field's own keys: the chip, Backspace on it, `!!`, `|`. */
  readonly onFieldKeyDown: (event: ReactKeyboardEvent<HTMLInputElement>) => void;
  /**
   * A paste into the field: the command is now foreign (rule 2). `true` when the scope took the
   * text itself — several lines, which the field cannot hold — and the field must not insert it.
   */
  readonly onFieldPaste: (text: string) => boolean;
  /** The field's `beforeinput`: a drop or an autocorrect makes the command foreign too. */
  readonly onFieldInput: (inputType: string) => void;
  /** A command of several lines, held for ↵ rather than in the field. */
  readonly held: string | null;
  /** The scope's keymap, subscribed by the surface while the scope is up. */
  readonly onKeyDown: (event: KeyboardEvent) => void;
  /** "Pipe into command…" from ⌘K: the chip, with this clip as stdin. */
  readonly pipeClip: (clip: StdinSource) => void;
  /** Take the chip and everything about the field away (a hide, a scope switch). */
  readonly reset: () => void;
}

/** The wire's stdin for a chip's source. */
function wireStdin(source: StdinSource | null): ShellStdin {
  return source === null ? { kind: 'none' } : source.kind === 'clip' ? { kind: 'clip', clipId: source.id } : { kind: 'run', runId: source.id };
}

/**
 * Where a row's command came from, for a re-run, an edit or a pin: the history's stored word (a
 * paste stays a paste), a session run's, Ask's, the user's terminal's — else `fallback`.
 */
function provenanceOf(row: ShellRow, fallback: ShellProvenance): ShellProvenance {
  switch (row.kind) {
    case 'history':
      return row.entry.provenance === 'typed' ? fallback : row.entry.provenance;
    case 'live':
      return row.run.provenance === 'typed' ? fallback : row.run.provenance;
    case 'use':
      return 'ai';
    case 'suggestion':
      return 'imported';
    default:
      return fallback;
  }
}

/** Whether ⌘C should be left to the field: it holds a selection the user is copying. */
function fieldHasSelection(): boolean {
  const el = document.activeElement;
  return el instanceof HTMLInputElement && el.selectionStart !== null && el.selectionStart !== el.selectionEnd;
}

function plain(e: { metaKey: boolean; ctrlKey: boolean; altKey: boolean }): boolean {
  return !e.metaKey && !e.ctrlKey && !e.altKey;
}

export function useShell(options: ShellOptions): UseShell {
  const opts = useRef(options);
  opts.current = options;
  const { enabled, chip, setChip, fieldText, inAll } = options;
  // The chip is the whole of the routing now (design G8): `!` typed into the unscoped field is
  // the Shell chip, and everything after it is the command. `@cmd` is the Dibs chip — one word,
  // one thing — so the hub never opens the `commands` scope; the history is searched under `!`.
  const scope = (!inAll ? null : chip ? 'chip' : null) as ShellScope;
  const text = chip ? fieldText : '';
  const active = scope !== null;

  const [provenance, setProvenance] = useState<ShellProvenance>('typed');
  const provenanceRef = useRef(provenance);
  provenanceRef.current = provenance;
  const [stdin, setStdin] = useState<StdinSource | null>(null);
  const [cwd, setCwd] = useState<ShellCwd | null>(null);
  const [runs, setRuns] = useState<Runs>([]);
  const [history, setHistory] = useState<ShellHistoryEntry[]>([]);
  const [historyError, setHistoryError] = useState<string | null>(null);
  const [found, setFound] = useState<ShellSuggestion[]>([]);
  const [verdict, setVerdict] = useState<{ command: string; provenance: ShellProvenance; verdict: ShellVerdict } | null>(null);
  const [selected, setSelected] = useState(0);
  const [armed, setArmed] = useState<Armed | null>(null);
  const [deleteArmed, setDeleteArmed] = useState<{ readonly command: string; readonly toast: number } | null>(null);
  const deleteConfirmation = useDestructiveConfirmation(deleteArmed?.command ?? null);
  const [menuOpen, setMenuOpen] = useState(false);
  const [menuSelected, setMenuSelected] = useState(0);
  const [details, setDetails] = useState<Readonly<Record<string, ShellRunDetail>>>({});
  const [historyGen, setHistoryGen] = useState(0);
  /** The command being named, while the field holds its name (⌘K › Name it…). */
  const [naming, setNaming] = useState<string | null>(null);
  /** Where the command being named came from, for the pin naming makes. */
  const namingFrom = useRef<ShellProvenance>('history');
  /** A multi-line command, which the one-line field cannot hold. */
  const [held, setHeld] = useState<string | null>(null);
  const shellAsk = useShellAsk(options.aiEnabled, options.settings);

  const shellText = held !== null && text === '' ? held : text;
  const input = useMemo(() => parseShellInput(scope === 'chip' ? shellText : ''), [scope, shellText]);
  const historyQuery =
    naming !== null ? '' : scope === 'commands' ? text.trim() : input.kind === 'command' || input.kind === 'pipe' ? input.command : '';

  // ── What the list is made of ─────────────────────────────────────────

  useEffect(() => {
    if (!active || !enabled) return;
    let live = true;
    const timer = setTimeout(() => {
      ipc
        .shellHistory(historyQuery, 50)
        .then((entries) => {
          if (!live) return;
          setHistory(entries);
          setHistoryError(null);
        })
        .catch((err: unknown) => {
          if (!live) return;
          setHistory([]);
          setHistoryError(ipc.reason(err));
        });
      if (historyQuery.length >= 2 && scope === 'chip') {
        ipc
          .suggestions(historyQuery, 6)
          .then((s) => live && setFound(s))
          .catch(() => live && setFound([]));
      } else {
        setFound([]);
      }
    }, 50);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [active, enabled, historyQuery, historyGen, scope]);

  // The first word, looked up alone, so `gs -s` finds the alias `gs` (`rows.ts`'s `aliases`).
  const aliasHead =
    scope === 'chip' && input.kind === 'command' && /^[A-Za-z0-9_-]{1,24}$/.test(input.head) && input.head !== input.command
      ? input.head.toLowerCase()
      : null;
  const [aliasHits, setAliasHits] = useState<{ readonly head: string; readonly entries: readonly ShellHistoryEntry[] } | null>(null);
  useEffect(() => {
    if (!active || !enabled || aliasHead === null) return;
    let live = true;
    ipc
      .shellHistory(aliasHead, 10)
      .then((entries) => live && setAliasHits({ head: aliasHead, entries }))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [active, aliasHead, enabled]);

  // The folder chip, resolved once each time the chip opens.
  useEffect(() => {
    if (!chip || !enabled || cwd !== null) return;
    let live = true;
    ipc
      .shellCwd()
      .then((c) => live && setCwd(c))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [chip, cwd, enabled]);

  const sections = useMemo(
    () =>
      active
        ? buildShellSections({
            enabled,
            scope: scope ?? 'chip',
            input,
            verdict: null,
            stdin,
            useCommand: shellAsk.state?.command ?? null,
            naming,
            text,
            runs,
            history,
            suggestions: found,
            aliases: aliasHits !== null && aliasHits.head === aliasHead ? aliasHits.entries : [],
          })
        : [],
    [active, aliasHead, aliasHits, enabled, found, history, input, naming, runs, scope, shellAsk.state?.command, stdin, text],
  );

  // The Run row's command, classified as the user types (pure in Rust, so cheap).
  const runRow = sections.flatMap((s) => s.rows).find((r): r is Extract<ShellRow, { kind: 'run' }> => r.kind === 'run');
  const runCommandText = runRow?.command ?? null;
  useEffect(() => {
    if (runCommandText === null || !enabled) return;
    let live = true;
    const timer = setTimeout(() => {
      ipc
        .classifyCommand(runCommandText, provenance)
        .then((v) => live && setVerdict({ command: runCommandText, provenance, verdict: v }))
        .catch(() => {});
    }, 30);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [enabled, provenance, runCommandText]);

  const currentVerdict =
    verdict !== null && verdict.command === runCommandText && verdict.provenance === provenance ? verdict.verdict : null;
  const withVerdict = useMemo(
    () =>
      sections.map((s) =>
        s.id === 'action'
          ? { ...s, rows: s.rows.map((r) => (r.kind === 'run' ? { ...r, verdict: currentVerdict } : r)) }
          : s,
      ),
    [currentVerdict, sections],
  );
  const rows = useMemo(() => flattenShell(withVerdict), [withVerdict]);
  /** The cursor, kept inside the list when the list shrinks under it (a delete, a refetch). */
  const current = Math.min(selected, Math.max(0, rows.length - 1));
  const row: ShellRow | undefined = rows[current];

  // The destructive consent is visible only while its information toast is. A command selected
  // again after the toast vanished is a new decision and gets a new warning first.
  useEffect(() => {
    if (deleteArmed === null) return;
    const timer = setTimeout(() => setDeleteArmed(null), INFO_TOAST_DURATION_MS);
    return () => clearTimeout(timer);
  }, [deleteArmed]);
  // Consent is a lease on one toast identity. Every surface replaces the same toast slot, and the
  // synchronous identity check below also protects the interval before React installs this effect.
  const currentToast = options.currentToastIdentity();
  useEffect(() => {
    if (deleteArmed !== null && currentToast !== deleteArmed.toast) {
      deleteConfirmation.close();
      setDeleteArmed(null);
    }
  }, [currentToast, deleteArmed, deleteConfirmation.close]);
  // A warning names one selected command. Moving away ends it even if the cursor later returns.
  useEffect(() => {
    if (deleteArmed !== null && (row === undefined || rowCommand(row) !== deleteArmed.command)) setDeleteArmed(null);
  }, [deleteArmed, row]);

  // A new text is a new answer: the top again, nothing armed.
  useEffect(() => {
    moved.current = false;
    setSelected(0);
    setDeleteArmed(null);
    setMenuOpen(false);
  }, [text, scope]);
  // An armed run is for exactly what was armed: an edit, or moving away, disarms.
  useEffect(() => {
    if (armed === null) return;
    const still = row !== undefined && row.id === armed.rowId && rowCommand(row) === armed.source;
    if (!still) setArmed(null);
  }, [armed, row]);
  // Typing replaces a held command — and, like any edit of a foreign one, stays foreign. An emptied
  // field is *not* a fresh start: ⌘Z would bring a paste back as typed. A run or a hide is one.
  useEffect(() => {
    if (text !== '' && held !== null) setHeld(null);
  }, [held, text]);

  // The selected run's stored output, for the pane.
  const detailFor = row ? (row.kind === 'history' ? row.entry.lastRun?.id ?? null : null) : null;
  useEffect(() => {
    if (detailFor === null || details[detailFor] !== undefined) return;
    let live = true;
    const timer = setTimeout(() => {
      ipc
        .getRun(detailFor)
        .then((d) => {
          if (live && d) setDetails((prev) => ({ ...prev, [detailFor]: d }));
        })
        .catch(() => {});
    }, 40);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [detailFor, details]);

  // ── The window going away ─────────────────────────────────────────────

  const reset = useCallback(() => {
    setNaming(null);
    setHeld(null);
    setChip(false);
    setStdin(null);
    setArmed(null);
    setDeleteArmed(null);
    setMenuOpen(false);
    setProvenance('typed');
    setCwd(null);
    shellAsk.dismiss();
  }, [shellAsk]);

  const resetRef = useRef(reset);
  resetRef.current = reset;
  // The chip is All's: leaving All (⌘2, ⌘5) takes it away, as a hide does.
  useEffect(() => {
    if (!inAll && chip) resetRef.current();
  }, [chip, inAll]);
  useEffect(() => {
    const offs: (() => void)[] = [];
    let mounted = true;
    const keep = (p: Promise<() => void>) =>
      void p.then((unsubscribe) => {
        if (mounted) offs.push(unsubscribe);
        else unsubscribe();
      });
    keep(onDibsEvent('surface:hidden', () => resetRef.current()));
    // Erase everything takes this session's runs too: their blocks and output go from the panel,
    // as Rust stops what was running and forgets what it held (`Shell::erase`). A plain Clear
    // sends `history:cleared` but leaves commands.db intact, so it must leave these blocks alone.
    keep(
      onDibsEvent('shell:erased', () => {
        setRuns([]);
        setDetails({});
        setArmed(null);
        setHistory([]);
        setHistoryGen((g) => g + 1);
      }),
    );
    // A clip hidden while its runs are on screen (owner decision 2026-11-05): Rust has replaced what
    // every run given it printed (`shell::forget_output_given`) before telling the panel, so its list
    // is asked now, and those blocks lose their output here too, and show nothing more a run still
    // going prints; their stored detail and the history's first lines are fetched again, from what
    // Rust now holds. The chip's clip, if it is this one, goes: a hidden clip is never piped.
    keep(
      onDibsEvent('clip:updated', (clip) => {
        if ((clip.meta as { secret?: unknown } | null | undefined)?.secret !== true) return;
        setStdin((s) => (s?.kind === 'clip' && s.id === clip.id ? null : s));
        setRuns((prev) => hideRuns(prev, clip.id, new Set()));
        ipc
          .runsGivenClip(clip.id)
          .then(({ runIds }) => {
            if (!mounted || runIds.length === 0) return;
            const given = new Set(runIds);
            setRuns((prev) => hideRuns(prev, clip.id, given));
            setDetails((prev) => {
              const kept = Object.entries(prev).filter(([id]) => !given.has(id));
              return kept.length === Object.keys(prev).length ? prev : Object.fromEntries(kept);
            });
            setHistoryGen((g) => g + 1);
          })
          .catch(() => {});
      }),
    );
    return () => {
      mounted = false;
      for (const off of offs) off();
    };
  }, []);

  // ── Running ───────────────────────────────────────────────────────────

  const start = useCallback(
    (
      command: string,
      run: {
        provenance: ShellProvenance;
        token: string | null;
        expansionToken: string | null;
        args: readonly string[];
        record: boolean;
        cwd: string | null;
        source: StdinSource | null;
      },
    ) => {
      const o = opts.current;
      const source = run.source;
      const meta = { stdin: source, parentRunId: source?.kind === 'run' ? source.id : null, provenance: run.provenance };
      let first = true;
      ipc
        .runCommand(
          {
            command,
            cwd: run.cwd,
            stdin: wireStdin(source),
            provenance: run.provenance,
            token: run.token,
            args: [...run.args],
            expansionToken: run.expansionToken,
            record: run.record,
            parentRunId: meta.parentRunId,
          },
          (event) => {
            setRuns((prev) => applyEvent(prev, event, meta));
            if (event.kind === 'started' && first) {
              first = false;
              // Into the `!` scope, wherever the run started (⌘R from `@cmd` too), so the block
              // it makes is on screen.
              setChip(true);
              o.setFieldText('');
              setHeld(null);
              setStdin(null);
              setArmed(null);
              // The field is empty because it ran: what is typed next is typed.
              setProvenance('typed');
              setSelected(0);
            }
            if (event.kind === 'exit') setHistoryGen((g) => g + 1);
            if (event.kind === 'failed') o.notify(event.message, 'error');
          },
        )
        .catch((err: unknown) => o.notify(ipc.reason(err), 'error'));
    },
    [setChip],
  );

  const openTerminal = useCallback(
    (command: string, folder: string | null, provenance: ShellProvenance, token: string | null) => {
      const o = opts.current;
      ipc
        .openInTerminal({ command, cwd: folder, provenance, token })
        .then((name) => {
          o.notify(`Opened in ${name}.`);
          o.close();
        })
        .catch((err: unknown) => o.notify(ipc.reason(err), 'error'));
    },
    [],
  );

  /** A run on its way out — a second ↵ before the first's classify answered is not a second run. */
  const inFlight = useRef(false);
  /** The arming already spent: two ↵ before React re-renders must not run it twice. */
  const spent = useRef<Armed | null>(null);

  /**
   * Run `command` from `rowId`, or open it in the terminal: filled and armed if it has
   * placeholders; armed if its verdict says so — **the terminal included**, because Terminal.app's
   * `do script` runs what it is handed, so a pasted `sudo …` owes its second press too; else go.
   *
   * `stdin` is what this run reads: the chip's, for the Run row only — a re-run of a history row
   * reads nothing it was not written to read.
   */
  const runFlow = useCallback(
    async (
      rowId: string,
      source: string,
      how: {
        provenance: ShellProvenance;
        record: boolean;
        cwd: string | null;
        trigger: Armed['trigger'];
        query: string;
        stdin: StdinSource | null;
        /** ⌘T: the terminal, whatever the verdict. */
        terminal: boolean;
      },
    ) => {
      const o = opts.current;
      if (inFlight.current) return;
      const folder = how.cwd ?? cwd?.path ?? null;
      if (armed !== null && armed.rowId === rowId && armed.source === source && armed.trigger === how.trigger) {
        if (spent.current === armed) return;
        // The same press, held: the second ↵ is a decision made after reading.
        if (!destructiveKeyboardDecisionIsFresh(Date.now(), armed.armedAt)) return;
        spent.current = armed;
        setArmed(null);
        if (armed.terminal) openTerminal(armed.command, armed.cwd, armed.provenance, armed.token);
        // Either press saying "do not record" is the user's word for this run.
        else
          start(armed.command, {
            provenance: armed.provenance,
            token: armed.token,
            expansionToken: armed.expansionToken,
            args: armed.args,
            record: armed.record && how.record,
            cwd: armed.cwd,
            source: armed.stdin,
          });
        return;
      }
      inFlight.current = true;
      try {
        let command = source;
        let provenanceNow = how.provenance;
        let note: string | null = null;
        let args: readonly string[] = [];
        let filled: readonly string[] = [];
        let expansionToken: string | null = null;
        if (hasPlaceholder(command)) {
          const expansion = await ipc.expandCommand(command, how.query);
          command = expansion.command;
          args = expansion.args;
          filled = expansion.filled;
          expansionToken = expansion.token;
          if (expansion.provenance === 'clip') provenanceNow = 'clip';
          note = `Filled in: ${expansion.filled.join(', ')} — handed to it as $1${expansion.filled.length > 1 ? '…' : ''}, never as part of the command. Read them first.`;
        }
        // Judged by Rust as it will really run — its stored provenance, its stdin, the clipboard
        // it reads — with a token for the second ↵ when one is owed.
        const verdict = await ipc.armCommand({
          command,
          cwd: folder,
          stdin: wireStdin(how.stdin),
          provenance: provenanceNow,
          args: [...args],
          expansionToken,
          terminal: how.terminal,
        });
        if (verdict.token !== null || note !== null) {
          setArmed({
            rowId,
            source,
            command,
            provenance: verdict.provenance,
            verdict: verdict.verdict,
            trigger: how.trigger,
            record: how.record,
            cwd: folder,
            note,
            terminal: verdict.terminal,
            stdin: verdict.terminal ? null : how.stdin,
            token: verdict.token,
            expansionToken,
            args,
            filled,
            unseen: verdict.unseen,
            armedAt: Date.now(),
          });
          return;
        }
        if (verdict.terminal) openTerminal(command, folder, verdict.provenance, null);
        else
          start(command, {
            provenance: verdict.provenance,
            token: null,
            expansionToken,
            args,
            record: how.record,
            cwd: folder,
            source: how.stdin,
          });
      } catch (err) {
        o.notify(ipc.reason(err), 'error');
      } finally {
        inFlight.current = false;
      }
    },
    [armed, cwd?.path, openTerminal, start],
  );

  /** The Run row's stdin: the chip's, else — for `| cmd` typed or pasted — the clip to come. */
  const runRowStdin = useCallback((): StdinSource | null | 'none-to-pipe' => {
    if (stdin !== null) return stdin;
    if (input.kind !== 'pipe') return null;
    return opts.current.clipForPipe() ?? 'none-to-pipe';
  }, [input.kind, stdin]);

  /** ↵ (or ⌥S, or ⌘T) on the Run row. */
  const runTyped = useCallback(
    (target: Extract<ShellRow, { kind: 'run' }>, how: { record: boolean; terminal: boolean; trigger: Armed['trigger'] }) => {
      const piped = runRowStdin();
      if (piped === 'none-to-pipe') {
        opts.current.notify('There is no clip to pipe in.', 'error');
        return;
      }
      void runFlow('run', target.command, {
        provenance,
        record: how.record,
        cwd: cwd?.path ?? null,
        trigger: how.trigger,
        query: target.query,
        stdin: piped,
        terminal: how.terminal,
      });
    },
    [cwd?.path, provenance, runFlow, runRowStdin],
  );

  /** ⌘T on any row: through the same arming as ↵, since the terminal may run it at once. */
  const toTerminal = useCallback(
    (target: ShellRow) => {
      if (target.kind === 'name' || target.kind === 'cd' || target.kind === 'enable') return;
      if (target.kind === 'run') {
        if (target.stdin !== null) {
          // A terminal cannot be handed a clip as stdin; saying so beats dropping it.
          opts.current.notify('A command with something piped in runs here, not in the terminal — ↵ runs it.');
          return;
        }
        runTyped(target, { record: true, terminal: true, trigger: 'terminal' });
        return;
      }
      const command = rowCommand(target);
      if (command === null) return;
      const folder = target.kind === 'live' ? target.run.cwd.path : target.kind === 'history' ? target.entry.lastRun?.cwd ?? null : null;
      void runFlow(target.id, command, {
        provenance: provenanceOf(target, 'history'),
        record: true,
        cwd: folder,
        trigger: 'terminal',
        query: '',
        stdin: null,
        terminal: true,
      });
    },
    [runFlow, runTyped],
  );

  const rerun = useCallback(
    (target: ShellRow, trigger: 'enter' | 'rerun') => {
      const o = opts.current;
      const summary = target.kind === 'history' ? target.entry.lastRun : null;
      if (summary?.redacted) {
        o.notify('A secret was taken out of this command when it was saved, so it cannot run as it is — ⌘E to edit it.', 'error');
        return;
      }
      const command = rowCommand(target);
      if (command === null) return;
      const folder = target.kind === 'live' ? target.run.cwd.path : summary?.cwd ?? null;
      void runFlow(target.id, command, {
        provenance: provenanceOf(target, 'history'),
        record: true,
        cwd: folder,
        trigger,
        query: '',
        stdin: null,
        terminal: false,
      });
    },
    [runFlow],
  );

  /** Put `command` where ↵ runs it: in the field, or — several lines — held beside it. */
  const edit = useCallback((command: string, from: ShellProvenance) => {
    const o = opts.current;
    setChip(true);
    if (/[\r\n]/.test(command.trim())) {
      o.setFieldText('');
      setHeld(command.trim());
    } else {
      setHeld(null);
      o.setFieldText(command);
    }
    setProvenance(from);
    setSelected(0);
  }, []);

  const activate = useCallback(
    (index: number) => {
      const o = opts.current;
      const target = rows[index];
      if (!target) return;
      setSelected(index);
      switch (target.kind) {
        case 'enable':
          // macOS asks, in a dialog of its own; the surface says what came of it.
          o.turnOn();
          return;
        case 'name': {
          const alias = target.alias === '' ? null : target.alias;
          ipc
            .nameCommand(target.command, alias, namingFrom.current)
            .then(() => {
              setNaming(null);
              o.setFieldText('');
              setHistoryGen((g) => g + 1);
              o.notify(alias === null ? 'Its name is gone.' : `Type !${alias.toLowerCase()} to run it.`);
            })
            .catch((err: unknown) => o.notify(ipc.reason(err), 'error'));
          return;
        }
        case 'run':
          runTyped(target, { record: true, terminal: false, trigger: 'enter' });
          return;
        case 'cd':
          ipc
            .shellCwd(target.path, cwd?.path ?? null)
            .then((moved) => {
              setCwd(moved);
              o.setFieldText('');
            })
            .catch((err: unknown) => o.notify(ipc.reason(err), 'error'));
          return;
        case 'use':
          edit(target.command, 'ai');
          shellAsk.dismiss();
          return;
        case 'live':
          if (isRunning(target.run)) {
            o.notify('Still running — ⌃C stops it, and ⎋ hides Dibs while it runs.');
            return;
          }
          if (target.run.failed !== null) return;
          o.pasteRun(target.run.runId);
          return;
        case 'history': {
          const last = target.entry.lastRun;
          if (last === null) {
            // Nothing to paste: a saved command never run goes into the field, where ↵ runs it.
            // Never straight from here — a scope that lists commands does not run one on ↵.
            edit(target.entry.command, provenanceOf(target, 'history'));
            return;
          }
          if (last.outputPurged) {
            o.notify('Its output was erased after 30 days — ⌘R runs it again.');
            return;
          }
          o.pasteRun(last.id);
          return;
        }
        case 'suggestion':
          edit(target.suggestion.command, 'imported');
          if (target.suggestion.redacted) {
            o.notify('A secret was taken out of that command — put it back before you run it.');
          }
          return;
      }
    },
    [cwd?.path, edit, rows, runTyped, shellAsk],
  );

  // ── The other verbs ───────────────────────────────────────────────────

  const copyOutput = useCallback((target: ShellRow) => {
    const o = opts.current;
    const runId = rowRunId(target);
    if (runId === null) {
      const command = rowCommand(target);
      if (command !== null && target.kind === 'run') {
        copyText(command)
          .then(() => o.notify('Command copied.'))
          .catch((err: unknown) => o.notify(ipc.reason(err), 'error'));
      }
      return;
    }
    ipc
      .copyPart(runId, 'output')
      .then(() => o.notify('Output copied.'))
      .catch((err: unknown) => o.notify(ipc.reason(err), 'error'));
  }, []);

  const copyCommand = useCallback((target: ShellRow) => {
    const o = opts.current;
    const command = rowCommand(target);
    if (command === null) return;
    copyText(command)
      .then(() => o.notify('Command copied.'))
      .catch((err: unknown) => o.notify(ipc.reason(err), 'error'));
  }, []);

  const togglePin = useCallback((target: ShellRow) => {
    const o = opts.current;
    const command = rowCommand(target);
    if (command === null) return;
    const pinned = target.kind === 'history' ? target.entry.pinned : false;
    ipc
      .pinCommand(command, !pinned, target.kind === 'run' ? provenanceRef.current : provenanceOf(target, 'history'))
      .then(() => {
        setHistoryGen((g) => g + 1);
        o.notify(pinned ? 'Unpinned.' : 'Pinned. ⌘K › Name it… gives it a short name to type after !.');
      })
      .catch((err: unknown) => o.notify(ipc.reason(err), 'error'));
  }, []);

  const remove = useCallback(
    (target: ShellRow, activation?: DestructiveActivation) => {
      const o = opts.current;
      const command = rowCommand(target);
      if (command === null || (target.kind !== 'history' && target.kind !== 'live')) return;
      if (
        deleteArmed?.command !== command ||
        o.currentToastIdentity() !== deleteArmed.toast
      ) {
        const runsOf = target.kind === 'history' ? target.entry.runCount : 1;
        const toast = o.notify(
          `Press ⌥⌫ again to delete “${command.length > 40 ? `${command.slice(0, 39)}…` : command}” and its ${runsOf} run${runsOf === 1 ? '' : 's'} from the shell history. This cannot be undone.`,
        );
        setDeleteArmed({ command, toast });
        return;
      }
      if (!deleteConfirmation.accept(activation)) return;
      // A failed delete reports its error and starts over. It never leaves an invisible armed
      // decision behind after the warning has gone.
      deleteConfirmation.close();
      setDeleteArmed(null);
      ipc
        .deleteCommand(command)
        .then((n) => {
          setRuns((prev) => prev.filter((r) => r.command !== command || isRunning(r)));
          setHistoryGen((g) => g + 1);
          o.notify(`Deleted, with ${n} run${n === 1 ? '' : 's'}.`);
        })
        .catch((err: unknown) => o.notify(ipc.reason(err), 'error'));
    },
    [deleteArmed, deleteConfirmation],
  );

  const stop = useCallback(
    (target: ShellRow | undefined) => {
      const running =
        target?.kind === 'live' && isRunning(target.run) ? target.run : runs.find((r) => isRunning(r)) ?? null;
      if (running === null) return false;
      void ipc.killRun(running.runId);
      return true;
    },
    [runs],
  );

  const askAbout = useCallback(
    (target: ShellRow | undefined) => {
      const o = opts.current;
      if (target === undefined) return;
      if (target.kind === 'run') {
        shellAsk.ask(commandRequest(target.command, cwd?.display ?? '~'));
        return;
      }
      const runId = rowRunId(target);
      if (runId === null) {
        o.notify('⌘↵ asks about a finished command, or for a command when you type what it should do.');
        return;
      }
      const exit = target.kind === 'live' ? target.run.exit?.exit : target.kind === 'history' ? target.entry.lastRun?.exit : undefined;
      const failed = exit !== undefined && exit.code !== 0;
      ipc
        .askContext(runId)
        .then((context) => shellAsk.ask(runRequest(failed, context)))
        .catch((err: unknown) => o.notify(ipc.reason(err), 'error'));
    },
    [cwd?.display, shellAsk],
  );

  const showAll = useCallback((runId: string) => {
    const o = opts.current;
    ipc
      .getRun(runId)
      .then((d) => {
        if (d) setDetails((prev) => ({ ...prev, [runId]: d }));
      })
      .catch((err: unknown) => o.notify(ipc.reason(err), 'error'));
  }, []);

  const pipeOn = useCallback((target: ShellRow) => {
    const runId = rowRunId(target);
    const command = rowCommand(target);
    if (runId === null || command === null) return false;
    setChip(true);
    setStdin({ kind: 'run', id: runId, label: command });
    opts.current.setFieldText('');
    return true;
  }, []);

  const pipeClip = useCallback((clip: StdinSource) => {
    setChip(true);
    setStdin(clip);
    setProvenance('typed');
    opts.current.setFieldText('');
  }, []);

  // ── The ⌘K list ───────────────────────────────────────────────────────

  const menu = useMemo<readonly MenuItem[] | null>(() => {
    if (!menuOpen || row === undefined) return null;
    const items: MenuItem[] = [];
    const add = (id: string, label: string, keys: string | null, run: MenuItem['run'], destructive = false) =>
      items.push({ id, label, keys, run, destructive });
    const command = rowCommand(row);
    const runId = rowRunId(row);
    if (row.kind === 'run') {
      add('run', 'Run', '↵', () => activate(current));
      add('run-quiet', 'Run without saving it in history', '⌥S', () =>
        runTyped(row, { record: false, terminal: false, trigger: 'enter' }),
      );
      add('pin', 'Save as a pinned command', '⌥P', () => togglePin(row));
    }
    if (row.kind === 'live' && isRunning(row.run)) {
      add('stop', 'Stop', '⌃C', () => stop(row));
      add('keep', 'Keep running (another timeout)', null, () => void ipc.keepRunning(row.run.runId));
    }
    if (runId !== null) {
      add('paste', 'Paste the output', '↵', () => activate(current));
      add('copy', 'Copy the output', '⌘C', () => copyOutput(row));
      add('pipe', 'Pipe the output into a command', '|', () => pipeOn(row));
      add('all', 'Show all of the output', null, () => showAll(runId));
      // Not on a run given a clip Ask never reads: Rust refuses it (AGENTS.md §1.1).
      if (!rowKeptFromAi(row)) add('ask', 'Ask AI about it', '⌘↵', () => askAbout(row));
    }
    if (command !== null && row.kind !== 'run' && row.kind !== 'use') {
      add('again', 'Run again', '⌘R', () => rerun(row, 'rerun'));
      add('edit', 'Edit', '⌘E', () => edit(command, provenanceOf(row, 'history')));
    }
    if (command !== null) add('copy-command', 'Copy the command', '⌘⇧C', () => copyCommand(row));
    if (command !== null && row.kind !== 'use') add('terminal', 'Open in the terminal', '⌘T', () => toTerminal(row));
    if (command !== null && (row.kind === 'history' || row.kind === 'live' || row.kind === 'run')) {
      add('name', row.kind === 'history' && row.entry.alias ? `Rename (now ${row.entry.alias})…` : 'Name it…', null, () => {
        namingFrom.current = row.kind === 'run' ? provenance : provenanceOf(row, 'history');
        setChip(true);
        setNaming(command);
        opts.current.setFieldText(row.kind === 'history' ? row.entry.alias ?? '' : '');
      });
    }
    if (row.kind === 'history') {
      add('pin', row.entry.pinned ? 'Unpin' : 'Pin', '⌥P', () => togglePin(row));
      add('delete', 'Delete from the shell history', '⌥⌫', (activation) => remove(row, activation), true);
    }
    return items;
  }, [activate, askAbout, copyCommand, copyOutput, current, edit, menuOpen, pipeOn, provenance, remove, rerun, row, runTyped, setChip, showAll, stop, toTerminal, togglePin]);

  // ── The keys ──────────────────────────────────────────────────────────

  const textRef = useRef(text);
  textRef.current = text;
  /** The user moved the cursor since the text last changed — ⌥⌫ is the row's only then. */
  const moved = useRef(false);
  const onFieldKeyDown = useCallback(
    (event: ReactKeyboardEvent<HTMLInputElement>) => {
      const e = event.nativeEvent;
      const o = opts.current;
      const after = textRef.current;
      const composing = isImeKeystroke(e);
      if (!chip) {
        // Only from All, where the field means everything: the chip is All's.
        const key = { key: event.key, metaKey: event.metaKey, ctrlKey: event.ctrlKey, altKey: event.altKey, composing };
        if (o.chipAllowed && opensShellChip(o.fieldText, key)) {
          event.preventDefault();
          setChip(true);
          setProvenance('typed');
        }
        return;
      }
      if (composing) return;
      if (event.key === 'Backspace' && after === '' && plain(event) && !event.shiftKey) {
        event.preventDefault();
        if (naming !== null) {
          setNaming(null);
          return;
        }
        if (held !== null) {
          setHeld(null);
          return;
        }
        if (stdin !== null) {
          setStdin(null);
          return;
        }
        // The chip back to a plain `!`, so `!important` can still be searched.
        setChip(false);
        o.setFieldText('!');
        return;
      }
      // While naming, `!` and `|` are characters of the name being typed (and refused by it).
      if (naming !== null) return;
      if (event.key === '!' && after === '' && plain(event)) {
        // `!!`: the last command, in the field to edit — never run.
        event.preventDefault();
        ipc
          .lastCommand()
          .then((last) => {
            if (last === null) o.notify('No command has run yet.');
            else edit(last, 'history');
          })
          .catch((err: unknown) => o.notify(ipc.reason(err), 'error'));
        return;
      }
      if (event.key === '|' && after === '' && plain(event) && stdin === null) {
        event.preventDefault();
        if (row !== undefined && pipeOn(row)) return;
        const clip = o.clipForPipe();
        if (clip === null) o.notify('There is no clip to pipe in.');
        else setStdin(clip);
      }
    },
    [chip, edit, held, naming, pipeOn, row, setChip, stdin],
  );

  const onFieldPaste = useCallback(
    (pasted: string) => {
      // Foreign whatever the scope: the field's text may become a command later.
      setProvenance('paste');
      if (!chip || naming !== null || !/[\r\n]/.test(pasted.trim())) return false;
      // Several lines: the field would join them into one command nobody wrote. Held instead,
      // and drawn line by line in the pane.
      opts.current.setFieldText('');
      setHeld(pasted.trim());
      return true;
    },
    [chip, naming],
  );

  const onFieldInput = useCallback((inputType: string) => {
    if (FOREIGN_INPUT.has(inputType)) setProvenance('paste');
  }, []);

  const pinChord = useMemo(() => parseAccelerator(options.accelerators.pin), [options.accelerators.pin]);
  const removeChord = useMemo(() => parseAccelerator(options.accelerators.remove), [options.accelerators.remove]);
  const secretChord = useMemo(() => parseAccelerator(options.accelerators.secret), [options.accelerators.secret]);

  const onKeyDown = useCallback(
    (event: KeyboardEvent) => {
      if (isImeKeystroke(event)) return;
      const o = opts.current;
      const like: KeyEventLike = event;
      const last = Math.max(0, rows.length - 1);
      const take = () => event.preventDefault();

      if (menu !== null) {
        switch (event.key) {
          case 'ArrowDown':
            take();
            setMenuSelected((i) => Math.min(i + 1, menu.length - 1));
            return;
          case 'ArrowUp':
            take();
            setMenuSelected((i) => Math.max(0, i - 1));
            return;
          case 'Enter': {
            take();
            if (event.repeat) return;
            const item = menu[menuSelected];
            setMenuOpen(false);
            item?.run(destructiveActivation(event, 'keyboard'));
            return;
          }
          case 'Escape':
            take();
            setMenuOpen(false);
            return;
          default:
            if (event.code === 'KeyK' && event.metaKey) {
              take();
              setMenuOpen(false);
            }
            return;
        }
      }

      const meta = event.metaKey && !event.ctrlKey && !event.altKey;
      if (meta && event.key === 'Enter') {
        take();
        askAbout(row);
        return;
      }
      if (meta && event.code === 'KeyK') {
        take();
        setMenuSelected(0);
        setMenuOpen(true);
        return;
      }
      if (meta && event.code === 'KeyC' && !fieldHasSelection()) {
        if (row === undefined) return;
        take();
        if (event.shiftKey) copyCommand(row);
        else copyOutput(row);
        return;
      }
      if (meta && !event.shiftKey && event.code === 'KeyR') {
        if (row === undefined || rowCommand(row) === null || row.kind === 'run' || row.kind === 'use') return;
        take();
        rerun(row, 'rerun');
        return;
      }
      if (meta && !event.shiftKey && event.code === 'KeyE') {
        const command = row === undefined ? null : rowCommand(row);
        if (command === null) return;
        take();
        // Where it came from, kept: ⌘E on a pasted command is an edit of a paste.
        edit(command, row === undefined ? 'history' : row.kind === 'run' ? provenanceRef.current : provenanceOf(row, 'history'));
        return;
      }
      if (meta && !event.shiftKey && event.code === 'KeyT') {
        if (row === undefined || rowCommand(row) === null) return;
        take();
        toTerminal(row);
        return;
      }
      if (event.ctrlKey && !event.metaKey && !event.altKey && event.code === 'KeyC') {
        if (stop(row)) take();
        return;
      }
      if (row !== undefined && matchesChord(like, pinChord)) {
        take();
        togglePin(row);
        return;
      }
      // Only on a row there is something to delete, and only when the user went to it or there
      // is nothing typed: otherwise ⌥⌫ is the field's, deleting a word of what is being typed —
      // in `@cmd dep` the first row is a history row, and a reflexive ⌥⌫ twice must not erase it.
      if (
        (row?.kind === 'history' || row?.kind === 'live') &&
        (textRef.current === '' || moved.current) &&
        matchesChord(like, removeChord)
      ) {
        take();
        remove(row, destructiveActivation(event, 'keyboard'));
        return;
      }
      if (row?.kind === 'run' && matchesChord(like, secretChord)) {
        take();
        runTyped(row, { record: false, terminal: false, trigger: 'enter' });
        return;
      }

      const plainKey = plain(event);
      switch (event.key) {
        case 'ArrowDown':
          if (!plainKey) return;
          take();
          moved.current = true;
          setSelected((i) => Math.min(i + 1, last));
          return;
        case 'ArrowUp':
          if (!plainKey) return;
          take();
          moved.current = true;
          setSelected((i) => Math.max(0, i - 1));
          return;
        case 'PageDown':
          take();
          moved.current = true;
          setSelected((i) => Math.min(i + 10, last));
          return;
        case 'PageUp':
          take();
          moved.current = true;
          setSelected((i) => Math.max(0, i - 10));
          return;
        case 'Tab':
          // Never out of the panel: the field keeps focus (`DIBS-M75`).
          if (plainKey) take();
          return;
        case 'Enter':
          if (!plainKey || event.shiftKey) return;
          take();
          // A held ↵ repeats; only a press is a press.
          if (event.repeat) return;
          activate(current);
          return;
        case 'Escape':
          take();
          if (naming !== null) {
            setNaming(null);
            o.setFieldText('');
          } else if (armed !== null) setArmed(null);
          else if (held !== null) setHeld(null);
          else if (deleteArmed !== null) setDeleteArmed(null);
          else if (shellAsk.state !== null) shellAsk.dismiss();
          else (o.escape ?? o.close)();
          return;
        default:
          return;
      }
    },
    [activate, armed, askAbout, copyCommand, copyOutput, current, deleteArmed, edit, held, menu, menuSelected, naming, pinChord, remove, removeChord, rerun, row, rows.length, runTyped, secretChord, shellAsk, stop, toTerminal, togglePin],
  );

  // ── The pane ──────────────────────────────────────────────────────────

  const pane = useMemo<ShellPane>(() => {
    if (row === undefined) return { kind: 'empty' };
    const armedHere = armed !== null && armed.rowId === row.id ? armed : null;
    switch (row.kind) {
      case 'enable':
        return { kind: 'enable' };
      case 'name':
        return { kind: 'name', command: row.command, alias: row.alias };
      case 'run':
        return { kind: 'run', row, armed: armedHere };
      case 'cd':
        return { kind: 'cd', path: row.path };
      case 'use':
        return { kind: 'use', command: row.command };
      case 'live':
        return { kind: 'live', run: row.run, detail: details[row.run.runId] ?? null, armed: armedHere };
      case 'history':
        return {
          kind: 'history',
          entry: row.entry,
          detail: row.entry.lastRun ? details[row.entry.lastRun.id] ?? null : null,
          armed: armedHere,
        };
      case 'suggestion':
        return { kind: 'suggestion', suggestion: row.suggestion };
    }
  }, [armed, details, row]);

  const select = useCallback((index: number) => {
    moved.current = true;
    setSelected(index);
  }, []);

  return {
    scope,
    active,
    chip,
    naming,
    cwd,
    stdin,
    provenance,
    sections: withVerdict,
    rows,
    selected: current,
    select,
    activate,
    pane,
    ask: shellAsk.state,
    menu,
    menuSelected,
    historyError,
    showAll,
    onFieldKeyDown,
    onFieldPaste,
    onFieldInput,
    held,
    onKeyDown,
    pipeClip,
    reset,
  };
}
