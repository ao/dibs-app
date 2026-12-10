/**
 * "Clear" — the one control in this panel that removes many clips at once.
 *
 * ## It asks, and it says how to take it back
 *
 * A clear is held for `clipboard.keepDeletedForDays` and one ⌘Z puts the whole of it back
 * (`DIBS-M55`, `store::trash`). It still asks first — `AGENTS.md` §1.2 counts
 * recoverable-but-annoying as destructive, and a cleared history is the most annoying thing to
 * have to walk back — and the body now states the horizon instead of "this cannot be undone",
 * which became false the day the window landed. The number is the setting's, never the copy's
 * (`DIBS-099` criterion 12): a hard-coded "7 days" would lie to every user who changed it.
 *
 * The exception is said where it bites: a **hidden** clip is erased at once, because hiding it
 * was the user saying its contents should stop existing. Hidden clips are always pinned, so
 * only the pins-included button reaches them, and the note under that choice says so.
 *
 * ## And one choice that cannot be taken back
 *
 * A window of at least a day means a cleared history is still on the Mac, and anyone at its
 * keyboard can press ⌘Z and read it — which is wrong for the user clearing *because* someone
 * else is about to use it. "Erase everything now" is that user's door: every clip, pinned and
 * named ones included, everything already in the window, and Ask's kept conversations on this
 * Mac (the owner's decision, 2026-11-05), every saved shell command and its output gone at once;
 * a command Dibs is still running is stopped and does not resume
 * (`erase_history` → `store::trash::forget_everything`). §1.2 for a verb with no undo: it is
 * in its own row under a sentence that names everything it destroys, it is the loudest
 * danger in the sheet rather than one more outlined button, and it is never the default.
 *
 * **And it asks again, with Cancel as the default.** The erase row comes after the default
 * button, so it is the default's ⇥ neighbour: ⇥ then ↵ from a sheet that opened on "Clear
 * unpinned" used to erase everything. Pressing it now opens a second sheet that names the
 * counts — "Erase 40 clips and 3 deleted items?" — and opens on Cancel, so ↵ ↵ ↵ cannot
 * get there and ⇥ ↵ ⇥ ↵ is a deliberate act.
 *
 * ## A damaged shell history has its own exit
 *
 * A clip erase can remove the clip but fail to redact command output when `commands.db` is
 * damaged or came from a newer build. The Clear sheet therefore offers **Reset shell history**:
 * another separately confirmed destructive step that stops any command Dibs is still running,
 * removes every saved command and output,
 * retires the pending scrub, and leaves clips, boards, snippets and notes alone. The launch alert
 * and erase error point to this exact control, so the retry cannot strand the user.
 *
 * ## Two buttons, not one with a checkbox
 *
 * `clear_history` takes `keepPinned` and it is not optional, because **naming a
 * clip pins it**: `store::clips::set_label` sets `pinned` in the same transaction,
 * since every eviction budget selects `WHERE pinned = 0` and a name on a clip that
 * gets evicted after 999 copies is not a feature. The consequence is that the
 * pinned set is, in practice, the set of clips the user deliberately saved and
 * named — the API token, the staging key, the licence — and destroying it is a
 * different act from clearing a history.
 *
 * So it is a different button. Maccy draws the same line ("Clear" versus "Clear
 * all"); a single button with a checkbox next to it does not, because a checkbox
 * has a remembered state and this decision must be made fresh every time.
 *
 * The safe choice is the default and the one ↵ performs. Nothing here is
 * pre-selected that destroys a named credential.
 *
 * ## And what happens on the other Macs
 *
 * With sync on, a Clear deletes on the other Macs too, and an erase erases there — each when it
 * next syncs, and each says who erased (`sync::local`'s `ErasedEverything`, decided 2026-10-28).
 * What an erase does NOT reach is said as plainly: the encrypted copies already written to the
 * sync folder stay there until "Erase synced data" in Settings › Sync (Dibs does not compact the
 * folder yet), and iCloud Drive keeps deleted files in Recently Deleted for 30 days after that. The
 * sentences are `syncText.ts`'s, from the sync status Rust sends. With sync off here the erase is
 * this Mac's alone, and the sheet says so only where a synced copy exists — what this Mac sent
 * stays in the folder; while no other Mac has joined, nothing has left this Mac; and before the
 * status is read, it says what is true either way rather than nothing (upgrade-sync-ux #13).
 *
 * ## No counts
 *
 * Tempting, and wrong. The only clip list this panel holds is a *page* of the
 * history — capped by `clipboard.historySize`, and in exact mode already filtered
 * by the search field — so "removes 3 clips" would be a confident lie the moment
 * anything is typed in the search box. The authoritative number is the one
 * `clear_history` returns, so it is reported afterwards, in the toast, where it is
 * true.
 */
