/**
 * Apps mode's calls into the core.
 *
 * The launcher itself already exists in Rust (`src-tauri/src/actions/apps.rs`):
 * installed bundles are an `ActionSource` beside the ⌘K registry, and
 * `list_actions` merges the two into one ranked answer. This module is the wire
 * boundary for the *mode* — nothing here re-ranks, because `applies_to` is
 * arbitrary Rust that cannot cross IPC and the returned order is the answer.
 *
 * ## Show everything, then narrow it here
 *
 * Reported: *"the launcher panel should show all the applications and then when
 * you search it should filter them instead of showing nothing first."*
 *
 * Two commands, because there are two questions and they have different answers
 * for an empty filter.
 *
 * - **`list_actions`** is the ⌘K palette's. With no arguments it returns the
 *   registry catalogue — the verbs, deliberately *without* applications, so that
 *   `→` on a clip shows six verbs rather than six hundred bundles. That rule is
 *   right for that surface and is not touched here: `AppCatalog::candidates`
 *   still answers "nothing" for an empty filter (`apps.rs`, `fn candidates`).
 *   This module calls it for one thing only — the machine and window **commands**
 *   a typed query names (`commandsOnly`).
 * - **`list_apps`** is Apps mode's, and it is the one that answers an empty
 *   filter with everything (`ipc::commands::list_apps` → `AppCatalog::browse`,
 *   frecency descending then title). It is fetched **once per mode entry**, not
 *   once per keystroke.
 *
 * ## Why the narrowing is local
 *
 * Because the list is already here. A round trip per keystroke was forced only by
 * the old membership rule — applications did not *exist* client-side until a
 * filter produced them — and `browseApps` removes that reason. `filterApps` is a
 * pure function over a held array, so a keystroke costs no IPC, no debounce and
 * no out-of-order reply.
 *
 * The cost of that choice, stated plainly: this is **not** nucleo's fuzzy
 * matcher. Rust scores a subsequence match (`Pattern::new` with `AtomKind::Fuzzy`
 * in `ranking.rs`), which is why `MAX_DISCOVERED_ROWS` exists at all — its own
 * comment says "almost any two-letter filter fuzzy-matches most of them".
 * `filterApps` is deliberately tighter: exact, prefix, word-prefix, initials,
 * substring, word-by-word, and nothing else. A user narrowing a list they can see
 * wants the rows to go away in an order they can predict, and over-matching on
 * three letters is the complaint `rows.ts::looksLikeALaunch` documents from the
 * other side. Frecency order still comes from Rust and is preserved inside each
 * tier, so nothing here re-derives an ordering it cannot see.
 *
 * Measured, so the claim is not folklore: `ort` scores against "Shortcuts" (56),
 * "OrbStack" (74) and "AirPort Utility" (56) under the exact `Pattern::new`
 * configuration `ranking.rs` builds. It does **not** match "Microsoft Word" —
 * there is no `t` after the last `r` — so the "`ort` matched Microsoft Word"
 * example this comment used to give, and which `rows.ts:233-234` still gives, is
 * measurably false. The general point survives the example dying; the example is
 * corrected here and reported rather than edited in `rows.ts`, which is serialised.
 *
 * The third example used to be "OneDrive Updater" (53), and it was a *different* kind of
 * wrong worth recording: that bundle lives inside `OneDrive.app/Contents`, and `walk`
 * refuses to descend into a bundle on purpose ("that is how a launcher ends up offering
 * Simulator Trampoline"). nucleo really does score it 53; Dibs can never offer it. It
 * came from measuring a `find -maxdepth 3 -name '*.app'` catalogue rather than the one
 * `AppCatalog::discover` produces — the same mistake behind the bundle counts corrected
 * below.
 *
 * ### What "tighter" is allowed to cost, and what it is not
 *
 * Narrowing *within* what Rust would have matched is the trade. Losing a query
 * that worked yesterday is a regression, and the first version of this module did
 * exactly that: it tested the query as one literal string, so `vs code` — the
 * canonical way to reach Visual Studio Code — answered "No application matches".
 * nucleo splits a pattern on whitespace into independent atoms, and `ranking.rs`'s
 * own passing test `filter_words_are_matched_independently` pins it; so the space
 * has a tier of its own here (`matchTier` 5, `everyWordClaimsOne`), reached only
 * after the literal tiers have all missed.
 *
 * ## The one case the tiers cannot reach, and who answers it now
 *
 * An abbreviation of the *inside* of a word — `ps` for "Photoshop" — reaches no
 * tier here. No word begins with it, no run of initials spells it, and it is not a
 * substring of "Adobe Photoshop 2025" (the `p` and the `s` are not adjacent). That
 * much was always true and is still true: `filterApps` will never match it, and
 * `appsBrowse.test.tsx` pins the pure function's limit permanently.
 *
 * What changed is that the limit is no longer the *list's* limit. Rust can match it
 * — measured against the production configuration, `ps` scores 46 on "Adobe
 * Photoshop 2025", `ps2025` 144 and `ps 2025` 160 — and Rust is **already being
 * asked**, on the same keystroke, for the same query. `listRanked` below sends one
 * `list_actions` call per settled keystroke for the machine commands; that reply has
 * always carried up to `MAX_DISCOVERED_ROWS` ranked application rows for the same
 * filter and `commandsOnly` has always thrown them away. `appsOnly` on the reply
 * already in hand is the whole fallback: no second command, no new request shape, no
 * new debounce and no new sequence guard. It is the same move `commandsOnly` itself
 * is, in the other direction — "keeping what was already on the wire rather than a
 * new fetch" (`unified.test.tsx`).
 *
 * So there is still exactly one subsequence matcher in production, in Rust, and
 * `useLauncher` shows its answer only when the local tiers return nothing at all.
 *
 * ### What the fallback does not fix, said out loud
 *
 * **Bare `ps` still does not reach Photoshop on a real Mac.** The trigger is "the
 * local filter found nothing", and tier 4 is a plain substring: `/System/Applications`
 * ships Apps.app, Maps.app and Tips.app, all three of which contain the literal
 * `ps`. Measured on this machine, `filterApps(catalogue, 'ps')` returns those three,
 * so the local filter *did* find something, the fallback never fires, and Photoshop
 * stays absent. The queries it does recover are the longer ones a person types to
 * disambiguate — `ps2025`, `ps 2025` — which return nothing locally and everything
 * from Rust.
 *
 * **And "the local filter found nothing" is not by itself a quiet trigger.** This is
 * worth stating because the obvious intuition is wrong and was measured wrong: it is
 * tempting to assume that a query the six local tiers all miss must be too specific for
 * nucleo to spray on. It is not. Brute-forced over this machine's real catalogue of **139
 * bundles** — every two- and three-letter query, 18,252 of them, the local tiers
 * reimplemented faithfully and nucleo 0.5.0 run under the production configuration over
 * the three haystacks `best_match` searches:
 *
 * - 17,363 queries match **nothing** locally;
 * - of those, nucleo answers 7,077;
 * - 2,717 get exactly one row — the unambiguous wins, and the shape a real
 *   abbreviation has (`bx` → Bluetooth File Exchange, `bp` → Boot Camp Assistant);
 * - but 2,343 get **more than three**, and the worst (`api`) gets 86.
 *
 * A repeated or scattered letter run is a substring of nothing and a subsequence of
 * half the machine. The `app.`-prefixed id amplifies it — `best_match` searches the id
 * too, taking `ps` from 13 title matches to 75 — but it is not the cause: 1,856 of those
 * queries still exceed three rows with the id excluded.
 *
 * **139, and the enumeration rule matters more than the number.** It is what
 * `AppCatalog::discover` produces: the five default search paths, `.app` *directories*
 * carrying a `Contents/Info.plist`, depth ≤ `MAX_DEPTH` (3), **never descending into a
 * bundle**, de-duplicated by `slug`. The earlier figures in this file — 140, 142, 144 —
 * came from `find -maxdepth 3 -name '*.app'`, which descends into bundles and therefore
 * counted five helpers inside `OneDrive.app/Contents` that Dibs refuses by design. Any
 * absolute count here is a live property of one machine on one day (2026-10-07) and will
 * drift; the *conclusion* below does not depend on it, which is why it is stated
 * separately.
 *
 * So the thing that makes this safe is **`FALLBACK_ROWS`, not the trigger**. The trigger
 * decides *whether* to show Rust's answer, and its real virtue is narrower and still
 * sufficient: it fires only into an empty list, so the worst case is three unhelpful
 * rows where there were none, never a good list reordered under the cursor. Widening it
 * to "fewer than N local matches" for any N above zero gives up exactly that property,
 * which is why zero means zero.
 */
