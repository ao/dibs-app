/**
 * Global accelerators the OS refused.
 *
 * Fetched on mount and again on every `settings:changed`, because a rebind is what both
 * creates and resolves one: the user picks a chord, Rust hands it to the OS, and the
 * answer arrives too late for the write's own reply. Listening to the event the write
 * already emits means no polling and no second command.
 */
import { useCallback, useEffect, useState } from 'react';
import type { HotkeyConflict } from '@dibs/api';
import { invoke, onEvent } from '../../ipc/client';

export interface UseHotkeyConflicts {
  readonly conflicts: readonly HotkeyConflict[];
}

export function useHotkeyConflicts(): UseHotkeyConflicts {
  const [conflicts, setConflicts] = useState<readonly HotkeyConflict[]>([]);

  const refresh = useCallback(() => {
    invoke<HotkeyConflict[]>('hotkey_conflicts')
      .then((found) => setConflicts(found ?? []))
      .catch((err: unknown) => {
        // Silent, and deliberately: this hook exists to *report* a degradation, and a
        // build whose backend does not answer it yet must not draw a banner about the
        // banner. An empty list is the same thing the working case returns.
        setConflicts([]);
        console.debug('[clipboard] hotkey conflicts unavailable', err);
      });
  }, []);

  useEffect(() => {
    refresh();

    // `onEvent` resolves the unsubscribe, so it cannot be returned from the effect
    // directly. Held in a local and applied in the cleanup, with a `cancelled` flag for
    // the case where the effect is torn down before the subscription lands — otherwise a
    // fast unmount leaks a listener that outlives the component.
    let cancelled = false;
    let unlisten: (() => void) | null = null;
    void onEvent('settings:changed', refresh).then((off) => {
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

  return { conflicts };
}
