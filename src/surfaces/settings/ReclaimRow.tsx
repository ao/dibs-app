/**
 * Settings › Storage: screenshots stored twice, and "Reclaim up to X".
 *
 * Every screenshot used to be kept as a PNG and as a TIFF of the same picture, and the TIFF was
 * nearly all of what it cost — 1,636 of 1,712 MiB of images, measured on the user's own history.
 * A new copy now stores the PNG alone where AppKit rebuilds the TIFF from it exactly
 * (`capture::rebuild`); this row offers the same to the clips stored before. In Settings and never
 * automatic: the user's decision of 2026-10-15.
 *
 * Not a schema entry, for `DeletedItemsRow`'s reason: there is nothing to store, only a count to
 * read and a verb to run. It asks first and says what happens and what does not (`AGENTS.md`
 * §1.2) — a TIFF goes only where Dibs rebuilds it identically, so pasting is unchanged, and its
 * file cannot be put back. "Up to", because the check decides clip by clip. With nothing to
 * reclaim it draws a sentence and no button (§1.1).
 *
 * **What it says is what is stored.** Screenshots the check kept both of are still stored twice,
 * and are named as such — a row that said "No screenshot is stored twice" beside 95 that were
 * would be false about the one thing it is for. **Hidden clips are counted and never sized**
 * (`store::reclaim::StoredTwice`): a size is a fact about the content.
 */
import { useCallback, useEffect, useState } from 'react';
import type { Reclaimed, StoredTwice } from '@dibs/api';
import { DestructiveConfirmButton } from '../../ui/DestructiveConfirmation';
import { invoke } from '../../ipc/client';
import { humanBytes } from './schema';

type State =
  | { readonly kind: 'loading' }
  | { readonly kind: 'ready'; readonly twice: StoredTwice; readonly done?: Reclaimed }
  | { readonly kind: 'confirming'; readonly twice: StoredTwice }
  | { readonly kind: 'reclaiming'; readonly twice: StoredTwice }
  | { readonly kind: 'failed'; readonly message: string };

function screenshots(n: number): string {
  return `${n.toLocaleString()} ${n === 1 ? 'screenshot' : 'screenshots'}`;
}

function hiddenClips(n: number): string {
  return `${n.toLocaleString()} hidden ${n === 1 ? 'clip' : 'clips'}`;
}

/** Whether a reclaim has anything to check. */
function offered(twice: StoredTwice): boolean {
  return twice.clips + twice.hidden > 0;
}

/** What the history holds twice, as it stands — every sentence true whatever a reclaim did. */
export function storedTwiceSummary(twice: StoredTwice): string {
  const parts: string[] = [];
  if (twice.clips > 0) {
    const also =
      twice.hidden > 0
        ? `, and so ${twice.hidden === 1 ? 'is' : 'are'} ${hiddenClips(twice.hidden)}, whose size is not shown`
        : '';
    parts.push(
      `${screenshots(twice.clips)} ${twice.clips === 1 ? 'is' : 'are'} stored twice, as a PNG and as a TIFF of the same picture${also}. Dibs can keep only the PNG and rebuild the TIFF when you paste.`,
    );
  } else if (twice.hidden > 0) {
    parts.push(
      `${hiddenClips(twice.hidden)} ${twice.hidden === 1 ? 'is' : 'are'} stored as a PNG and as a TIFF of the same picture; the size is not shown. Dibs can keep only the PNG and rebuild the TIFF when you paste.`,
    );
  }
  if (twice.kept > 0) {
    parts.push(
      `${screenshots(twice.kept)} ${twice.kept === 1 ? 'keeps' : 'keep'} both ${twice.kept === 1 ? 'its' : 'their'} PNG and ${twice.kept === 1 ? 'its' : 'their'} TIFF (${humanBytes(twice.keptBytes)}), because Dibs cannot rebuild the TIFF exactly from the PNG.`,
    );
  }
  return parts.length > 0 ? parts.join(' ') : 'No screenshot is stored twice.';
}

