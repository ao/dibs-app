/**
 * Settings › Storage: "Export your history" — every clip, note and snippet to a folder of ordinary
 * files (`export::commands::export_history`), hidden ones left out and said so before it runs.
 *
 * The folder is chosen in the system's chooser, which Rust opens; cancelling it leaves the row as
 * it was. A failure says why, in the row, and that nothing was left behind — a failed export removes
 * the folder it made (`export::export_with`) — or, when it could not, where that folder is: Rust
 * then answers with a report whose `failed` says why (finding F3-9).
 *
 * The export is kept outside the row (`kept`, below) and read with `useSyncExternalStore`, as
 * `ImportRow`'s import is: Settings draws only the chosen section, so leaving Storage unmounts the
 * row, and an export that ended after that — a failure the user can act on included — reached no
 * row, while the one drawn on return looked idle and its Export… answered "busy" (finding F3-4).
 */
import { useLayoutEffect, useSyncExternalStore } from 'react';
import type { ExportReport, TransferProgress } from '@dibs/api';
import { invoke } from '../../ipc/client';
import { onDibsEvent } from '../../ipc/events';
import { EXPORT_LEDE, EXPORT_TITLE, exportFailure, exportSummary } from './transferCopy';

type State =
  | { readonly kind: 'idle' }
  | { readonly kind: 'working'; readonly progress: TransferProgress | null }
  | { readonly kind: 'done'; readonly report: ExportReport }
  | { readonly kind: 'failed'; readonly message: string };

type Action =
  | { readonly type: 'start' }
  | { readonly type: 'progress'; readonly progress: TransferProgress }
  | { readonly type: 'finished'; readonly state: State };

const IDLE: State = { kind: 'idle' };

function reduce(state: State, action: Action): State {
  switch (action.type) {
    case 'start':
      return { kind: 'working', progress: null };
    case 'progress':
      // An import's progress comes on the same event; only a running export takes it.
      return state.kind === 'working' ? { kind: 'working', progress: action.progress } : state;
    case 'finished':
      return action.state;
  }
}

/**
 * The last export: running, or how it ended. Module state, so it lasts as long as the hub's page,
 * which lives until Dibs quits; written where an export starts and where its promise settles,
 * never by a row's render, and drawn by whichever row is on screen then.
 */
let kept: State = IDLE;
/** One export at a time from this page, whichever row pressed: the transfer outlives the row. */
let inFlight = false;
const listeners = new Set<() => void>();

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

function snapshot(): State {
  return kept;
}

/** For tests: forget the last export, as a quit does. */
export function __forgetLastExport(): void {
  kept = IDLE;
  inFlight = false;
}

function start(): void {
  if (inFlight) return;
  inFlight = true;
  tell({ type: 'start' });
  invoke<ExportReport | null>('export_history')
    .then((report) =>
      tell({
        type: 'finished',
        state:
          report === null
            ? IDLE
            : report.failed !== null
              ? { kind: 'failed', message: exportSummary(report) }
              : { kind: 'done', report },
      }),
    )
    .catch((e: unknown) =>
      tell({ type: 'finished', state: { kind: 'failed', message: exportFailure(e instanceof Error ? e.message : String(e)) } }),
    )
    .finally(() => {
      inFlight = false;
    });
}

export function ExportRow() {
  const state = useSyncExternalStore(subscribe, snapshot);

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

  const progress = state.kind === 'working' ? state.progress : null;

  return (
    <div className="dibs-set-row" data-kind="exportHistory">
      <div className="dibs-set-labelcell">
        <span className="dibs-set-label" id="dibs-export-label">
          {EXPORT_TITLE}
        </span>
      </div>
      <div className="dibs-set-controlcell">
        <button type="button" className="dibs-set-button" disabled={state.kind === 'working'} aria-describedby="dibs-export-detail" onClick={start}>
          Export…
        </button>
        {progress !== null && (
          <button type="button" className="dibs-set-cancel" onClick={() => void invoke('transfer_cancel')}>
            Stop
          </button>
        )}
      </div>
      <div className="dibs-set-detailcell" id="dibs-export-detail">
        <p className="dibs-set-hint">{EXPORT_LEDE}</p>
        {progress !== null && (
          <p className="dibs-set-hint" role="status">
            Exporting… {progress.total === null ? progress.done.toLocaleString() : `${progress.done.toLocaleString()} of ${progress.total.toLocaleString()}`}
          </p>
        )}
        {state.kind === 'done' && (
          <p className="dibs-set-hint" role="status">
            {exportSummary(state.report)}
          </p>
        )}
        {state.kind === 'failed' && (
          <p className="dibs-set-error" role="alert">
            {state.message}
          </p>
        )}
      </div>
    </div>
  );
}
