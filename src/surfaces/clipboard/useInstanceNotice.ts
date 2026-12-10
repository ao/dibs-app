/**
 * Which build is running, when it is not the one the user last asked for (`instance.rs`).
 *
 * Fetched on mount and again on every `surface:shown`. Rust sets the notice just *before* it
 * shows the hub — a launch of an older copy, or this build being started again after a
 * handover that failed — so the show is exactly when there is something new to read. Riding
 * the event that already exists means no event of its own, the way `useHotkeyConflicts` rides
 * `settings:changed`.
 */
import { useCallback, useEffect, useState } from 'react';
import type { InstanceNotice } from '@dibs/api';
import { invoke, onEvent } from '../../ipc/client';

export interface UseInstanceNotice {
  readonly notice: InstanceNotice | null;
  /** Take the banner down here and in Rust, so the next show does not put it back. */
  readonly dismiss: () => void;
  /** *Switch anyway*: Rust hands over to the copy it recorded. Rejects with its reason. */
  readonly switchAnyway: () => Promise<void>;
}

export function useInstanceNotice(): UseInstanceNotice {
  const [notice, setNotice] = useState<InstanceNotice | null>(null);

  const refresh = useCallback(() => {
    invoke<InstanceNotice | null>('instance_notice')
      .then((found) => setNotice(found ?? null))
      .catch((err: unknown) => {
        // Silent, as in `useHotkeyConflicts`: this hook reports a condition, and a backend
        // that cannot answer it must not draw a banner about the banner.
        setNotice(null);
        console.debug('[clipboard] instance notice unavailable', err);
      });
  }, []);

  useEffect(() => {
    refresh();
    // Held in a local with a `cancelled` flag, for the unmount that beats the subscription.
    let cancelled = false;
    let unlisten: (() => void) | null = null;
    void onEvent('surface:shown', refresh).then((off) => {
      if (cancelled) {
        off();
        return;
      }
      unlisten = off;
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [refresh]);

  const dismiss = useCallback(() => {
    setNotice(null);
    invoke<void>('dismiss_instance_notice').catch((err: unknown) => {
      // The banner is already down; the cost of a lost dismiss is that it returns on the
      // next show, which says the same true thing again.
      console.debug('[clipboard] could not dismiss the instance notice', err);
    });
  }, []);

  const switchAnyway = useCallback(() => invoke<void>('switch_to_requested_build'), []);

  return { notice, dismiss, switchAnyway };
}
