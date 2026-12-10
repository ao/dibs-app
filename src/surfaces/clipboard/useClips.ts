/**
 * Candidate clips for the list, kept live.
 *
 * ## Where the search actually happens
 *
 * In SQL, for all four modes. `store::search` implements exact, fuzzy, regex and
 * mixed over the clip's full text, and the mode this hook is in is sent with the
 * query — so **the backend filters and this surface draws what comes back**.
 * `results.ts` ranks and highlights; it no longer decides membership, because a
 * clip can match 5 KB into a document that the 4 KB `previewText` this renderer
 * holds does not reach.
 *
 * It used to run the other way round for three modes of the four: a substring
 * `LIKE` over `preview_text` was all the backend understood, so fuzzy, regex and
 * mixed asked for an unfiltered 5,000-row page and narrowed it here.
 * `queryForBackend` is still the one boundary to change if some future mode
 * should stop being SQL's.
 *
 * One consequence is worth stating because it changes what a caller can assume:
 * **narrowing is asynchronous in every mode now.** Fuzzy used to happen in the
 * keystroke's own render, so the list was correct by the time the key returned;
 * every mode now costs the `DEBOUNCE_MS` below plus a round trip, and a row that
 * no longer matches is on screen until the answer lands. That is a debounce, not
 * a filter that failed.
 *
 * ## The search mode is an argument of the request
 *
 * `list_clips` takes `query`, `mode`, `sort` and `limit` — see `clipboardIpc.listClips`.
 * It used to take only the query and read the mode off the settings store on the
 * Rust side, which made it invisible in the call and easy to forget: this effect
 * was keyed on the *query string* it sends, so switching mode changed nothing on
 * screen until the next keystroke (§1.1, "four search modes declared in the
 * schema and read by nothing", one layer up). Worse, because the chip's write is
 * optimistic, a refetch that beat the write got answered in the **old** mode and
 * no later event corrected it.
 *
 * Both halves are closed here: the mode travels *with* the request, and it is
 * read inside the effect (via `queryForBackend`) so it stays in the dependency
 * list below rather than hiding inside a value derived in the render body.
 */
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { Clip } from '@dibs/api';
import { onDibsEvent } from '../../ipc/events';
import { appInfo } from './appIpc';
import { listClips } from './clipboardIpc';
import type { ClipSort, SearchMode } from './search';
import { placementOf, reinsert, type Placement } from './undoDelete';
import * as measure from './measure';

/**
 * How many rows the panel is willing to hold in memory at once — the most a scroll
 * can page in, never what a keystroke asks for (that is [`PAGE`]).
 *
 * The virtualized list does not care — it draws a screenful either way. It bounds
 * the IPC payload, and now that the filtering happens in SQL that is *all* it
 * bounds: it truncates the answer rather than the matcher's input, so a query
 * with 6,000 hits over a 1,000,000-row history (§15.5.1) costs one page instead
 * of the whole table.
 */
export const MAX_FETCH = 5000;

/**
 * Rows asked for per keystroke, and added per step as the list is scrolled.
 *
 * Every keystroke used to ask for `MAX_FETCH`: with `clipboard.historySize`
 * unlimited by default that was 5,000 rows built, serialised and shipped per
 * keystroke, and the store's newest-first walk could only settle on a query that
 * matched a quarter of the history — the verifier measured a 3-character search at
 * 1.2 s and an empty list at 42 ms over a million clips (debug). At this page they are
 * 8.0 ms and 1.5 ms (`examples/depth_probe.rs`). Two hundred rows is nine screens of the 800px panel: more
 * than any glance, little enough that a keystroke costs what the screen needs. The
 * **All** view draws at most eight clips (`rows.ts` `MIXED_CAPS`), so it never asks
 * for a second page at all.
 *
 * A scroll asks for a longer prefix rather than the next slice: the order is
 * computed in Rust across merged sources, so only a prefix is stable to extend, and
 * the rows already on screen stay where they are.
 */
export const PAGE = 200;

/** Long enough to swallow a keystroke burst, short enough to feel absent. */
const DEBOUNCE_MS = 60;