import type { ActionResult } from '@dibs/api';
import { invoke } from '../../ipc/client';
import { cachedAppIcon, rememberAppIcon } from './appIconCache';

// Re-exported so a row reads its icon from the same module it asks for one. The `Map`
// itself lives in a leaf module with no imports, because `testing.ts` has to be able to
// empty it and `testing.ts` is what `ipc/client` is mocked to — see `appIconCache.ts`.
export { cachedAppIcon } from './appIconCache';

/**
 * The subset of `ranking.rs`'s `RankedAction` this mode reads.
 *
 * Declared here rather than imported from `../actions/types`: that file's
 * `ActionDescriptor` has no `source`, which is the field that tells an
 * application row from a verb — stream G's file, and noted in the stream report
 * rather than edited. Every field below is pinned on the Rust side by
 * `a_descriptor_tells_the_panel_which_rows_are_applications`.
 */
export interface LauncherRow {
  readonly id: string;
  readonly title: string;
  readonly icon?: string | null;
  /** `'discovered'` for something found on this machine, `'registry'` for a verb. */
  readonly source?: string | null;
  /** Alternate names the fuzzy matcher also searched — 0 or 1 for an app. */
  readonly keywords?: readonly string[] | null;
}

/**
 * One machine-wide command — "Restart", "Screenshot Region", "Toggle Dark Mode".
 *
 * Reported: "the actions for the Application type are for the System as a whole, for e.g.
 * Restart, Screenshot etc.. should these not be from the primary window rather?"
 *
 * They should, and this is that route. The 28 system and window verbs are
 * `ActionKind::Global` — about the machine, not about anything selected — so they were
 * appearing in the `→` panel of *every* application, which is where they were noticed. A verb
 * about the whole Mac is not one of Safari's verbs; it is something you reach by naming it in
 * the main field, exactly like an application.
 */
