/**
 * The "by meaning" group's data: what `semantic_search` finds for the query, in All only.
 *
 * Rust does the work (`src-tauri/src/recall/hybrid.rs`): it embeds the query on the device,
 * scans the vectors, blends them with the index and with plain date and app words, and never
 * returns a hidden clip. This hook only debounces, drops stale replies and follows its clips —
 * the same shape as `useCalc`, at the 120ms `useQueryLatches` waits, because this group sits
 * *below* the clips and arriving a little later moves nothing under the user's finger.
 *
 * **It follows its clips** (`patchMeaning`). A delete, a hide, a rename, a pin or Clear history
 * reaches the group the moment Rust announces it, as it reaches every other clip source in the
 * panel. Before, the results were a snapshot until the query changed, so a clip hidden while it
 * was shown here kept its text on screen. A Clear takes every clip out of the group at once and
 * then asks again, so the pinned ones a Clear keeps come back, as Rust finds them.
 */
import { useEffect, useRef, useState } from 'react';
import { onDibsEvent } from '../../ipc/events';
import { patchMeaning, type ClipEvent } from './recall';
import { semanticSearch, type SemanticResults } from './recallIpc';

const DEBOUNCE_MS = 120;

export function useMeaning(query: string, enabled: boolean): SemanticResults | null {
  const [results, setResults] = useState<SemanticResults | null>(null);
  /** The newest request: an out-of-order reply must not overwrite a newer one. */
  const latest = useRef(0);
  /**
   * What happened to clips since the newest request went out, while it is out — `null` when no
   * request is, so nothing collects on a panel left open with no query. Its reply was computed by
   * a scan that may have run before them — a clip hidden meanwhile is still in it, as it was — so
   * they are applied to the reply before it is shown. Idempotent, so an event the scan already
   * saw changes nothing.
   */
  const since = useRef<ClipEvent[] | null>(null);
  /** Counts the Clears heard: each asks the query again, for the clips that survived it. */
  const [clears, setClears] = useState(0);

  // Once, on mount: one subscription for the life of the panel, and a functional update, so no
  // handler acts on an older render's results (COMMON.md class 2).
  useEffect(() => {
    let live = true;
    const offs: (() => void)[] = [];
    const track = (p: Promise<() => void>) =>
      void p.then((off) => {
        if (live) offs.push(off);
        else off();
      });
    const follow = (event: ClipEvent) => {
      since.current?.push(event);
      setResults((current) => patchMeaning(current, event));
      if (event.type === 'cleared') setClears((n) => n + 1);
    };
    track(onDibsEvent('clip:removed', ({ id }) => follow({ type: 'removed', id })));
    track(onDibsEvent('clip:updated', (clip) => follow({ type: 'updated', clip })));
    track(onDibsEvent('history:cleared', () => follow({ type: 'cleared' })));
    return () => {
      live = false;
      for (const off of offs) off();
    };
  }, []);

  useEffect(() => {
    const trimmed = query.trim();
    if (!enabled || trimmed === '') {
      latest.current += 1;
      // A request still out is dropped by the line above, so nothing will read what it heard:
      // stop collecting, or a panel left open with no query keeps every event for its life.
      since.current = null;
      setResults(null);
      return;
    }
    const timer = setTimeout(() => {
      const seq = ++latest.current;
      since.current = [];
      semanticSearch(trimmed)
        .then((answer) => {
          if (seq !== latest.current) return;
          const heard = since.current ?? [];
          since.current = null;
          setResults(heard.reduce<SemanticResults | null>(patchMeaning, answer));
        })
        .catch((err: unknown) => {
          // The group adds to a list that already works; a backend without the command, or a
          // failed scan, leaves the list as it was rather than putting an error over it.
          if (seq !== latest.current) return;
          since.current = null;
          setResults(null);
          console.debug('[clipboard] search by meaning unavailable', err);
        });
    }, DEBOUNCE_MS);
    return () => clearTimeout(timer);
  }, [enabled, query, clears]);

  return results;
}