export interface UseClips {
  readonly clips: readonly Clip[];
  /**
   * How many clips the history held when it was last asked for unfiltered — the
   * *M* in the footer's "N items of M".
   *
   * It has to be carried here because `clips` can no longer answer it: the backend
   * filters now, so a searching panel holds the matches and nothing else, and
   * `results.matchedCount === clips.length` by construction. The only page that is
   * also a census is an unfiltered one, so that is the page this is counted from —
   * which is the panel's first fetch, and every later one where the field is empty.
   *
   * **Until the page comes back full.** A page shorter than the limit holds the
   * whole history, so it is a census. A full one is not: the history may hold more,
   * and since `clipboard.historySize` defaults to unlimited the limit is `MAX_FETCH`,
   * so a history past 5,000 clips read as "5,000 items" — and every search over it
   * as "N items of 5,000", though the search ran over all of it in SQL. Then the
   * count is `app_info`'s `SELECT COUNT(*)`. (This used to argue against the store's
   * count: when the renderer filtered the page, matches were drawn from the page and
   * the page was the right denominator. The backend filters the whole store now.)
   *
   * `0` until the first unfiltered page lands, which is why the footer checks
   * `matchedCount < historyCount` rather than `!==`: an unknown total must draw no
   * ratio at all rather than a wrong one.
   */
  readonly historyCount: number;
  /**
   * About what the history occupies on disk — the sum of its clips' costs
   * (`store::cost`), from `app_info` after each unfiltered page: the number
   * `clipboard.maxTotalBytes` is enforced against, so the size the title row shows is
   * the size the budget acts on. `null` until it is known, or if the
   * read failed — and then no size is drawn, rather than a page's flavours passed off
   * as the history's.
   */
  readonly historyBytes: number | null;
  readonly loading: boolean;
  /** IPC failure text, shown rather than swallowed (spec §10). */
  readonly error: string | null;
  /** True while the debounce is holding a newer query than `clips` reflects. */
  readonly stale: boolean;
  /**
   * The clips shown filled the page they were asked for, so the store may hold
   * more that match. The footer says "200+ items" rather than a count it does not
   * have, and `aria-setsize` reads unknown.
   */
  readonly truncated: boolean;
  /**
   * Ask for the next page: the list calls this as its rendered window nears the
   * end. A no-op unless the last page was full, the next one is not already on its
   * way, and the cap (`clipboard.historySize`, else `MAX_FETCH`) is not reached.
   */
  readonly loadMore: () => void;
  readonly reload: () => void;
  readonly removeLocal: (id: string) => void;
  readonly replaceLocal: (clip: Clip) => void;
  /**
   * Put clips ⌘Z restored back where they were removed from, without refetching the list
   * (`DIBS-M55` criterion 11) — or refetch, when one of them was not removed from the list now
   * on screen (a different search, or a clear that emptied it), or when `count` says more came
   * back than the reply carries: a ⌘Z of more than a page answers with the count alone
   * (`store::trash::UNDO_PAGE`). See `undoDelete.reinsert`.
   */
  readonly restoreLocal: (restored: readonly Clip[], count?: number) => void;
}

/**
 * Removed ids remembered, for placements and for the double-removal guard. Bounded because
 * eviction reports through the same door and a long session evicts thousands; the oldest go
 * first, and a placement that has aged out only costs its undo a refetch.
 */
const REMEMBERED_REMOVALS = 500;

export function queryForBackend(_mode: SearchMode, query: string): string {
  // Every mode, now that Rust implements every mode.
  //
  // This returned `''` for everything but `exact` because the backend only understood a
  // substring `LIKE` — so fuzzy, regex and mixed fetched **5,000 unfiltered rows** and narrowed
  // them in the renderer, over the 4 KB preview. `store::search` now honours all four
  // (`clipboard.searchMode` was declared and read by nothing at all until then), matches up to
  // 128 KiB, and reports a malformed regex as an error rather than as zero results.
  //
  // Sending the query for every mode is what makes that real rather than true-in-tests: without
  // this line the whole search rewrite is invisible in the app.
  //
  // `_mode` is kept in the signature rather than deleted, and it is not vestigial: this function
  // is named in this module's own docs as *the* boundary — "one function to change" — and the
  // next mode that should not be sent to SQL (a future "search my notes too", say) has exactly
  // one place to say so. Removing the parameter would move that decision back out to the caller.
  return query;
}