export interface CommandEntry {
  readonly id: string;
  readonly title: string;
  /** A short glyph, straight from the verb's own `icon`. */
  readonly icon: string | null;
}

/** One row in Apps mode. */
export interface AppEntry {
  readonly id: string;
  readonly title: string;
  /** The bundle's other name, when it has one. Muted, beside the title. */
  readonly alias: string | null;
  /**
   * A window another application keeps for the user — Finder's AirDrop, Recents, Network, Computer
   * and iCloud Drive (`actions/apps.rs`' `WINDOW_ICON`). A System Settings pane of the same name
   * goes ahead of it (`settingsPanes/sections.ts`' `windowTier`). Optional: absent is an application.
   */
  readonly window?: boolean;
}

/**
 * Rows that came from this machine rather than from the compiled-in registry.
 *
 * `source` is what Rust says to filter on, not the `app.` id prefix and not the
 * `icon`: those are implementation details of today's only `ActionSource`, and
 * the next one (extensions, spec §9.1) would silently start showing up in Apps
 * mode if this matched on them.
 */
export function appsOnly(rows: readonly LauncherRow[]): AppEntry[] {
  return rows
    .filter((row) => row.source === 'discovered')
    .map((row) => ({
      id: row.id,
      title: row.title,
      alias: row.keywords?.find((word) => word.trim() !== '' && word !== row.title) ?? null,
      ...(row.icon === 'window' ? { window: true } : {}),
    }));
}

/**
 * Rows that came from the compiled-in registry rather than from this machine.
 *
 * The exact complement of `appsOnly`, on the same field and for the same reason — and note
 * what this means: `list_actions` has **always** returned these and the launcher has always
 * thrown them away. Surfacing them is not a new fetch, it is keeping what was already on the
 * wire.
 *
 * Filtered to the namespaces that make sense as a *row in the main list*: a machine verb
 * (`system.*`) or a window verb (`window.*`). Not the clip transforms — `case.upper` needs a
 * clip, so a row offering it with nothing selected would be a row that cannot run. Rust's
 * `supports` already refuses those, but a list is a promise about what pressing ↵ will do, and
 * the honest place to keep that promise is here rather than in a toast afterwards.
 */
