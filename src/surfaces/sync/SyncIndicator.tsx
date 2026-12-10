/**
 * The footer's sync word — Sync ready, Synced, Syncing…, Sync paused, Sync waiting, Sync problem —
 * with the detail on hover. "Sync ready" is the owner's ruling 1: on, and nothing from the history
 * leaves this Mac until another Mac joins; its hover says how to add one.
 *
 * A `<span>`, not a button. The footer's keyboard walk visits its buttons, and its tests pin four of
 * them against the narrowest window's pixel budget; a status is something to read, and the place to
 * act on a problem is the banner above the list (`SyncNotesBanner`) and Settings › Sync. Nothing is
 * drawn while sync is off.
 */
import { footerDetail, footerState, footerWord } from './syncText';
import { useSyncStatus } from './useSyncStatus';
import './sync.css';

export function SyncIndicator() {
  const [status] = useSyncStatus();
  if (status === null) return null;
  const word = footerWord(status);
  if (word === null) return null;
  return (
    <span className="dibs-sync-indicator" data-state={footerState(status)} title={footerDetail(status)} role="status" aria-live="polite">
      <span className="dibs-sync-dot" aria-hidden="true" />
      {word}
    </span>
  );
}
