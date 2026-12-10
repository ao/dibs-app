/**
 * The updater's state, kept current.
 *
 * Fetched on mount, then replaced by every `update:status` event — Rust emits one whenever a
 * check starts or ends and at every whole percent of a download, so an update found while
 * the panel is open appears without reopening it. Refetched on `settings:changed` too,
 * because `automatic` mirrors `updates.checkAutomatically` and About says when it is off.
 *
 * **Silent when the backend has no updater** (`state not managed` off macOS, or a backend one
 * version behind): `status` stays `null` and nothing is drawn. Same rule as
 * `useDatabaseRecovery` — a hook that reports on a feature must not draw a banner about its
 * own absence.
 */
import { useCallback, useEffect, useState } from 'react';
import type { UpdateStatus } from '@dibs/api';
import { onEvent } from '../../ipc/client';
import { checkForUpdates, dismissUpdate, installUpdate, updateStatus } from './updateIpc';

export interface UseUpdateStatus {
  readonly status: UpdateStatus | null;
  readonly check: () => void;
  readonly install: () => void;
  readonly dismiss: () => void;
}

export function useUpdateStatus(): UseUpdateStatus {
  const [status, setStatus] = useState<UpdateStatus | null>(null);

  const refresh = useCallback(() => {
    updateStatus()
      .then(setStatus)
      .catch((err: unknown) => {
        setStatus(null);
        console.debug('[updates] no updater in this build', err);
      });
  }, []);

  useEffect(() => {
    refresh();
    let cancelled = false;
    const offs: Array<() => void> = [];
    const keep = (off: () => void) => {
      if (cancelled) off();
      else offs.push(off);
    };
    void onEvent('update:status', (payload) => setStatus(payload as UpdateStatus)).then(keep);
    void onEvent('settings:changed', refresh).then(keep);
    return () => {
      cancelled = true;
      for (const off of offs) off();
    };
  }, [refresh]);

  const check = useCallback(() => {
    checkForUpdates()
      .then(setStatus)
      .catch((err: unknown) => console.debug('[updates] check unavailable', err));
  }, []);

  const install = useCallback(() => {
    // A rejection is already on screen: Rust records the failure and emits it before the
    // command returns, and the banner renders that. Showing the rejection too would say the
    // same thing twice in two places.
    installUpdate().catch((err: unknown) => console.debug('[updates] install did not complete', err));
  }, []);

  const dismiss = useCallback(() => {
    dismissUpdate()
      .then(setStatus)
      .catch((err: unknown) => console.debug('[updates] dismiss unavailable', err));
  }, []);

  return { status, check, install, dismiss };
}