import { useState } from 'react';
import { DestructiveConfirmButton } from '../../ui/DestructiveConfirmation';
import { clearSyncText, eraseSyncText } from '../sync/syncText';
import { useSyncStatus } from '../sync/useSyncStatus';
import { PanelSheet } from './PanelSheet';
import { appInfo, resetShellHistory } from './appIpc';
import { deletedItems } from './clipboardIpc';
import { pluralize } from './format';
import { clearHorizon } from './undoDelete';
import { CLEAR_KEEPS_BOARD_CLIPS, eraseEverythingKeeps } from './boards/eraseCopy';

/** The shell part of Erase everything, said before both steps of its confirmation. */
const ERASE_SHELL_HISTORY =
  'Every saved shell command and its output is permanently removed. Any command Dibs is still running is stopped and does not resume.';

/** The second step's question, with the counts once they are known. */
export function eraseQuestion(counts: { clips: number; deleted: number } | null): string {
  if (counts === null) return 'Erase the whole history?';
  return `Erase ${pluralize(counts.clips, 'clip')} and ${pluralize(counts.deleted, 'deleted item')}?`;
}

export interface ClearConfirmProps {
  /** `keepPinned` — `true` from the safe button, `false` from the explicit one. */
  readonly onConfirm: (keepPinned: boolean) => void;
  /** "Erase everything now" — the whole history and the delete window, with no undo. */
  readonly onErase: () => void;
  readonly onCancel: () => void;
  /** `clipboard.keepDeletedForDays` — how long ⌘Z can put a cleared clip back. */
  readonly keepDays: number;
}

