/**
 * Apps mode's data: every application, narrowed by what is typed.
 *
 * Reported: *"the launcher panel should show all the applications and then when you
 * search it should filter them instead of showing nothing first."*
 *
 * That sentence moves the work. This hook used to be shaped like `useClips` —
 * debounced and sequence-guarded, because *membership* depended on the filter and
 * every keystroke was therefore a ranking pass in Rust. It is now two different
 * things glued together, and the split is the design:
 *
 * - **The applications are fetched once**, with no filter, and narrowed locally by
 *   `filterApps`. No debounce, no sequence guard, no round trip per keystroke — there
 *   is nothing to race, because the answer never arrives late. "Once" means once per
 *   `enabled` transition, which is coarser than once per mode switch: ⌘1 and ⌘3 both
 *   show application rows, so moving between those two does not refetch. That is the
 *   behaviour you want — the list does not blink on a scope change — and it is the
 *   reason `list_apps` carries the staleness check in Rust rather than relying on this
 *   effect running often (`ipc::commands::list_apps`).
 * - **The commands are still fetched per keystroke**, debounced and
 *   sequence-guarded exactly as before, because `commandsOnly` genuinely is
 *   membership-by-filter (see `launcherIpc`).
 *
 * ## The one query the local filter cannot answer
 *
 * `filterApps` has six literal tiers and none of them reaches an abbreviation of the
 * inside of a word — `ps` for "Photoshop". Rust's nucleo does (measured: `ps2025`
 * scores 144 on "Adobe Photoshop 2025"), and the key fact is that **Rust is already
 * being asked**: the commands call above sends the same query on the same keystroke
 * and its reply has always carried the ranked application rows too, which
 * `commandsOnly` discarded. `listRanked` keeps them.
 *
 * So the sentence above survives intact. There is still no second call, no second
 * debounce and no second sequence guard, because the fallback rides the commands'
 * call: the only thing that is new is *when the rows are shown*, which is "when the
 * local filter found nothing and the reply in hand answers this very query". Keeping
 * "when to call" and "when to show" separate is what makes that true — see
 * `wantsFallback` and the `apps` memo.
 *
 * It does **not** make bare `ps` work on a real Mac: Apps, Maps and Tips all contain
 * that substring, so the local filter answers it and the fallback never fires.
 * `launcherIpc`'s header states that limit in full, with the measurement.
 *
 * And it is **⌘3's fallback only**, not ⌘1's. Both modes pass `enabled` and share this
 * hook, so the third argument is what tells them apart: see `appsAreTheWholeList`.
 *
 * ## The cold open, which show-all made visible
 *
 * `AppCatalog::new` does no I/O and the first walk runs on its own thread —
 * `lib.rs`'s comment measures it at about 60 ms for ~124 bundles — so `browse()`
 * answers *empty* for the first moments of the process. That used to be invisible,
 * and `lib.rs` even says why: "Until it finishes the palette simply offers no
 * applications, which is the same thing it offers on an empty filter anyway." The
 * clause stops being true the instant an empty filter is meant to return
 * everything, and an empty Launcher one keystroke after launch reads as "Dibs
 * cannot see my applications".
 *
 * So an empty answer to an empty filter is treated as *not settled yet* and asked
 * again, a bounded number of times, while `loading` stays true. A machine with the
 * launcher switched off (`launcher.enabled`) genuinely has none, which is why the
 * retries are finite and the end state is a real answer rather than a spinner.
 *
 * ## The settings the list is about
 *
 * Fetching once per mode entry buys the keystroke path and sells something the old
 * shape had for free: a per-keystroke fetch self-healed a settings change within one
 * keystroke. Two preferences invalidate this list, and Rust acts on both the instant
 * they are written — `AppCatalog::set_enabled(false)` empties the snapshot outright and
 * `set_search_paths` marks it stale. Holding the old rows across either is not merely
 * out of date: `AppCatalog::noun` stops resolving their ids, so ↵ on a row that is still
 * on screen fails with "no application with id". Switching the launcher *on* is the same
 * bug the other way up — ⌘3 keeps saying there are none.
 *
 * So `settings:changed` for those two keys refetches, and for no other key: every write
 * emits that event, and a walk of /Applications behind the text-size dial is the version
 * of this fix that is worse than the bug.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { onDibsEvent } from '../../ipc/events';
import {
  browseApps,
  filterApps,
  listRanked,
  FALLBACK_ROWS,
  type AppEntry,
  type CommandEntry,
} from './launcherIpc';

/** Same as `useClips`: long enough to swallow a burst, short enough to feel absent. */
const DEBOUNCE_MS = 60;

