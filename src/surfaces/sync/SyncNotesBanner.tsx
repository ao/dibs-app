/**
 * Above the list: a sync problem with its remedy, why sync is not running when that needs the
 * user (the Keychain refused the key, another Mac's code is needed), a Mac that has just joined,
 * and the notes the merge leaves — an ⌥-letter that moved to another clip, history erased on
 * another Mac. Each note is shown until dismissed, once.
 *
 * AGENTS.md §1.1: a failure the user can act on reaches the screen, not the log. The footer's word
 * says that something is wrong; this says what, and opens the page that fixes it. A change that
 * only waits here — for room on a full board, for a name — is said as information, never as a
 * problem (s4-recheck b).
 *
 * "When the second Mac joins, both Macs say so" (the owner's ruling 1): the Macs this one has
 * seen in its sync are kept in the webview's storage, and one that appears is announced here, on
 * each Mac, once. A first look stores what is there without announcing it, so an upgrade with
 * two Macs already syncing says nothing new.
 *
 * The stop for a Mac whose files have all gone offers its own way out, "Forget that Mac…", which
 * asks first (`forgetMacText`): the remedy that is not "Erase synced data", the end of the copy.
 */
import { useEffect, useRef, useState } from 'react';
import { DestructiveConfirmButton } from '../../ui/DestructiveConfirmation';
import { syncDismissLeft, syncDismissNote, syncForgetMac, syncRetryErase } from './syncIpc';
import { forgetMacButton, forgetMacText, joinedText, noteText, problemText, realProblems, retiredText, type ShownProblem } from './syncText';
import { useSyncStatus } from './useSyncStatus';
import { retryEraseFlight, useFlight } from './flights';
import type { SyncStatusView } from './types';
import './sync.css';

export interface SyncNotesBannerProps {
  readonly onOpenSync: () => void;
}

/** The webview's storage key for the Macs this Mac has seen in its sync. */
export const MACS_SEEN_KEY = 'dibs.sync.macsSeen';

function readSeen(): Set<string> | null {
  try {
    const raw = window.localStorage.getItem(MACS_SEEN_KEY);
    if (raw === null) return null;
    const ids: unknown = JSON.parse(raw);
    return Array.isArray(ids) ? new Set(ids.filter((id): id is string => typeof id === 'string')) : new Set();
  } catch {
    return new Set();
  }
}

function writeSeen(ids: Iterable<string>): void {
  try {
    window.localStorage.setItem(MACS_SEEN_KEY, JSON.stringify([...ids]));
  } catch {
    // A webview without storage announces nothing twice within a session, which is enough.
  }
}

/** The sentence for Macs that joined since this Mac last looked, and a way to put it away. */
function useJoined(status: SyncStatusView | null): [string | null, () => void] {
  const [joined, setJoined] = useState<{ text: string; ids: string[] } | null>(null);
  useEffect(() => {
    if (status === null) return;
    const ids = status.devices.filter((d) => !d.thisMac).map((d) => d.deviceId);
    const seen = readSeen();
    if (seen === null) {
      writeSeen(ids);
      return;
    }
    const text = joinedText(status, seen);
    if (text !== null) setJoined({ text, ids: [...seen, ...ids] });
  }, [status]);
  const done = () => {
    if (joined !== null) writeSeen(new Set(joined.ids));
    setJoined(null);
  };
  return [joined?.text ?? null, done];
}