/** What one reclaim did, in one sentence per kind of outcome it had. */
export function reclaimedSummary(done: Reclaimed): string {
  const parts: string[] = [];
  const hidden = done.hidden > 0 ? ` and ${hiddenClips(done.hidden)}` : '';
  parts.push(
    done.clips === 0 && done.hidden === 0
      ? 'Nothing was reclaimed.'
      : done.clips === 0
        ? `Reclaimed ${hiddenClips(done.hidden)}.`
        : `Reclaimed ${humanBytes(done.bytes)} from ${screenshots(done.clips)}${hidden}.`,
  );
  if (done.kept > 0) {
    parts.push(
      `${screenshots(done.kept)} kept both, because the TIFF is not exactly what Dibs rebuilds from the PNG.`,
    );
  }
  if (done.skipped > 0) {
    const one = done.skipped === 1;
    parts.push(
      `${screenshots(done.skipped)} could not be checked and ${one ? 'was' : 'were'} left as ${one ? 'it is' : 'they are'}.`,
    );
  }
  return parts.join(' ');
}

export function ReclaimRow() {
  const [state, setState] = useState<State>({ kind: 'loading' });

  const read = useCallback((done?: Reclaimed) => {
    invoke<StoredTwice>('screenshots_stored_twice')
      .then((twice) => setState({ kind: 'ready', twice, ...(done ? { done } : {}) }))
      .catch((e: unknown) =>
        setState({ kind: 'failed', message: `Could not count the screenshots stored twice: ${String(e)}` }),
      );
  }, []);

  useEffect(() => read(), [read]);

  const reclaim = useCallback(
    (twice: StoredTwice) => {
      setState({ kind: 'reclaiming', twice });
      invoke<Reclaimed>('reclaim_screenshots')
        .then((done) => read(done))
        .catch((e: unknown) =>
          setState({ kind: 'failed', message: `Could not reclaim the screenshots: ${String(e)}` }),
        );
    },
    [read],
  );

  const upTo = (twice: StoredTwice) => (twice.bytes > 0 ? ` up to ${humanBytes(twice.bytes)}` : '');
  const what = (twice: StoredTwice) =>
    [twice.clips > 0 ? screenshots(twice.clips) : '', twice.hidden > 0 ? hiddenClips(twice.hidden) : '']
      .filter((part) => part !== '')
      .join(' and ');

  return (
    <div className="dibs-set-row" data-kind="reclaimScreenshots">
      <div className="dibs-set-labelcell">
        <span className="dibs-set-label" id="dibs-reclaim-label">
          Screenshots stored twice
        </span>
      </div>
      <div className="dibs-set-controlcell">
        {state.kind === 'ready' && offered(state.twice) && (
          <button
            type="button"
            className="dibs-set-erase"
            aria-describedby="dibs-reclaim-detail"
            onClick={() => setState({ kind: 'confirming', twice: state.twice })}
          >
            Reclaim{upTo(state.twice)}
          </button>
        )}
        {state.kind === 'confirming' && (
          <>
            <button type="button" className="dibs-set-cancel" onClick={() => read()}>
              Cancel
            </button>
            <DestructiveConfirmButton
              type="button"
              className="dibs-set-erase"
              onConfirm={() => reclaim(state.twice)}
            >
              Reclaim
            </DestructiveConfirmButton>
          </>
        )}
      </div>
      <div className="dibs-set-detailcell">
        {state.kind === 'loading' && <p className="dibs-set-hint">Counting screenshots stored twice…</p>}
        {state.kind === 'ready' && (
          <p className="dibs-set-hint" id="dibs-reclaim-detail" role="status">
            {state.done !== undefined && `${reclaimedSummary(state.done)} `}
            {storedTwiceSummary(state.twice)}
          </p>
        )}
        {state.kind === 'confirming' && (
          <p className="dibs-set-warning" role="alert">
            Remove the TIFF copy of {what(state.twice)}
            {state.twice.bytes > 0 ? `, up to ${humanBytes(state.twice.bytes)}` : ''}? Each one is
            checked first: its TIFF is deleted only where Dibs rebuilds it from the PNG exactly —
            the same pixels, colour profile and size — so pasting it is unchanged, except that a
            rebuilt TIFF carries no &ldquo;Screenshot&rdquo; comment where macOS wrote one. The
            deleted TIFF files cannot be put back; every PNG stays, and a screenshot whose TIFF
            differs keeps both.
          </p>
        )}
        {state.kind === 'reclaiming' && (
          <p className="dibs-set-hint" role="status">
            Checking {what(state.twice)}…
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
