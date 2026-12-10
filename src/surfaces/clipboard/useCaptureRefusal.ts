/**
 * A copy the capture loop refused for its size, waiting to be shown.
 *
 * Fetched on mount and taken from every `capture:refused`. Both, and the reason is when this
 * happens: the user copies in another app while the panel is hidden, and opens Dibs later to
 * find the copy — so the mount read is the one that usually matters, and the event covers a
 * panel that is already open. Same shape as `useHotkeyConflicts`, for the same kind of fact.
 */
import { useCallback, useEffect, useState } from 'react';
import type { CaptureRefusal } from '@dibs/api';
import { invoke, onEvent } from '../../ipc/client';

export interface UseCaptureRefusal {
  /** The refused copy, or `null` — every ordinary session. */
  readonly refusal: CaptureRefusal | null;
  /** Clear the refusal the banner drew. Rust clears it only if it is still that one. */
  readonly dismiss: (refusal: CaptureRefusal) => void;
}

export function useCaptureRefusal(): UseCaptureRefusal {
  const [refusal, setRefusal] = useState<CaptureRefusal | null>(null);

  useEffect(() => {
    let cancelled = false;
    invoke<CaptureRefusal | null>('capture_refusal')
      .then((found) => {
        if (!cancelled) setRefusal(found ?? null);
      })
      .catch((err: unknown) => {
        // Silent, by the rule `useHotkeyConflicts` states: a hook that reports a degradation
        // must not draw a banner about the banner when the backend cannot answer it.
        if (!cancelled) setRefusal(null);
        console.debug('[clipboard] capture refusal unavailable', err);
      });

    // `onEvent` resolves the unsubscribe; the `cancelled` flag covers a teardown that lands
    // before the subscription does, which would otherwise leak a listener.
    let unlisten: (() => void) | null = null;
    void onEvent('capture:refused', (payload) => {
      if (!cancelled) setRefusal(payload as CaptureRefusal);
    }).then((off) => {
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
  }, []);

  const dismiss = useCallback((shown: CaptureRefusal) => {
    // Hidden at once rather than after the round trip: the click is the user saying they have
    // read it, and a banner that lingers until Rust answers reads as a button that did nothing.
    // A newer refusal arriving meanwhile replaces this one through the event, as it should.
    // By `id`, never `at`: `at` has second precision, so two refusals in one second share it.
    setRefusal((live) => (live?.id === shown.id ? null : live));
    invoke('dismiss_capture_refusal', { id: shown.id }).catch((err: unknown) => {
      console.debug('[clipboard] could not dismiss the capture refusal', err);
    });
  }, []);

  return { refusal, dismiss };
}