export function commandsOnly(rows: readonly LauncherRow[]): CommandEntry[] {
  return rows
    .filter((row) => row.source === 'registry')
    .filter((row) => row.id.startsWith('system.') || row.id.startsWith('window.'))
    .map((row) => ({ id: row.id, title: row.title, icon: row.icon ?? null }));
}

/**
 * How many applications one browse asks for.
 *
 * Not a display cap and not a ranking cap — a bound on one IPC payload, set where
 * no real Mac reaches it. Measured at dispatch: a whole catalogue of this machine's size
 * serialises as `RankedAction` to 32.6 KiB, and `lib.rs`'s own comment says "~124"
 * bundles. The machine itself is 139 today, by the enumeration rule the module header
 * states — the "140" this comment used to give was that same count taken with a probe
 * that descends into bundles. 2,000 is therefore roughly fourteen times the measured
 * machine and still under half a megabyte.
 *
 * It is *disclosed* rather than silent, which is the only reason a number is
 * allowed here at all: the user asked for **all** of them, so a list that quietly
 * stopped would be the same defect as the empty one it replaced. `browseApps`
 * reports `truncated` when the answer comes back at exactly this length, and
 * `AppList` draws a row saying so. Rust's own default is 50 (`commands.rs`), which
 * is why the argument is always sent explicitly.
 */
export const BROWSE_LIMIT = 2000;

/** Every application Dibs found, plus whether the payload bound was reached. */
export interface AppCatalogue {
  /** Frecency descending, then title — Rust's order, not re-derived here. */
  readonly apps: readonly AppEntry[];
  /** The answer arrived at exactly `limit` rows, so there may be more. */
  readonly truncated: boolean;
}

/**
 * Every application, best-used first — the browse call, with no filter.
 *
 * `list_apps` rather than `list_actions`, and that is the whole point of the pair:
 * the palette's source answers an empty filter with nothing on purpose, and
 * routing Apps mode through it is what left ⌘3 blank on arrival.
 *
 * `appsOnly` still runs, on `source` rather than on the `app.` id prefix. Today
 * `list_apps` can only return discovered rows, so the filter removes nothing —
 * it is here because the next `ActionSource` (extensions, spec §9.1) would
 * otherwise start appearing in Apps mode silently. `truncated` is measured on the
 * **raw** reply, before that filter, because the bound Rust applied was on rows
 * and not on applications.
 */
export async function browseApps(limit: number = BROWSE_LIMIT): Promise<AppCatalogue> {
  const rows = (await invoke<LauncherRow[]>('list_apps', { filter: '', limit })) ?? [];
  return { apps: appsOnly(rows), truncated: rows.length >= limit };
}

/**
 * How many ranked application rows the fallback is allowed to append.
 *
 * Three, and the number is bounded from both ends. Below: the fallback only ever fires
 * into an empty list, so three rows is three more than the user had. Above: the noise
 * measurement, immediately following.
 *
 * It used to be argued from `MIXED_CAPS.apps` — 5 in ⌘1 (`rows.ts`) — on the grounds that
 * four or more could show rows in ⌘3 that the mixed list silently drops. That argument is
 * gone, because the fallback is now ⌘3's alone (`useLauncher`'s `appsAreTheWholeList`), so
 * there is no cross-mode asymmetry left for it to be about. Three survives on the other
 * reason, which was always the stronger one.
 *
 * This number is the load-bearing safety property of the whole fallback, which is not
 * where one would expect it to be, so it is spelled out. Measured over this machine's
 * real catalogue, 2,343 of the queries that match nothing locally match **more than
 * three** applications in nucleo, and one (`api`) matches 86 (see the module header). The
 * trigger does not screen that noise out; this cap is what bounds it. Rust will send up
 * to `MAX_DISCOVERED_ROWS` (12), and taking all twelve would re-create the complaint
 * `looksLikeALaunch` exists to fix — twelve strangers pasted into a list that said "no
 * match" a moment ago is not a fallback, it is a different list.
 *
 * The rows kept are a **prefix** of Rust's ranked order, never a re-sort: score ×
 * frecency is the only ordering these rows have and the webview cannot recompute it.
 * The residual failure mode that leaves is real and is not fixable here — on a catalogue
 * large enough, the row the user wants can rank below Rust's own twelve and never be
 * sent at all, and `list_actions` has no `limit` parameter to widen (`commands.rs`).
 */
