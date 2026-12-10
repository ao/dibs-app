/**
 * What this query has meant before.
 *
 * The learned half of the ordering — Alfred calls it Top Result Keyword Latching, Raycast
 * keys its frecency to the query string, Tuna "remembers the query you used". All three bind
 * the preference to the **exact string typed** rather than to the item globally, and all three
 * retrain in two or three picks. That, not fuzzy matching, is why the right thing is first.
 *
 * ## What this hook deliberately does not do
 *
 * It does not score. `LatchedTarget` carries an ordinal `rank` and no magnitude, and this hook
 * passes it through untouched. The reason is a bug open in three competitors — one of them for
 * nine years: Sol #315 and Cerebro #313 both compare "has this ever been chosen" *before*
 * comparing match quality, so a single historical pick outranks every exact prefix match
 * forever. Typing `cal` surfaces an app called "Cap". Kunkun #131 is the same class.
 *
 * So the contract is: tier by textual match first, and use `rank` only to order rows already
 * in the same tier. `rows.ts` is where that happens; this file only fetches.
 */
import { useEffect, useRef, useState } from 'react';
import type { LatchTargetKind, LatchedTarget } from '@dibs/api';
import { invoke } from '../../ipc/client';

/**
 * Longer than the 60ms the lists use.
 *
 * A latch lookup is not what the user is waiting for — the rows are already on screen and
 * correctly ordered without it, and reordering them *late* is worse than reordering them
 * never. 120ms lands after the burst of a typed word rather than inside it.
 */
const DEBOUNCE_MS = 120;

export interface UseQueryLatches {
  readonly latches: readonly LatchedTarget[];
  /**
   * Remember that this query resolved to this thing.
   *
   * Called on *commit* — ↵ or a click — and never on selection, because moving the cursor over
   * a row is not a statement that it was the right one. Alfred learns from what you actioned,
   * and one arrow-key press through a list would otherwise train every row it passed.
   */
  readonly record: (kind: LatchTargetKind, id: string) => void;
}

export function useQueryLatches(query: string, enabled: boolean): UseQueryLatches {
  const [latches, setLatches] = useState<readonly LatchedTarget[]>([]);

  /** The newest request. An out-of-order reply must not overwrite a newer answer. */
  const latest = useRef(0);
  /**
   * The query as it was when the list was last drawn.
   *
   * Held in a ref so `record` can name the query the user actually committed under, rather
   * than whatever the field holds by the time a promise resolves.
   */
  const queryRef = useRef(query);
  queryRef.current = query;

  useEffect(() => {
    if (!enabled) return;

    const trimmed = query.trim();
    if (trimmed === '') {
      // An empty query is unlatchable by design — it is a prefix of everything, so one stray ↵
      // on an empty field would pin that row forever. `store::latch` refuses it too; not asking
      // is just not paying for the round trip.
      latest.current += 1;
      setLatches([]);
      return;
    }

    const timer = setTimeout(() => {
      const seq = ++latest.current;
      invoke<LatchedTarget[]>('list_query_latches', { query: trimmed })
        .then((found) => {
          if (seq !== latest.current) return;
          setLatches(found ?? []);
        })
        .catch((err: unknown) => {
          // Swallowed to a debug line, and this is the one place in the surface where that is
          // right: latching only ever *refines* an order that is already correct, so a failed
          // lookup costs the user nothing they can see. A toast would report a problem about a
          // feature whose absence is invisible.
          if (seq !== latest.current) return;
          setLatches([]);
          console.debug('[clipboard] latches unavailable', err);
        });
    }, DEBOUNCE_MS);

    return () => clearTimeout(timer);
  }, [enabled, query]);

  return {
    latches,
    record: (kind, id) => {
      const trimmed = queryRef.current.trim();
      if (trimmed === '') return;
      void invoke('record_query_choice', { query: trimmed, kind, id }).catch((err: unknown) => {
        console.debug('[clipboard] could not record the choice', err);
      });
    },
  };
}
