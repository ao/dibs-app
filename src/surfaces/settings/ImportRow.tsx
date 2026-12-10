/**
 * Settings › Storage: "Bring your history from another clipboard manager" — Import from Maccy,
 * Clipy or Flycut (`import::commands`), what came and what didn't, and Undo this import.
 *
 * Not a schema entry, for `DeletedItemsRow`'s reason: nothing to store, only sources to read and a
 * verb to run. A source that is not on this Mac draws no button, and one that cannot be read (Clipy
 * 1.2) draws a sentence saying how to make it readable instead (`AGENTS.md` §1.1). Undo asks first,
 * and says what stays and how the clips come back (§1.2). Every sentence is `transferCopy`'s, built
 * from the report Rust returned.
 *
 * The transfer is kept outside the row (`kept`, below) and read with `useSyncExternalStore`, so
 * nothing is copied from props into state, and one click is one import: the buttons are disabled
 * while one runs, and a second press before the re-render is refused by `inFlight` (bug class 5) —
 * Rust refuses a second transfer too (`Transfers`).
 */
import { useCallback, useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from 'react';
import type { FoundSource, ImportOutcome, ImportReport, ImportSource, TransferProgress, UndoneImport } from '@dibs/api';
import { invoke } from '../../ipc/client';
import { onDibsEvent } from '../../ipc/events';
import { DestructiveConfirmButton } from '../../ui/DestructiveConfirmation';
import {
  CLIPY_NO_APP,
  LEDE,
  LOOK_FAILED,
  NONE_FOUND,
  OLD_CLIPY,
  QUIT_FLYCUT,
  TITLE,
  UNDO_STAYS,
  chooseFolderButton,
  chooserFailure,
  importButton,
  importFailure,
  importSummary,
  notPermitted,
  progressLine,
  undoFailure,
  undoQuestion,
  undoable,
  undoneSummary,
} from './transferCopy';

type Result =
  // `undoError`: an undo that failed, said beside the button it leaves in place (review I4).
  | { readonly kind: 'imported'; readonly report: ImportReport; readonly undoError?: string }
  | { readonly kind: 'undoing'; readonly report: ImportReport }
  | { readonly kind: 'undone'; readonly undone: UndoneImport }
  | { readonly kind: 'notPermitted'; readonly source: ImportSource; readonly folder: string }
  | { readonly kind: 'failed'; readonly message: string };

/** The last transfer: one running, or how the last one ended. */
type Transfer = {
  readonly running: { readonly source: ImportSource; readonly progress: TransferProgress | null } | null;
  readonly result: Result | null;
};

type Action =
  | { readonly type: 'start'; readonly source: ImportSource }
  | { readonly type: 'progress'; readonly progress: TransferProgress }
  | { readonly type: 'finished'; readonly result: Result }
  | { readonly type: 'result'; readonly result: Result };

const NONE: Transfer = { running: null, result: null };

/**
 * The last transfer, kept beyond the row: Settings draws only the chosen section, so leaving
 * Storage unmounts the row, and the row's own state took Undo this import with it (review M6).
 * Module state, so it lasts as long as the page — the hub's, which lives until Dibs quits.
 *
 * Written where a transfer starts and where its promise settles, never by a row's render: an
 * import or undo that settles after its row has gone still lands here, and is drawn by whichever
 * row is on screen then; an earlier import is never shown as the last one (review N1).
 */
let kept: Transfer = NONE;
const listeners = new Set<() => void>();

function reduce(transfer: Transfer, action: Action): Transfer {
  switch (action.type) {
    case 'start':
      return { running: { source: action.source, progress: null }, result: null };
    case 'progress':
      // An export's progress comes on the same event; only a running import takes it.
      return transfer.running === null ? transfer : { ...transfer, running: { ...transfer.running, progress: action.progress } };
    case 'finished':
      return { running: null, result: action.result };
    case 'result':
      return { ...transfer, result: action.result };
  }
}

/** A transfer's start, progress or end: kept, and drawn by the row on screen, if there is one. */
function tell(action: Action): void {
  kept = reduce(kept, action);
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function snapshot(): Transfer {
  return kept;
}

/** For tests: forget the last import, as a quit does. */
export function __forgetLastImport(): void {
  kept = NONE;
}

/** A rejected `invoke`'s kind: Rust rejects with the string itself. */
function kindOf(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

export function ImportRow() {
  const { running, result } = useSyncExternalStore(subscribe, snapshot);
  const [found, setFound] = useState<readonly FoundSource[] | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  /** Incremented by Look again; the source discovery command itself is intentionally unchanged. */
  const [loadAttempt, setLoadAttempt] = useState(0);
  // Undo's question, open for this batch. A question about an earlier import is never asked of a
  // later one: it is open only while the batch on screen is the one it named.
  const [asking, setAsking] = useState<string | null>(null);
  const inFlight = useRef(false);
  const choosing = useRef(false);

  useEffect(() => {
    let live = true;
    // A retry must replace the old verdict with a truthful pending state. Keeping the error on
    // screen while another lookup is running makes the visible result one attempt behind.
    setFound(null);
    setLoadError(null);
    invoke<FoundSource[]>('import_sources')
      .then((sources) => {
        if (!live) return;
        setFound(sources);
        setLoadError(null);
      })
      // Rust's words for why are in its log (`import::commands::logged`), never on screen.
      .catch(() => live && setLoadError(LOOK_FAILED));
    return () => {
      live = false;
    };
  }, [loadAttempt]);

  // Bound before paint, so no progress event falls between a render and the subscription.
  useLayoutEffect(() => {
    let live = true;
    let off: (() => void) | null = null;
    void onDibsEvent('transfer:progress', (progress) => tell({ type: 'progress', progress })).then((unsubscribe) => {
      if (live) off = unsubscribe;
      else unsubscribe();
    });
    return () => {
      live = false;
      off?.();
    };
  }, []);

  const run = useCallback((source: ImportSource, folder: string | null) => {
    if (inFlight.current) return;
    inFlight.current = true;
    tell({ type: 'start', source });
    invoke<ImportOutcome>('import_from', { source, folder })
      .then((outcome) =>
        tell({
          type: 'finished',
          result:
            outcome.kind === 'done'
              ? { kind: 'imported', report: outcome.report }
              : { kind: 'notPermitted', source, folder: outcome.folder },
        }),
      )
      .catch((e: unknown) => tell({ type: 'finished', result: { kind: 'failed', message: importFailure(kindOf(e), source) } }))
      .finally(() => {
        inFlight.current = false;
      });
  }, []);

  const choose = useCallback(
    (source: ImportSource, start: string) => {
      // One chooser: a double click opened two, stacked (review M4, bug class 5).
      if (inFlight.current || choosing.current) return;
      choosing.current = true;
      invoke<string | null>('import_choose_folder', { source, start })
        .then((folder) => {
          choosing.current = false;
          if (folder !== null) run(source, folder);
        })
        .catch(() => {
          choosing.current = false;
          tell({ type: 'result', result: { kind: 'failed', message: chooserFailure(source) } });
        });
    },
    [run],
  );

  const undo = useCallback((report: ImportReport) => {
    if (inFlight.current) return;
    inFlight.current = true;
    setAsking(null);
    tell({ type: 'result', result: { kind: 'undoing', report } });
    invoke<UndoneImport>('undo_import', { batch: report.batch })
      .then((undone) => tell({ type: 'result', result: { kind: 'undone', undone } }))
      // The report stays, and with it the button: a refusal (`busy`, while an export runs) says
      // to wait, and the next press must still have something to press (review I4).
      .catch((e: unknown) => tell({ type: 'result', result: { kind: 'imported', report, undoError: undoFailure(kindOf(e)) } }))
      .finally(() => {
        inFlight.current = false;
      });
  }, []);

  const busy = running !== null || result?.kind === 'undoing';
  const imported = result?.kind === 'imported' ? result : null;
  const confirming = imported !== null && asking === imported.report.batch;
  // What came, said while the question is closed and while the undo runs.
  const summarised = imported !== null && !confirming ? imported.report : result?.kind === 'undoing' ? result.report : null;
  const importable = (found ?? []).filter((f) => !f.oldVersion);
  const oldClipy = (found ?? []).some((f) => f.oldVersion);
  const flycut = importable.some((f) => f.source === 'flycut');
  const clipy = importable.some((f) => f.source === 'clipy');

  return (
    <div className="dibs-set-row" data-kind="importHistory">
      <div className="dibs-set-labelcell">
        <span className="dibs-set-label" id="dibs-import-label">
          {TITLE}
        </span>
      </div>
      <div className="dibs-set-controlcell">
        {importable.map((f) => (
          <button
            key={f.source}
            type="button"
            className="dibs-set-button"
            disabled={busy}
            aria-describedby="dibs-import-detail"
            onClick={() => run(f.source, null)}
          >
            {importButton(f)}
          </button>
        ))}
        {running !== null && (
          <button type="button" className="dibs-set-cancel" onClick={() => void invoke('transfer_cancel')}>
            Stop
          </button>
        )}
        {imported !== null && !confirming && undoable(imported.report) && (
          <button type="button" className="dibs-set-erase" onClick={() => setAsking(imported.report.batch)}>
            Undo this import
          </button>
        )}
        {imported !== null && confirming && (
          <>
            <button type="button" className="dibs-set-cancel" onClick={() => setAsking(null)}>
              Cancel
            </button>
            <DestructiveConfirmButton
              type="button"
              className="dibs-set-erase"
              onConfirm={() => undo(imported.report)}
            >
              Remove
            </DestructiveConfirmButton>
          </>
        )}
        {result?.kind === 'notPermitted' && (
          <button type="button" className="dibs-set-button" onClick={() => choose(result.source, result.folder)}>
            {chooseFolderButton(result.source)}
          </button>
        )}
      </div>
      <div className="dibs-set-detailcell" id="dibs-import-detail">
        {found === null && loadError === null && <p className="dibs-set-hint">Looking for other clipboard managers…</p>}
        {loadError !== null && (
          <p className="dibs-set-error" role="alert">
            {loadError}{' '}
            <button type="button" className="dibs-set-button" onClick={() => setLoadAttempt((n) => n + 1)}>
              Look again
            </button>
          </p>
        )}
        {found !== null && found.length === 0 && <p className="dibs-set-hint">{NONE_FOUND}</p>}
        {found !== null && found.length > 0 && <p className="dibs-set-hint">{LEDE}</p>}
        {flycut && <p className="dibs-set-hint">{QUIT_FLYCUT}</p>}
        {/* Before an import from Clipy; after one, its summary says it (`importSummary`). */}
        {clipy && summarised?.source !== 'clipy' && <p className="dibs-set-hint">{CLIPY_NO_APP}</p>}
        {oldClipy && <p className="dibs-set-hint">{OLD_CLIPY}</p>}
        {running !== null && (
          <p className="dibs-set-hint" role="status">
            {progressLine(running.source, running.progress?.done ?? 0, running.progress?.total ?? null)}
          </p>
        )}
        {summarised !== null && (
          <p className="dibs-set-hint" role="status">
            {importSummary(summarised)}
          </p>
        )}
        {imported !== null && !confirming && undoable(imported.report) && <p className="dibs-set-hint">{UNDO_STAYS}</p>}
        {imported !== null && !confirming && imported.undoError !== undefined && (
          <p className="dibs-set-error" role="alert">
            {imported.undoError}
          </p>
        )}
        {imported !== null && confirming && (
          <p className="dibs-set-warning" role="alert">
            {undoQuestion(imported.report, imported.report.keepDays)}
          </p>
        )}
        {result?.kind === 'undone' && (
          <p className="dibs-set-hint" role="status">
            {undoneSummary(result.undone)}
          </p>
        )}
        {result?.kind === 'notPermitted' && (
          <p className="dibs-set-warning" role="alert">
            {notPermitted(result.source)}
          </p>
        )}
        {result?.kind === 'failed' && (
          <p className="dibs-set-error" role="alert">
            {result.message}
          </p>
        )}
      </div>
    </div>
  );
}