export const FALLBACK_ROWS = 3;

/** One `list_actions` reply, split into the two halves the hub reads separately. */
export interface RankedAnswer {
  /** Machine and window verbs the query named — `commandsOnly`. */
  readonly commands: readonly CommandEntry[];
  /**
   * Applications Rust's fuzzy matcher found for the same query — `appsOnly`.
   *
   * Ranked, capped at `MAX_DISCOVERED_ROWS` by Rust, and **not** shown unless the
   * local tiers found nothing: these are the rows `commandsOnly` used to discard.
   * See the module header for why reading them is not a second round trip.
   */
  readonly apps: readonly AppEntry[];
}

/**
 * The ranked answer for `filter` — machine commands, and Rust's fuzzy app matches.
 *
 * Still a round trip per keystroke, and still debounced by `useLauncher`, because
 * unlike browsing applications the commands genuinely are membership-by-filter: the
 * registry catalogue is fetched whole by the ⌘K panel, but which of its verbs may be
 * *named in the main field* depends on the query and on `applies_to`, which cannot
 * cross IPC.
 *
 * It returns **both** halves of the one reply because the reply already contains
 * both. `ipc::commands::list_actions` with a filter ranks the registry and the
 * application catalogue together and answers with up to 12 `source: 'discovered'`
 * rows; this used to run `commandsOnly` and drop them on the floor. Reading them is
 * free, in the strict sense: same command, same single `{ filter }` argument, same
 * debounce, same sequence guard.
 *
 * The argument stays exactly `{ filter }` and must not grow. Sending a `query` as
 * well would build a query context whose typed text is an *argument* to
 * `kind: 'query'` actions — one more thing for this call to mean, for no row it would
 * add — and `appsBrowse.test.tsx` asserts the whole args object with `toEqual`, so a
 * `limit` would break the test that proves the transport.
 *
 * Empty filter, empty answer, and that is not the applications rule leaking back
 * in — it is `commandsOnly`'s own: a command is named, not browsed. You type
 * "resta" because you already know what you want, so an unfiltered list of 28
 * machine verbs above your pinned clips is noise nobody asked for.
 */
export async function listRanked(filter: string): Promise<RankedAnswer> {
  if (filter.trim() === '') return { commands: [], apps: [] };
  const rows = (await invoke<LauncherRow[]>('list_actions', { filter })) ?? [];
  return { commands: commandsOnly(rows), apps: appsOnly(rows) };
}

/** Letters-and-digits runs, so `Visual Studio Code` is three words and `Pages 2` is two. */
function words(text: string): readonly string[] {
  return text.split(/[^\p{L}\p{N}]+/u).filter((word) => word !== '');
}

/**
 * Does every word of `needles` name a different word of `haystack`?
 *
 * The tier that keeps the space working. A query word claims a name word by being
 * its start (`code` → `Code`), or claims a *run* of them by being their initials
 * (`vs` → `Visual Studio`) — which is the one case a per-word prefix cannot reach
 * and the one people actually type. Order does not matter, because nucleo's atoms
 * do not care either: `ranking.rs`'s `filter_words_are_matched_independently`
 * pins "pretty json" finding "Pretty-print JSON".
 *
 * Each name word is spent once. Without that, `code code` would match "Visual
 * Studio Code" by claiming its single `Code` twice, and a query that is *more*
 * specific would match *more* — the direction a narrowing list must never go.
 *
 * Greedy, first-fit, prefix before initials. Over the three-to-six words of an
 * application name there is no pathological case worth a real assignment
 * algorithm, and first-fit is the rule that can be explained to the person
 * reading the list.
 */