export function SyncNotesBanner({ onOpenSync }: SyncNotesBannerProps) {
  const [status, setStatus] = useSyncStatus();
  const [joined, putAwayJoined] = useJoined(status);
  // The device "Forget that Mac…" is asking about, until it is confirmed or cancelled.
  const [forgetting, setForgetting] = useState<string | null>(null);
  // A retirement read here, put away with OK for this session (the final round's L12).
  const [retiredSeen, setRetiredSeen] = useState(false);
  // Try again: one at a time with Settings' own (`flights.ts`), and a refusal — "Still not sent: …"
  // (L17, L19) — said under the banner that was pressed.
  const retrying = useFlight(retryEraseFlight);
  // Why the last Try again or Forget was refused, until dismissed or tried again.
  const [refusal, setRefusal] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const sending = useRef(false);
  if (status === null) return null;
  // Another Mac ended the synced copy, so this one stopped — sync is off now, so the footer is
  // silent; the banner says who, and after "A Mac was lost…" which code to type (L12).
  const retired = !retiredSeen && status.state !== 'problem' && status.problems.some((p) => p.kind === 'retired');
  const real = realProblems(status);
  const problem: ShownProblem | undefined = status.state === 'problem' ? real[0] : undefined;
  const waiting = (status.problems as ShownProblem[]).find(
    (p) => p.kind === 'waiting' || p.kind === 'evictedDuringRead',
  );
  // Why sync is not running, where the user has something to do (upgrade-sync-ux #5). iCloud
  // Drive off and Ready are Settings' to say: neither is a problem on every launch.
  const notice =
    status.enabled && status.state === 'off' && status.notice !== null && problem === undefined
      ? status.noticeKind === 'keychain' || status.noticeKind === 'couldNotStart'
        ? { tone: 'warning', text: status.notice }
        : status.noticeKind === 'anotherMac'
          ? { tone: 'info', text: status.notice }
          : null
      : null;
  const dismiss = (id: string) => {
    // Hidden at once, without waiting for Rust: the same as `CaptureRefusalBanner`.
    setStatus({ ...status, notes: status.notes.filter((n) => n.id !== id) });
    syncDismissNote(id).catch(() => {});
  };
  // Try again and Forget: one at a time (a second press while the first is answered sends
  // nothing), and a refusal is said here, under the banner that was pressed — not only in
  // Settings, which the user is not looking at (AGENTS.md §1.1; rc-int, the final hunt's #16).
  const oneAtATime = (send: () => Promise<SyncStatusView>) => {
    if (sending.current) return;
    sending.current = true;
    setBusy(true);
    setRefusal(null);
    send()
      .finally(() => {
        sending.current = false;
        setBusy(false);
      })
      .then(setStatus)
      .catch((e: unknown) => setRefusal(String(e)));
  };
  // Try again: one at a time with Settings' own (`flights.ts`), not this banner's alone, so the two
  // send one retry between them; its refusal is the flight's, said below (L19).
  const retryErase = () => {
    void retryEraseFlight.run(syncRetryErase).then((s) => {
      if (s !== null) setStatus(s);
    });
  };
  const forget = (device: string) => {
    setForgetting(null);
    oneAtATime(() => syncForgetMac(device));
  };
  const dismissLeft = (device: string) => {
    syncDismissLeft(device)
      .then(setStatus)
      .catch(() => {});
  };
  if (
    problem === undefined &&
    notice === null &&
    waiting === undefined &&
    joined === null &&
    status.notes.length === 0 &&
    refusal === null &&
    !retired &&
    retrying.error === null
  )
    return null;
  return (
    <div className="dibs-sync-banners">
      {problem !== undefined && problem.kind === 'vanished' && forgetting === problem.device && (
        <div className="dibs-hub-banner" role="alert" data-tone="warning">
          <span className="dibs-sync-banner-text">{forgetMacText(problem)}</span>
          <button type="button" className="dibs-hub-banner-action" data-default onClick={() => setForgetting(null)}>
            Cancel
          </button>
          <DestructiveConfirmButton
            type="button"
            className="dibs-hub-banner-action"
            disabled={busy}
            onConfirm={() => forget(problem.device)}
          >
            {forgetMacButton(problem)}
          </DestructiveConfirmButton>
        </div>
      )}
      {problem !== undefined && !(problem.kind === 'vanished' && forgetting === problem.device) && (
        <div className="dibs-hub-banner" role="status" data-tone="warning">
          <span className="dibs-hub-banner-mark" aria-hidden="true">
            ⚠︎
          </span>
          <span className="dibs-sync-banner-text">
            {problemText(problem, status.provider).sentence} {problemText(problem, status.provider).remedy}
          </span>
          {problem.kind === 'vanished' ? (
            <button type="button" className="dibs-hub-banner-action" disabled={busy} onClick={() => setForgetting(problem.device)}>
              Forget that Mac…
            </button>
          ) : problem.kind === 'eraseNotSent' ? (
            // The erase is said here because the Erase sheet promised the other Macs would erase.
            <button type="button" className="dibs-hub-banner-action" disabled={retrying.busy} onClick={retryErase}>
              {retrying.busy ? 'Trying again…' : 'Try again'}
            </button>
          ) : problem.kind === 'leftFolder' ? (
            <button type="button" className="dibs-hub-banner-action" onClick={() => dismissLeft(problem.device)}>
              OK
            </button>
          ) : (
            <button type="button" className="dibs-hub-banner-action" onClick={onOpenSync}>
              Open Sync settings
            </button>
          )}
        </div>
      )}
      {retrying.error !== null && (
        <div className="dibs-hub-banner" role="alert" data-tone="warning">
          <span className="dibs-sync-banner-text">{retrying.error.replace(/^Error: /, '')}</span>
          <button type="button" className="dibs-hub-banner-action" onClick={retryEraseFlight.clearError}>
            OK
          </button>
        </div>
      )}
      {retired && (
        <div className="dibs-hub-banner" role="status" data-tone="warning">
          <span className="dibs-sync-banner-text">{retiredText(status)}</span>
          <button type="button" className="dibs-hub-banner-action" onClick={onOpenSync}>
            Open Sync settings
          </button>
          <button type="button" className="dibs-hub-banner-action" onClick={() => setRetiredSeen(true)}>
            OK
          </button>
        </div>
      )}
      {refusal !== null && (
        <div className="dibs-hub-banner" role="alert" data-tone="warning">
          <span className="dibs-sync-banner-text">{refusal}</span>
          <button type="button" className="dibs-hub-banner-action" onClick={() => setRefusal(null)}>
            OK
          </button>
        </div>
      )}
      {notice !== null && (
        <div className="dibs-hub-banner" role="status" data-tone={notice.tone}>
          <span className="dibs-sync-banner-text">{notice.text}</span>
          <button type="button" className="dibs-hub-banner-action" onClick={onOpenSync}>
            Open Sync settings
          </button>
        </div>
      )}
      {problem === undefined && waiting !== undefined && (
        <div className="dibs-hub-banner" role="status" data-tone="info">
          <span className="dibs-sync-banner-text">
            {problemText(waiting, status.provider).sentence} {problemText(waiting, status.provider).remedy}
          </span>
        </div>
      )}
      {joined !== null && (
        <div className="dibs-hub-banner" role="status" data-tone="info">
          <span className="dibs-sync-banner-text">{joined}</span>
          <button type="button" className="dibs-hub-banner-action" onClick={putAwayJoined}>
            OK
          </button>
        </div>
      )}
      {status.notes.map((note) => (
        <div key={note.id} className="dibs-hub-banner" role="status" data-tone="info">
          <span className="dibs-sync-banner-text">{noteText(note)}</span>
          <button type="button" className="dibs-hub-banner-action" onClick={() => dismiss(note.id)}>
            OK
          </button>
        </div>
      ))}
    </div>
  );
}
