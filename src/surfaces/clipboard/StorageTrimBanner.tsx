/**
 * "Dibs removed your oldest clips to stay under Maximum total size."
 *
 * ## Why a banner and not a log line
 *
 * `clipboard.maxTotalBytes` ships on, at 2 GiB, and with the item count unlimited by default it
 * is the one budget that removes clips in ordinary use — the one a user never set. A removal
 * nobody asked for that nothing on screen mentions is how "keeps everything" quietly becomes
 * "deletes the oldest": the user would discover it months later as a clip that is simply gone
 * (AGENTS.md §1.1). The eviction counts used to reach `tracing::debug!` and nowhere else.
 *
 * So it shows the notice `store::clips::TrimLedger` keeps: how many went since the user last
 * dismissed it, against what limit, and whether the history is still over it — with the setting
 * that would stop it. It stays until dismissed (a 2.5-second toast is too easy to miss for
 * something that cannot be undone), it is read from Rust when the panel mounts (a trim made while
 * no window was open would otherwise never be shown), and every `history:trimmed` replaces it,
 * because each carries the whole notice rather than one pass's share. Sizes are in the binary
 * units Settings uses for the same number.
 */
import { useEffect, useState } from 'react';
import type { HistoryTrimmedPayload } from '@dibs/api';
import { onDibsEvent } from '../../ipc/events';
import { humanBytes } from '../settings/schema';
import { dismissHistoryTrim, historyTrim } from './appIpc';

export interface StorageTrimBannerProps {
  /** Open Settings at its Storage section, where the budget is. */
  readonly onOpenStorage: () => void;
}

export function StorageTrimBanner({ onOpenStorage }: StorageTrimBannerProps) {
  const [notice, setNotice] = useState<HistoryTrimmedPayload | null>(null);

  useEffect(() => {
    let live = true;
    let off: (() => void) | undefined;
    // The event first, so a trim during the read below is not lost; the read only fills
    // in a notice that predates the panel, and never overwrites a newer one.
    void onDibsEvent('history:trimmed', (payload) => {
      if (live) setNotice(payload);
    }).then((unsubscribe) => {
      if (live) off = unsubscribe;
      else unsubscribe();
    });
    // An older backend without the command, or a failed read, is the same as no notice.
    historyTrim()
      .then((kept) => {
        if (live && kept) setNotice((current) => current ?? kept);
      })
      .catch(() => {});
    return () => {
      live = false;
      off?.();
    };
  }, []);

  if (notice === null || notice.removed === 0) return null;

  const limit = humanBytes(notice.budgetBytes);
  const count =
    notice.removed === 1 ? 'the oldest clip' : `the ${notice.removed.toLocaleString()} oldest clips`;

  return (
    // `status`, not `alert`: nothing is broken and nothing needs doing this second — but it is
    // a fact about the user's data, so it is announced and it stays.
    <div className="dibs-hub-banner" role="status">
      <span className="dibs-hub-banner-mark" aria-hidden>
        i
      </span>
      <span>
        <strong>
          {notice.stillOver
            ? `Removing the oldest clips to get back under ${limit}: ${notice.removed.toLocaleString()} so far.`
            : `Removed ${count} to stay under ${limit}.`}
        </strong>{' '}
        {/* No promise of when: the drain removes a dozen clips a pass and rests between passes,
            so a large copy over a deep history takes minutes to clear, not seconds. */}
        {notice.stillOver ? 'More will go in the background. ' : 'Pinned clips are never removed. '}
        <button type="button" className="dibs-hub-banner-action" onClick={onOpenStorage}>
          Storage settings
        </button>{' '}
        <button
          type="button"
          className="dibs-hub-banner-action"
          onClick={() => {
            setNotice(null);
            void dismissHistoryTrim().catch(() => {});
          }}
        >
          Dismiss
        </button>
      </span>
    </div>
  );
}