function everyWordClaimsOne(haystack: readonly string[], needles: readonly string[]): boolean {
  const spent = haystack.map(() => false);
  for (const needle of needles) {
    let claimed = false;
    for (let i = 0; i < haystack.length && !claimed; i += 1) {
      if (!spent[i] && haystack[i]!.startsWith(needle)) {
        spent[i] = true;
        claimed = true;
      }
    }
    // Initials of consecutive words, all still unspent: `vs` over `visual studio`.
    // One letter is excluded for the same reason tier 3 excludes it — a single
    // initial is a wildcard, and the prefix pass above has already had its chance.
    for (let i = 0; needle.length >= 2 && i + needle.length <= haystack.length && !claimed; i += 1) {
      const run = haystack.slice(i, i + needle.length);
      if (run.some((_unused, k) => spent[i + k])) continue;
      if (run.map((word) => word[0]).join('') === needle) {
        for (let k = 0; k < needle.length; k += 1) spent[i + k] = true;
        claimed = true;
      }
    }
    if (!claimed) return false;
  }
  return true;
}

/**
 * How well `haystack` answers `needle`, lower being better; `MISS` for not at all.
 *
 * Six tiers, each one a thing a person can be shown and agree with:
 *
 * 0. the whole name — `slack`
 * 1. the start of the name — `saf` for Safari
 * 2. the start of any word in it — `code` for Visual Studio Code
 * 3. its initials — `vsc` for Visual Studio Code, `am` for Activity Monitor
 * 4. anywhere inside it — `ar` for Safari
 * 5. every word of the query names a word of it — `vs code`, `monitor activity`
 *
 * Initials need two characters. One letter already reaches every application it
 * could plausibly mean through tiers 1 and 2, and `s` matching Sublime Text *by
 * initial* would put the generous tier first for exactly the queries where the
 * strict ones are enough.
 *
 * Tiers 0–4 test the query **whole**, spaces and all, so `activity mon` stays the
 * start of Activity Monitor (tier 1) rather than dropping to the word-by-word tier
 * — a contiguous match is the better one and keeps its place. Tier 5 is reached
 * only when the literal query matched nothing anywhere, which is why adding it
 * reorders nothing that already worked.
 */
const MISS = -1;
function matchTier(haystack: string, needle: string): number {
  const lower = haystack.toLowerCase();
  if (lower === needle) return 0;
  if (lower.startsWith(needle)) return 1;
  if (words(lower).some((word) => word.startsWith(needle))) return 2;
  if (needle.length >= 2) {
    const initials = words(lower)
      .map((word) => word[0] ?? '')
      .join('');
    if (initials.startsWith(needle)) return 3;
  }
  if (lower.includes(needle)) return 4;
  const typed = words(needle);
  if (typed.length >= 2 && everyWordClaimsOne(words(lower), typed)) return 5;
  return MISS;
}

/**
 * The applications a query is narrowing to, best first.
 *
 * Pure, synchronous and over an array already in memory: this is what a keystroke
 * costs now, and it is the reason there is no debounce on the typed path any more.
 *
 * Ordering is **tier first, then the order it was given**. That second half is the
 * load-bearing one, and it is why the sort is stable rather than clever: the input
 * is Rust's frecency order, so within a tier the application you actually open
 * leads, and a row can only ever move *up* as you type — it never reshuffles.
 * Sorting instead by a locally invented match score is the version of this that
 * makes the list jump under the cursor between one keystroke and the next.
 *
 * An empty query is the identity, which is the requirement: show all of them. A
 * query of nothing but spaces is the same thing, because `trim` runs first.
 */
export function filterApps(
  apps: readonly AppEntry[],
  query: string,
): readonly AppEntry[] {
  const needle = query.trim().toLowerCase();
  if (needle === '') return apps;

  const scored: { app: AppEntry; tier: number }[] = [];
  for (const app of apps) {
    const byTitle = matchTier(app.title, needle);
    // The alias is what the fuzzy matcher searched on the Rust side too — it is
    // `RankedAction.keywords`, narrowed to one by `appsOnly` — so a bundle whose
    // display name and real name differ ("Code" for Visual Studio Code) stays
    // findable by either.
    const byAlias = app.alias === null ? MISS : matchTier(app.alias, needle);
    const tier =
      byTitle === MISS ? byAlias : byAlias === MISS ? byTitle : Math.min(byTitle, byAlias);
    if (tier !== MISS) scored.push({ app, tier });
  }
  // `Array.prototype.sort` has been stable since ES2019, so equal tiers keep the
  // frecency order they arrived in.
  scored.sort((a, b) => a.tier - b.tier);
  return scored.map((entry) => entry.app);
}