/**
 * How long to wait before asking again, when an empty filter answered empty.
 *
 * Three retries over 850 ms, back to front of the measured 60 ms walk with room for
 * a cold disk cache. Finite because "no applications" is a legitimate answer — the
 * launcher can be switched off — and a list that said "finding your applications"
 * forever would be lying about a settled state.
 */
const CATALOGUE_RETRY_MS: readonly number[] = [100, 250, 500];

/** One shared empty list, so "no answer yet" is a stable identity. */
const NO_APPS: readonly AppEntry[] = [];

/**
 * Rust's ranked application rows, **tagged with the query they answer**.
 *
 * The tag is the whole point and it is a structural requirement rather than a
 * nicety (DIBS-M51 criterion 5): a bare array of rows cannot tell a list answering
 * the current query from one answering the previous one, so the only safe thing to
 * do with an untagged reply is show it, which is the bug. Carried as one piece of
 * state rather than two so the query and its rows can never be set apart — two
 * `useState` calls would have a render between them in which they disagree.
 *
 * This is belt *and* braces with the `latest` sequence guard below, deliberately.
 * The guard drops a reply that lost a race; the tag additionally covers the window
 * between a keystroke and its debounce expiring, when `ranked` legitimately holds a
 * settled answer to the *previous* query and no request is in flight at all. Only
 * the tag can tell that state from a settled answer to this one.
 */
interface RankedApps {
  readonly query: string;
  readonly apps: readonly AppEntry[];
}

/** No query has been asked yet. `''` can never equal a non-empty query, which is the point. */
const NO_RANKED: RankedApps = { query: '', apps: NO_APPS };

/**
 * The preferences that change what is installed, as far as Dibs can see.
 *
 * A list rather than a `startsWith('launcher.')` test, because the namespace holds
 * more than these two — a chord, for one — and a refetch per unrelated launcher
 * preference is the cheap version of this that walks the disk for nothing.
 */
const CATALOGUE_SETTINGS: readonly string[] = ['launcher.enabled', 'launcher.searchPaths'];

export interface UseLauncher {
  /**
   * Every application, or the ones the query names. Rust's frecency order within tier.
   *
   * One exception, and it is the fallback: in a caller for which applications are the
   * whole list, when the local tiers match **nothing** for a non-empty query, these are
   * instead up to `FALLBACK_ROWS` rows from Rust's fuzzy ranking of the same query, in
   * Rust's rank order. Always one or the other, never a mixture — see the `apps` memo for
   * why that makes the append rule trivial. In the mixed list there is no exception: these
   * are exactly `filterApps`'s rows.
   */
  readonly apps: readonly AppEntry[];
  /**
   * Machine and window commands matching the query — "Restart", "Screenshot Region".
   *
   * Still a separate ranked call, and no longer sharing one with the applications:
   * the two have different cadences now, so merging them would force the browse
   * list back onto the keystroke path to keep one round trip.
   */
  readonly commands: readonly CommandEntry[];
  /** The browse hit `BROWSE_LIMIT`, so `AppList` has to say the list is partial. */
  readonly truncated: boolean;
  /**
   * No settled answer yet — so `AppList` must not claim an absence.
   *
   * Two causes now, and they are the same claim: the catalogue's first walk has not
   * landed (the cold open), **or** the local filter missed and Rust's ranked answer for
   * this query is still in flight. Both mean "the list does not know yet", which is
   * precisely what `loading` has always meant and what `AppList` already draws — it
   * checks `loading` before the query, so a non-empty query in this state says
   * "Finding your applications…" rather than "No application matches".
   */
  readonly loading: boolean;
  /**
   * The backend's real message, never a generic one (§10).
   *
   * The **catalogue's** failure, specifically — `list_apps`. A `list_actions`
   * failure is not reported here, and that is a decision rather than an oversight:
   * it would put a message about verbs under a heading about applications, in a
   * list that is working. The same broken command is already reported in the
   * backend's own words by the ⌘K panel, which is the surface it belongs to
   * (`ClipboardSurface.test.tsx`, "opens and stays usable when the action registry
   * command is missing").
   */
  readonly error: string | null;
  /**
   * Ask for the commands again, for the same text: a command that ran and stayed in the list may
   * now be called something else — Keep Awake is "Stop Keeping Awake" while it holds (re-check
   * #11), and a row that keeps the old name is a row that says the opposite of what ↵ does.
   */
  readonly refreshCommands: () => void;
}

