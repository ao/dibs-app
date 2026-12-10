/**
 * The sync status, kept current: read once on mount, then replaced by every `sync:status` event
 * Rust emits after a round.
 *
 * A failed read is `null`, not an error: the footer and the banner mount inside the main window,
 * whose tests run against a fake that knows nothing of sync, and a status that cannot be read is a
 * status that is not shown — the Settings page is where a read error is reported.
 */
import { useEffect, useState } from 'react';
import { onDibsEvent } from '../../ipc/events';
import { syncStatus } from './syncIpc';
import type { SyncStatusView } from './types';

export function useSyncStatus(): [SyncStatusView | null, (next: SyncStatusView) => void] {
  const [status, setStatus] = useState<SyncStatusView | null>(null);
  useEffect(() => {
    let live = true;
    syncStatus()
      .then((s) => live && setStatus(s))
      .catch(() => {});
    let off: (() => void) | null = null;
    void onDibsEvent('sync:status', (payload) => {
      if (live) setStatus(payload);
    }).then((unlisten) => {
      if (live) off = unlisten;
      else unlisten();
    });
    return () => {
      live = false;
      off?.();
    };
  }, []);
  return [status, setStatus];
}