export function ClearConfirm({ onConfirm, onErase, onCancel, keepDays }: ClearConfirmProps) {
  const [erasing, setErasing] = useState(false);
  const [resettingShell, setResettingShell] = useState(false);
  const [shellReset, setShellReset] = useState<'idle' | 'running' | 'done'>('idle');
  const [shellResetError, setShellResetError] = useState<string | null>(null);
  const [counts, setCounts] = useState<{ clips: number; deleted: number } | null>(null);
  // What the other Macs will do, when this Mac syncs with them: read once the sheet opens.
  const [sync] = useSyncStatus();
  const eraseElsewhere = eraseSyncText(sync);
  const clearElsewhere = clearSyncText(sync);

  const askToErase = () => {
    setErasing(true);
    // The store's own numbers: the panel's page of clips is a window onto the history,
    // not a count of it.
    // "Deleted items" are every one the window holds — its boards and snippets too, which the
    // erase takes with its clips (`boards::forget_with_history`; final hunt 040 #5).
    Promise.all([appInfo(), deletedItems()])
      .then(([info, held]) => setCounts({ clips: info.clipCount, deleted: held.count + (held.boards ?? 0) + (held.snippets ?? 0) }))
      .catch(() => setCounts(null));
  };

  if (resettingShell) {
    const resetNow = () => {
      if (shellReset === 'running') return;
      setShellReset('running');
      setShellResetError(null);
      return resetShellHistory()
        .then(() => setShellReset('done'))
        .catch((error: unknown) => {
          setShellReset('idle');
          setShellResetError(error instanceof Error ? error.message : String(error));
        });
    };
    return (
      <PanelSheet key="shell-reset" title="Reset shell history?" onDismiss={() => setResettingShell(false)}>
        <p className="dibs-hub-sheet-body">
          Every saved command and its output is permanently removed. This cannot be undone. Any
          command Dibs is still running is stopped and does not resume. Your clipboard clips,
          boards, snippets and notes are not changed.
        </p>
        {shellReset === 'done' && (
          <p className="dibs-hub-sheet-note" role="status">
            Shell history was reset. Your clips were not changed.
          </p>
        )}
        {shellResetError !== null && (
          <p className="dibs-hub-sheet-note dibs-hub-error" role="alert">
            Reset failed: {shellResetError}
          </p>
        )}
        <div className="dibs-hub-sheet-buttons">
          <DestructiveConfirmButton
            type="button"
            className="dibs-hub-sheet-btn"
            data-danger
            disabled={shellReset !== 'idle'}
            onConfirm={resetNow}
          >
            {shellReset === 'running' ? 'Resetting…' : 'Reset shell history for good'}
          </DestructiveConfirmButton>
          <button
            type="button"
            className="dibs-hub-sheet-btn"
            data-primary
            data-default
            onClick={() => setResettingShell(false)}
          >
            {shellReset === 'done' ? 'Done' : 'Cancel'}
          </button>
        </div>
      </PanelSheet>
    );
  }

  if (erasing) {
    // Its own sheet, keyed, so it mounts afresh and `PanelSheet` puts focus on *its*
    // default — Cancel — instead of leaving it on the button that brought it here.
    return (
      <PanelSheet key="erase" title={eraseQuestion(counts)} onDismiss={onCancel}>
        <p className="dibs-hub-sheet-body">
          This cannot be undone. Every clip — pinned and named ones too — and everything kept
          for ⌘Z is erased: its text is overwritten in Dibs&apos;s database and its files are
          deleted. {eraseEverythingKeeps()} {ERASE_SHELL_HISTORY}
        </p>
        {eraseElsewhere.map((sentence) => (
          <p key={sentence} className="dibs-hub-sheet-note" data-sync-erase>
            {sentence}
          </p>
        ))}
        <div className="dibs-hub-sheet-buttons">
          <DestructiveConfirmButton type="button" className="dibs-hub-sheet-btn" data-danger data-erase onConfirm={onErase}>
            Erase for good
          </DestructiveConfirmButton>
          <button
            type="button"
            className="dibs-hub-sheet-btn"
            data-primary
            data-default
            onClick={onCancel}
          >
            Cancel
          </button>
        </div>
      </PanelSheet>
    );
  }

  return (
    <PanelSheet title="Clear the history?" onDismiss={onCancel}>
      <p className="dibs-hub-sheet-body">{clearHorizon(keepDays)}</p>
      <p className="dibs-hub-sheet-note">
        Pinned clips are kept. Naming a clip pins it, so anything you have named — a
        token, a key — survives unless you choose otherwise below. {CLEAR_KEEPS_BOARD_CLIPS} Hidden
        clips are erased at once and cannot be put back.
      </p>
      {clearElsewhere !== null && (
        <p className="dibs-hub-sheet-note" data-sync-clear>
          {clearElsewhere}
        </p>
      )}

      <div className="dibs-hub-sheet-buttons">
        <button type="button" className="dibs-hub-sheet-btn" onClick={onCancel}>
          Cancel
        </button>
        {/* Left of the default, never right of it: on this platform the rightmost
            button is the primary one, and the primary one here must not be the
            button that deletes named credentials. */}
        <DestructiveConfirmButton
          type="button"
          className="dibs-hub-sheet-btn"
          data-danger
          onConfirm={() => onConfirm(false)}
        >
          {/* "Board clips" too: "Keep pinned" keeps the clips on boards (`trash::clear_list`), and
              this takes them — which its label did not say (final hunt 040 nit). */}
          Clear everything, pins and board clips included
        </DestructiveConfirmButton>
        <DestructiveConfirmButton
          type="button"
          className="dibs-hub-sheet-btn"
          data-primary
          data-default
          onConfirm={() => onConfirm(true)}
        >
          Clear unpinned
        </DestructiveConfirmButton>
      </div>

      <p className="dibs-hub-sheet-note" id="dibs-hub-erase-note">
        To make the history gone now instead, erase it: every clip — pinned and named ones
        too — and everything deleted in the last {pluralize(keepDays, 'day')} has its text
        overwritten in Dibs&apos;s database and its files deleted, and ⌘Z cannot bring any of
        it back. {eraseEverythingKeeps()} {ERASE_SHELL_HISTORY} It asks once more first.
      </p>
      <div className="dibs-hub-sheet-buttons">
        <button
          type="button"
          className="dibs-hub-sheet-btn"
          data-danger
          data-erase
          aria-describedby="dibs-hub-erase-note"
          onClick={askToErase}
        >
          Erase everything now — cannot be undone
        </button>
      </div>

      <p className="dibs-hub-sheet-note" id="dibs-hub-shell-reset-note">
        If an erase says command output remains because commands.db is damaged or came from a
        newer Dibs, reset only the shell history. Every saved command and output is permanently
        removed; your clips are not changed. It asks once more first.
      </p>
      <div className="dibs-hub-sheet-buttons">
        <button
          type="button"
          className="dibs-hub-sheet-btn"
          data-danger
          aria-describedby="dibs-hub-shell-reset-note"
          onClick={() => setResettingShell(true)}
        >
          Reset shell history…
        </button>
      </div>
    </PanelSheet>
  );
}