/**
 * Does this caller draw applications and *only* applications?
 *
 * The third argument exists because `enabled` is too coarse for the fallback and only for
 * the fallback. ⌘1 and ⌘3 both draw application rows, so both pass `enabled`; but in ⌘3 the
 * applications *are* the list, and in ⌘1 they are one section of five beside the clips.
 *
 * That difference is the whole safety argument. Showing Rust's fuzzy answer when the local
 * tiers found nothing replaces an **empty** list, which is why no row the user chose can be
 * displaced — but in the mixed list the empty thing it replaces is a whole section inside a
 * list that is not empty at all, so a clipboard search matching no application by name grows
 * an Applications section out of nowhere. Measured over this machine's 139-bundle catalogue,
 * 17,363 of the 18,252 two- and three-letter queries match nothing locally and nucleo answers
 * 7,077 of them, so that is the common case and not an edge. And when the query matches no
 * clip either, that section is the only one, the mixed cursor is at row 0, and ↵ launches an
 * application nobody named.
 *
 * So the fallback is the dedicated list's, and `unified.test.tsx` pins its absence from the
 * mixed one. Everything else this hook does is identical in both modes.
 */
export function useLauncher(
  query: string,
  enabled: boolean,
  appsAreTheWholeList: boolean,
): UseLauncher {
  /** `null` until the first answer — distinct from `[]`, which is an answer. */
  const [catalogue, setCatalogue] = useState<readonly AppEntry[] | null>(null);
  const [truncated, setTruncated] = useState(false);
  const [settling, setSettling] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [commands, setCommands] = useState<readonly CommandEntry[]>([]);
  /** The other half of the same reply — see `RankedApps` and the `apps` memo below. */
  const [ranked, setRanked] = useState<RankedApps>(NO_RANKED);
  /** Bumped when a setting invalidates the catalogue, which re-runs the fetch below. */
  const [invalidated, setInvalidated] = useState(0);

  const latest = useRef(0);
  /** Bumped by `refreshCommands`, so the ranked call below runs again for the same query. */
  const [commandsAsked, setCommandsAsked] = useState(0);
  const refreshCommands = useCallback(() => setCommandsAsked((n) => n + 1), []);

  // ── The two settings that change what is installed ──────────────────────
  useEffect(() => {
    let live = true;
    let unlisten: (() => void) | undefined;

    // Subscribed whether or not a mode showing applications is on screen: the write can
    // land while the user is in Settings, and all this does then is move a counter the
    // fetch below reads when it next runs.
    void onDibsEvent('settings:changed', ({ key }) => {
      if (CATALOGUE_SETTINGS.includes(key)) setInvalidated((n) => n + 1);
    }).then((off) => {
      if (live) unlisten = off;
      else off();
    });

    return () => {
      live = false;
      unlisten?.();
    };
  }, []);

  // ── The applications: one fetch per arrival in a mode that shows them ───
  useEffect(() => {
    // Nothing is asked of Rust until such a mode is on screen: mounting the hub must
    // not cost a walk of /Applications nobody can see.
    if (!enabled) return;

    let live = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let attempt = 0;

    // Deliberately *not* `setCatalogue(null)`. Arriving back shows the list it had,
    // immediately, and the refetch replaces it — a mode that blanked itself on every
    // visit to notice a newly installed app would trade the common case for the rare
    // one.
    setSettling(true);

    const ask = (): void => {
      void browseApps()
        .then((found) => {
          if (!live) return;
          setError(null);
          // Empty is ambiguous until the retries run out — see the header. Ask again
          // rather than announce it, and **hold** whatever list is already on screen
          // while doing so: publishing the empty answer first would blank a perfectly
          // good list for 100 ms on an arrival that merely caught a refresh mid-walk.
          // The first fetch has nothing to hold, so `catalogue` stays `null` and
          // `loading` stays true, which is the "finding your applications" state.
          if (found.apps.length === 0 && attempt < CATALOGUE_RETRY_MS.length) {
            timer = setTimeout(ask, CATALOGUE_RETRY_MS[attempt++]);
            return;
          }
          setCatalogue(found.apps);
          setTruncated(found.truncated);
          setSettling(false);
        })
        .catch((err: unknown) => {
          if (!live) return;
          // §10: the backend's own words. "No applications" and "this build has no
          // launcher" look identical otherwise, and only one of them is the user's
          // to fix.
          setError(err instanceof Error ? err.message : String(err));
          setCatalogue([]);
          setSettling(false);
        });
    };
    ask();

    return () => {
      live = false;
      if (timer !== undefined) clearTimeout(timer);
    };
    // `invalidated` is the settings bump. Deliberately in the same effect as `enabled`
    // rather than a second fetch: a change arriving while a cold-open retry ladder is
    // still running has to *replace* that ladder, and two effects racing to set the same
    // state is how the stale answer wins.
  }, [enabled, invalidated]);

  // ── One ranked call per settled keystroke: the commands, and the fallback ──
  //
  // Unchanged in shape, cadence and cost. What changed is that the reply's
  // *application* half is now kept instead of discarded (`listRanked`), which is why
  // the fallback below adds no round trip, no second debounce and no second race:
  // there is one call, and it was already being made.
  useEffect(() => {
    if (!enabled) return;

    if (query.trim() === '') {
      // Not a request that returns nothing — no request at all. Also cancels any
      // in-flight one, so deleting the query cannot be overtaken by its own
      // earlier reply.
      latest.current += 1;
      setCommands([]);
      setRanked(NO_RANKED);
      return;
    }

    const timer = setTimeout(() => {
      const seq = ++latest.current;
      void listRanked(query)
        .then((found) => {
          if (seq !== latest.current) return;
          setCommands(found.commands);
          setRanked({ query, apps: found.apps });
        })
        .catch((err: unknown) => {
          if (seq !== latest.current) return;
          setCommands([]);
          // Tagged with the query even on failure, and that is load-bearing: an
          // untagged failure would leave the fallback *pending* forever, so a build
          // with no `list_actions` would sit on "Finding your applications…" instead
          // of saying nothing matched. A broken command is a settled answer of none.
          setRanked({ query, apps: NO_APPS });
          console.debug('[launcher] list_actions unavailable', err);
        });
    }, DEBOUNCE_MS);

    return () => clearTimeout(timer);
  }, [enabled, query, commandsAsked]);

  // Memoised on the two things that produce it, so the mixed list's `buildSections`
  // and the keymap's `launcher.apps` dependency do not see a new array every render.
  // `NO_APPS` rather than a fresh `[]`: an inline literal would be a new identity on
  // every render before the first answer lands, which defeats the memo exactly when
  // the surface is busiest.
  const local = useMemo(() => filterApps(catalogue ?? NO_APPS, query), [catalogue, query]);

  /**
   * Is this a query only Rust can answer, in a list where answering it is safe?
   *
   * All five clauses are necessary.
   *
   * **This list is the applications** (`appsAreTheWholeList`) — see the parameter's own
   * comment. In the mixed list the fallback would invent a section rather than fill an
   * empty one.
   *
   * **A mode that draws them is on screen** (`enabled`). Without this term the flag can
   * latch: the two effects above return early when `enabled` is false, so leaving ⌘3 for
   * ⌘2 with a non-matching query held would leave `catalogue` non-null, `local` empty and
   * `ranked` tagged with the previous query — and `loading` therefore true, with nothing
   * running that could ever make it false again. `loading` must not be a state the hook
   * can enter and never leave, and the comment below says so, so this is the term that
   * makes that sentence true rather than aspirational.
   *
   * A **settled catalogue** (`!== null`), because before the first browse lands "nothing
   * matched" is not yet a fact and the cold-open retry ladder owns that state. A
   * **non-empty query**, because an empty one is the show-everything case and an empty
   * catalogue is `AppsEmpty`'s business. And **zero local rows**, which is the trigger.
   *
   * Zero, and the honest reason is not the flattering one. It is *not* that a query the
   * local tiers all miss is too specific for nucleo to spray on — measured over this
   * machine's real catalogue, 2,343 of the local-zero two- and three-letter queries match
   * more than three applications and the worst (`api`) matches 86 (`launcherIpc`'s header
   * has the full table and the enumeration rule). The noise is bounded by `FALLBACK_ROWS`,
   * not by this test. What zero buys is the property that *this* test is the only one that
   * can buy: the fallback can only ever replace an **empty** list, so no row the local
   * filter chose is ever displaced, reordered or pushed off the bottom. At "fewer than N"
   * for any N above zero that stops being true, and the list starts moving under the
   * cursor for queries that were already answered correctly.
   */
  const wantsFallback =
    appsAreTheWholeList &&
    enabled &&
    catalogue !== null &&
    query.trim() !== '' &&
    local.length === 0;

  /**
   * The rows Rust found, but only for *this* query.
   *
   * Three properties, in the order they matter:
   *
   * 1. **The fast path is byte-identical.** When `local` is non-empty this returns the
   *    very same array `filterApps` produced, with the same identity, and nothing on the
   *    ranked path is consulted at all. A query the local filter answers costs exactly
   *    what it cost before: no IPC attributable to the list, no extra render.
   * 2. **A stale reply can never be drawn.** `ranked.query !== query` hides the rows
   *    outright rather than reordering them (DIBS-M51 criterion 5). This is a *second*
   *    gate behind the `latest` sequence guard, and it catches what the guard cannot:
   *    the debounce window, in which `ranked` holds a perfectly valid settled answer to
   *    the query the user has just stopped typing.
   * 3. **Appended, never interleaved.** DIBS-M51 criterion 4 requires a late row to land
   *    after the rows already drawn for that query rather than at the flat index its
   *    score earns. Here that is free and exact: the fallback only fires when nothing was
   *    drawn, so there is nothing to interleave with and no ordering decision to get
   *    wrong. The rows keep Rust's rank order, which is the only order they have.
   */
  const apps = useMemo(() => {
    if (!wantsFallback || ranked.query !== query) return local;
    return ranked.apps.slice(0, FALLBACK_ROWS);
  }, [local, wantsFallback, ranked, query]);

  /**
   * The honest window: the local filter has missed and Rust has not answered yet.
   *
   * Folded into `loading` rather than reported as a new field, which is both smaller and
   * more correct. `AppList` already checks `loading` **before** the query and already
   * has the right copy for it — "Finding your applications…", never "No application
   * matches" — and `appsBrowse.test.tsx` already pins that precedence for a non-empty
   * query. Without this, typing `ps2025` would draw "No application matches “ps2025”"
   * and then replace it with Photoshop ~60 ms later: a false absence, and the exact
   * "the list moved under my finger" defect DIBS-M51 exists to prevent.
   *
   * It is also why the error path above tags its reply. `loading` must not be a state
   * the hook can enter and never leave.
   */
  const fallbackPending = wantsFallback && ranked.query !== query;

  return {
    apps,
    commands,
    truncated,
    loading: catalogue === null || settling || fallbackPending,
    error,
    refreshCommands,
  };
}
