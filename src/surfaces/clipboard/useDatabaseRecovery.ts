/**
 * Whether this launch started with an empty history because the old one was damaged — and
 * whether damage has been found since, which the next launch will repair the same way.
 *
 * `store::recovery::open_or_recover` moves an unreadable database aside and starts clean, so
 * the app opens instead of refusing to — which is the right trade, and also a silent one. "My
 * clipboard history is gone" is a far more alarming thing to discover than a dead hotkey, and
 * the only reason the user can act on it is that the damaged file still exists.
 *
 * The recovery is fetched once, and deliberately **not** subscribed to: a database is opened once
 * per process, so that value cannot change while the window is up. The damage can — the daily
 * integrity check, or a query, finds it while Dibs runs (`store::integrity`) — so it is fetched
 * on mount and taken from every `database:damaged`, the way `useCaptureRefusal` takes a refusal.
 */
import { useEffect, useState } from 'react';
import type { DatabaseDamage, DatabaseRecovery } from '@dibs/api';
import { invoke, onEvent } from '../../ipc/client';

export interface UseDatabaseRecovery {
  /** The quarantined database, or `null` — which is every ordinary launch. */
  readonly recovery: DatabaseRecovery | null;
  /** Damage found while this session ran, or `null` — every ordinary session. */
  readonly damage: DatabaseDamage | null;
}

export function useDatabaseRecovery(): UseDatabaseRecovery {
  const [recovery, setRecovery] = useState<DatabaseRecovery | null>(null);
  const [damage, setDamage] = useState<DatabaseDamage | null>(null);

  useEffect(() => {
    let cancelled = false;
    invoke<DatabaseRecovery | null>('database_recovery')
      .then((found) => {
        if (!cancelled) setRecovery(found ?? null);
      })
      .catch((err: unknown) => {
        // Silent, and the rule is the same one `useHotkeyConflicts` follows: this hook exists
        // to *report* a degradation, so a build whose backend does not answer it must not draw
        // a banner about the banner. `null` is what the healthy case returns anyway.
        if (!cancelled) setRecovery(null);
        console.debug('[clipboard] database recovery state unavailable', err);
      });
    invoke<DatabaseDamage | null>('database_damage')
      .then((found) => {
        // `??`, not `=`: an event that landed before this answer is the newer news.
        if (!cancelled) setDamage((live) => live ?? found ?? null);
      })
      .catch((err: unknown) => {
        console.debug('[clipboard] database damage state unavailable', err);
      });

    // As `useCaptureRefusal`: the flag covers a teardown that lands before the subscription.
    let unlisten: (() => void) | null = null;
    void onEvent('database:damaged', (payload) => {
      if (!cancelled) setDamage(payload as DatabaseDamage);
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

  return { recovery, damage };
}