export function useClips(query: string, mode: SearchMode, sort: ClipSort, historySize: number): UseClips {
  const [clips, setClips] = useState<readonly Clip[]>([]);
  const [historyCount, setHistoryCount] = useState(0);
  const [historyBytes, setHistoryBytes] = useState<number | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [stale, setStale] = useState(false);
  const [reloadToken, setReloadToken] = useState(0);
  // How many pages the current query has asked for, keyed so that a new query, mode, or order
  // starts again at one without an effect to reset it.
  const key = `${mode}\u0000${sort}\u0000${query}`;
  const [paging, setPaging] = useState({ key, pages: 1 });
  const pages = paging.key === key ? paging.pages : 1;
  /**
   * Copies that landed while this search was on screen — one row each added to what it asks for,
   * past the cap too.
   *
   * A copy goes on top of the list and pushes the last row it holds past `limit`, so the reload
   * it causes came back one row short at the bottom: a cursor on that row lost its clip and was
   * clamped onto the one above it, and ↵ pasted that. Short of the cap the list has usually asked
   * for the next page by then (it does as its window nears the end); at the cap it never will, so
   * a cursor scrolled to the 5,000th clip of a longer history always lost it. Asking for one more
   * row per arrival keeps every row the panel held. Keyed like `paging`, so a new search starts
   * at a page again.
   */
  const [arrivals, setArrivals] = useState({ key, count: 0 });
  const arrived = arrivals.key === key ? arrivals.count : 0;
  /** The search as of the last render, for the `clip:added` handler, which is subscribed once. */
  const keyRef = useRef(key);
  keyRef.current = key;
  // What the rows on screen were: for which query, at which limit, and whether
  // they filled it. `truncated` and `loadMore` read only a page that has landed.
  const [settled, setSettled] = useState<{ key: string; limit: number; full: boolean } | null>(
    null,
  );

  // Monotonic request id: an out-of-order IPC reply must never overwrite a
  // newer result, which is exactly what happens when you type fast.
  const latest = useRef(0);

  /**
   * The search the list on screen answers, as `mode` + query — the `view` a placement is
   * recorded under. Set when a page lands rather than when the field changes, because the
   * debounce means the two differ for 60 ms and the list is what a placement describes.
   */
  const listView = useRef('');
  /** The committed list, for computing a placement outside a state updater. */
  const clipsRef = useRef<readonly Clip[]>(clips);
  useEffect(() => {
    clipsRef.current = clips;
  });
  /** Where each removed clip sat; see `undoDelete.Placement`. Insertion-ordered, so bounded. */
  const placements = useRef(new Map<string, Placement | null>());
  const removals = useRef(0);

  const cap = historySize > 0 ? Math.min(historySize, MAX_FETCH) : MAX_FETCH;
  const limit = Math.min(cap, PAGE * pages) + arrived;
  const truncated = settled !== null && settled.key === key && settled.full;
  const more = truncated && settled.limit === limit && limit < cap;

  useEffect(() => {
    setStale(true);
    const timer = setTimeout(() => {
      // Built here, inside the effect, rather than in the render body. A derived
      // `backendQuery` in the dependency array is what hid the mode from this fetch:
      // every mode now sends the same string, so the key stopped changing when the
      // mode did and a Settings change reached the matcher but never the database.
      // Reading `mode` and `query` here keeps both in the dependency list below.
      const backendQuery = queryForBackend(mode, query);
      // Whether this page is a census as well as an answer. See `historyCount`.
      const unfiltered = backendQuery.trim() === '';
      const seq = ++latest.current;
      // `mode` travels with the query rather than being looked up on the other
      // side: the chip's write is optimistic, so the mode this fetch belongs to is
      // only reliably known *here*. See `clipboardIpc.listClips`.
      listClips(backendQuery, mode, sort, limit)
        .then((result) => {
          if (seq !== latest.current) return;
          listView.current = `${mode}\u0000${sort}\u0000${backendQuery}`;
          // A clip on a page that landed is live — copied again inside its window
          // (`trash::revive` brings back the same id), or put back by another route. Its
          // remembered removal is over, and keeping it would make the clip's next delete
          // look like a second report of the first: the row would go and the count would not.
          for (const clip of result) placements.current.delete(clip.id);
          setClips(result);
          setSettled({ key: `${mode}\u0000${sort}\u0000${query}`, limit, full: result.length >= limit });
          if (unfiltered) {
            setHistoryCount(result.length);
            const full = result.length >= limit;
            // A failed read keeps the page's count and draws no size; it is a
            // number on a footer, and the user can do nothing about it.
            appInfo()
              .then((info) => {
                if (seq !== latest.current) return;
                if (full) setHistoryCount(Math.max(result.length, info.clipCount));
                setHistoryBytes(info.totalBytes);
              })
              .catch(() => {});
          }
          setError(null);
        })
        .catch((err: unknown) => {
          if (seq !== latest.current) return;
          setError(err instanceof Error ? err.message : String(err));
        })
        .finally(() => {
          if (seq !== latest.current) return;
          setLoading(false);
          setStale(false);
        });
    }, DEBOUNCE_MS);

    return () => clearTimeout(timer);
  }, [limit, mode, query, reloadToken, sort]);

  // Measurement mode's paint marks (`measure.ts`): a layout effect, so the frame after it is this
  // commit's. On `settled` alone — a page landing — and not on `clips`, which a delete or an arrival
  // also changes without answering a query. Nothing unless the launch is being measured.
  useLayoutEffect(() => {
    if (settled) measure.listCommitted(settled.key, clips.length);
  }, [settled]);

  const reload = useCallback(() => setReloadToken((n) => n + 1), []);

  const loadMore = useCallback(() => {
    if (!more) return;
    setPaging({ key, pages: pages + 1 });
  }, [key, more, pages]);

  const removeLocal = useCallback((id: string) => {
    // **Once per removal, not once per report of it.** ⌥⌫ removes the row when
    // `delete_clip` answers, and Rust also emits `clip:removed` for the same id, so this
    // runs twice for one delete — and decremented the count twice, leaving the footer's
    // "of M" one low per delete. The second report is now recognised and only filters.
    const seen = placements.current.has(id);
    if (!seen) {
      removals.current += 1;
      placements.current.set(
        id,
        placementOf(clipsRef.current, id, listView.current, removals.current),
      );
      if (placements.current.size > REMEMBERED_REMOVALS) {
        const oldest = placements.current.keys().next().value;
        if (oldest !== undefined) placements.current.delete(oldest);
      }
    }
    setClips((prev) => prev.filter((c) => c.id !== id));
    // A deleted clip is one fewer in the history whether or not the current filter
    // was showing it, so this is unconditional — and floored, because the count can
    // be from a page that was truncated at `limit`.
    if (!seen) setHistoryCount((n) => Math.max(0, n - 1));
  }, []);

  const restoreLocal = useCallback(
    (restored: readonly Clip[], count: number = restored.length) => {
      if (count === 0) return;
      if (count > restored.length) {
        // More than a page came back: the first page, refetched, is what the list draws.
        reload();
        return;
      }
      const known = new Map<string, Placement>();
      for (const clip of restored) {
        const at = placements.current.get(clip.id);
        if (at) known.set(clip.id, at);
        // Forgotten either way: the clip is live again, and a later delete of it is a
        // new removal with a new place.
        placements.current.delete(clip.id);
      }
      setHistoryCount((n) => n + restored.length);
      const next = reinsert(clipsRef.current, restored, known, listView.current);
      if (next === null) {
        reload();
        return;
      }
      setClips(next);
    },
    [reload],
  );

  const replaceLocal = useCallback((clip: Clip) => {
    setClips((prev) => prev.map((c) => (c.id === clip.id ? clip : c)));
  }, []);

  // Backend pushes. A clip copied while the panel is open has to appear
  // without the user reopening it; a cleared history must not leave ghosts.
  useEffect(() => {
    let live = true;
    const offs: (() => void)[] = [];

    const track = (p: Promise<() => void>) =>
      void p.then((off) => {
        if (live) offs.push(off);
        else off();
      });

    track(
      onDibsEvent('clip:added', () => {
        setArrivals((prev) => {
          const current = keyRef.current;
          return { key: current, count: (prev.key === current ? prev.count : 0) + 1 };
        });
        reload();
      }),
    );
    track(onDibsEvent('clip:updated', (clip) => replaceLocal(clip)));
    track(onDibsEvent('clip:removed', ({ id }) => removeLocal(id)));
    // An import added clips, or its undo removed them: one reload, not a re-sort per clip.
    track(onDibsEvent('history:imported', () => reload()));
    track(
      onDibsEvent('history:cleared', () => {
        setClips([]);
        // The list is gone wholesale, so no remembered neighbour is on screen any more.
        placements.current.clear();
        // Nothing left to have matched *of*. A count left behind here would have the
        // footer reading "0 items of 40" over an empty history.
        setHistoryCount(0);
        setHistoryBytes(null);
      }),
    );

    return () => {
      live = false;
      for (const off of offs) off();
    };
  }, [reload, removeLocal, replaceLocal]);

  return {
    clips,
    historyCount,
    historyBytes,
    loading,
    error,
    stale,
    truncated,
    loadMore,
    reload,
    removeLocal,
    replaceLocal,
    restoreLocal,
  };
}