/**
 * Run a machine command — `system.restart`, `window.left`.
 *
 * `run_action` with no noun: these are `ActionKind::Global`, so the context needs nothing, and
 * `run_action` grants `Shell` scoped to the `system.` namespace for the seven that spawn a
 * helper (`ipc::commands::run_action`).
 */
export function runCommand(id: string): Promise<ActionResult> {
  return invoke<ActionResult>('run_action', { id, clipId: null, appId: null, query: '' });
}

/**
 * The application's own icon as a `data:image/png;base64,…` URL, or `null`.
 *
 * Asked for *after* the row has painted, one row at a time, and never as part of the list
 * payload. That is still the right shape now the list is a browse of everything: an icon
 * riding along would be ~7 KB × every installed bundle on every open, where asking per row
 * is ~7 KB × the rows `VirtualList` actually mounted.
 *
 * ## The cache, and why it is here rather than in the component
 *
 * It used to say "`ranking::MAX_DISCOVERED_ROWS` means at most twelve are ever visible",
 * and that sentence died with the show-all list. Apps mode now mounts a viewport's worth —
 * about 29 rows — out of a list of 140, and `VirtualList` **unmounts** a row that scrolls
 * out of the window. `AppIcon`'s fetch is keyed on the application id, so scrolling a long
 * list down and back used to re-ask Rust for every row twice: Rust answers from
 * `appicon::IconCache` so nothing is re-rasterised, but it is still hundreds of IPC round
 * trips, and `setSrc(null)` on each remount flashed the real icon back to the outline glyph.
 *
 * One `Map` fixes both, and it belongs at this boundary rather than inside `AppList`:
 * `appIcon` is the thing that knows a reply is immutable for the life of the process, and a
 * cache in the component would be one cache per component — `UnifiedList` draws the same
 * rows through `AppRowBody`. The table itself is in `appIconCache.ts`, which has no imports
 * at all, for a reason that module states.
 *
 * A thrown call is cached as `null` too. The three reasons it throws — no `get_app_icon` in
 * this build, the launcher switched off, an id the catalogue has dropped — are all
 * *persistent* for the rows on screen, and retrying each of them on every scroll is the
 * traffic this cache exists to stop. The cost is that a genuinely transient failure shows
 * the drawn glyph until the next launch, which for a decoration is the right way round.
 *
 * The **id**, never a path. `AppCatalog::noun` is the only route from an id to a path, and
 * keeping that boundary is why `app.trash` can only ever be pointed at a bundle the
 * launcher itself found. A `path` argument would turn this into an arbitrary-file read.
 *
 * `null` covers all four of "this bundle has no readable icon", "the id is not in the
 * catalogue any more", "the launcher is switched off" and "this build has no
 * `get_app_icon`" — and the row draws the same thing for all four, which is its own glyph.
 * The shape is `clipImage`'s, for the same reason: an icon that threw would take the list
 * down over a picture.
 *
 * The `data:image/` check is `thumbnailSrc`'s, and it is a guard rather than a formality:
 * the value reaches an `<img src>`, so anything else — a path, an `https:` URL assembled
 * from a bundle's own metadata — would let a row make a network request.
 */
export async function appIcon(id: string): Promise<string | null> {
  const held = cachedAppIcon(id);
  if (held !== undefined) return held;
  try {
    const url = await invoke<string | null>('get_app_icon', { id });
    const icon = typeof url === 'string' && url.startsWith('data:image/') ? url : null;
    rememberAppIcon(id, icon);
    return icon;
  } catch (err) {
    console.debug('[launcher] get_app_icon unavailable', err);
    rememberAppIcon(id, null);
    return null;
  }
}

/**
 * Launch one.
 *
 * Rust spawns it — the webview never gets `Shell`, and the grant lives on the
 * source rather than on the context precisely so that permitting a launch does
 * not also hand `Shell` to the next registry action that declares it.
 *
 * A launch answers `{ type: 'close' }`, which is why the caller hides the
 * window: leaving the hub floating over the application it just started is the
 * one outcome nobody wants.
 */
export function launchApp(id: string): Promise<ActionResult> {
  return invoke<ActionResult>('run_action', { id, clipId: null, query: '' });
}
