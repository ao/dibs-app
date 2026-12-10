/**
 * Apps mode's list — "i want to be able to use it as a launcher as well".
 *
 * The rows are the hub's own rows (`VirtualList`, `dibs-row`, 44px), not a second
 * list widget, because the point of collapsing the surfaces was that this stop
 * looking like a different app. It also keeps the keyboard honest: `VirtualList`
 * has no keymap of its own — the design system's `List` listens on the document
 * — so the hub's single keymap still owns ↑, ↓ and ↵ in this mode.
 *
 * Frecency order is Rust's (`actions/apps.rs`, `actions/ranking.rs`) and nothing
 * here reorders what arrives. What *is* local is the narrowing — `launcherIpc`'s
 * `filterApps` — because the whole list is in memory now and a keystroke over an
 * array in memory should not be an IPC round trip. The order inside each match tier
 * is still exactly the order Rust gave.
 */
import { useEffect, useState } from 'react';
import { ScopeEmptyLine } from './FieldRows';
import { appIcon, cachedAppIcon, BROWSE_LIMIT, type AppEntry } from './launcherIpc';
import { VirtualList } from './VirtualList';

export interface AppListProps {
  readonly apps: readonly AppEntry[];
  readonly selectedIndex: number;
  readonly rowHeight: number;
  readonly query: string;
  readonly loading: boolean;
  readonly error: string | null;
  /**
   * The browse hit `BROWSE_LIMIT`, so this list is a prefix of what is installed.
   *
   * Optional and `false` by default, because it is a claim: a caller that does not
   * know whether it has everything must not be able to assert that it does by
   * omitting a prop. The row it draws is the whole reason a bound is allowed to
   * exist — the user asked for *all* the applications (`launcherIpc::BROWSE_LIMIT`).
   */
  readonly truncated?: boolean;
  readonly onSelect: (index: number) => void;
  readonly onActivate: (index: number) => void;
  /**
   * In the hub: drop the Apps chip and search everything for the query. With it, an empty match
   * says "Nothing in Apps for 'x' — search everything (⌘1)" (`prefix.ts`, G8).
   */
  readonly onWiden?: () => void;
}

export function AppList({
  apps,
  selectedIndex,
  rowHeight,
  query,
  loading,
  error,
  truncated = false,
  onSelect,
  onActivate,
  onWiden,
}: AppListProps) {
  if (apps.length === 0) {
    return <AppsEmpty error={error} loading={loading} query={query} onWiden={onWiden} />;
  }

  return (
    <>
      <VirtualList
        count={apps.length}
        rowHeight={rowHeight}
        selectedIndex={selectedIndex}
        getKey={(i) => apps[i]?.id ?? String(i)}
        renderRow={(i) => {
          const app = apps[i];
          return app ? <AppRow app={app} /> : null;
        }}
        onSelect={onSelect}
        onActivate={onActivate}
        ariaLabel="Applications"
      />
      {truncated && <TruncationNotice />}
    </>
  );
}

/**
 * The list is a prefix, said out loud.
 *
 * Outside the `VirtualList` rather than as its last row, and that is the point:
 * inside, it would be a `role="option"` the arrows could land on and ↵ could try to
 * launch. A list is a promise about what pressing ↵ does, and a row that is really a
 * footnote breaks it. `aria-live` is wrong too — nothing is updating — so this is an
 * ordinary note that happens to sit under a listbox.
 *
 * Unreachable on any Mac measured so far (139 bundles against a bound of 2,000 — see
 * `launcherIpc`'s header for how that count is taken, and why the "140" this once said
 * was five bundles too generous) and
 * written anyway, because the alternative to writing it is the silent cap the user
 * complained about in its other form.
 *
 * It said "Type to reach the rest" first, and that was worse than saying nothing:
 * `browseApps` runs once per mode entry and `filterApps` narrows the array it returned,
 * so typing cannot reach past the bound — measured, nine characters produce zero further
 * `list_apps` calls. A silent cap is a defect the user has to discover; an instruction
 * that does nothing is one they *act on*. So the second sentence now says what the
 * narrowing actually is, which is also the honest answer to "why is my app missing".
 */
function TruncationNotice() {
  return (
    <p className="dibs-hub-meta dibs-hub-apptruncated">
      Showing the first {BROWSE_LIMIT.toLocaleString()} applications Dibs found. Typing
      narrows these; it does not look past them.
    </p>
  );
}

/**
 * An application row's contents.
 *
 * Exported because `UnifiedList` draws the same row inside the mixed ⌘1 list. Sharing the
 * body rather than reimplementing it is what makes an application look identical whichever
 * list it appears in — two implementations would drift the first time one of them gained a
 * badge.
 */
export function AppRowBody({ app }: { app: AppEntry }) {
  return <AppRow app={app} />;
}

function AppRow({ app }: { app: AppEntry }) {
  return (
    <div className="dibs-hub-approw">
      {/* `dibs-row-kind` is the one leading slot (`--dibs-icon`), so this mark occupies
          exactly the width a clip's kind glyph, a note's page and the calculator's
          `=` occupy — the title column cannot jog as the kinds of row change. The
          drawn size is the slot's business too, which is why nothing here carries a
          `width`: see `.dibs-row-kind > .dibs-hub-appicon` in `clipboard.css`, which is also
          what keeps the glyph and the real icon in one box. */}
      <span className="dibs-row-kind" aria-hidden>
        <AppIcon app={app} />
      </span>
      <span className="dibs-hub-apptitle">{app.title}</span>
      {app.alias !== null && <span className="dibs-hub-appalias">{app.alias}</span>}
      <span className="dibs-hub-appkind">Application</span>
    </div>
  );
}

/**
 * The application's real icon, once it arrives; a drawn one until then.
 *
 * "the applications in the list of launcher items should show their icons". The glyph
 * below used to be the whole answer, and its comment said why: a row has to paint before
 * any asset loads, and `list_actions` carries an icon *name* (`"app"`) rather than an
 * image, so reading several hundred `.icns` files to draw ten rows was not a trade this
 * mode could make. Both halves of that are still true, and the browse list made the
 * second one *stronger* rather than weaker: the list is now every installed bundle, so
 * an inlined icon would be every `.icns` on the machine read to draw the two dozen rows
 * a viewport holds. The picture is fetched *after* the row paints, per row, from a
 * Rust-side cache that extracts each bundle once (`appicon::IconCache`) and a
 * webview-side cache that remembers the reply (`launcherIpc::cachedAppIcon`) so a
 * scroll does not re-ask.
 *
 * Three things this has to get right, and `ClipThumbnail` learned all three first:
 *
 * 1. **The glyph is drawn immediately and is never a hole.** The row is on screen before
 *    this component has asked anything.
 * 2. **A reply that outlives its row paints nothing.** Be precise about why, because the
 *    first version of this comment was not: rows are keyed by the application id
 *    (`getKey={(i) => apps[i]?.id}` at the `VirtualList` below, `` `${row.type}:${row.id}` ``
 *    in `UnifiedList`), so a re-rank that puts a different application at index 2 is a
 *    different React element — it **unmounts** this instance and mounts a fresh one. That
 *    keying is what makes cross-row contamination — Safari's icon on Slack's row —
 *    structurally impossible, so `live` is *not* what prevents it and must not be
 *    advertised as if it were. What `live` does is drop a reply that resolves after the
 *    row is gone, which is an ordinary unmounted-`setState` and the reason the effect
 *    returns a cleanup. The real cost of the keying is the other way round: a row that
 *    leaves the ranked list and comes back (`"s"` → `"sl"` → `"s"`) remounts and re-asks.
 *    Rust answers that from its cache, so nothing is re-rasterised, but it is one extra
 *    IPC round trip per remount.
 * 3. **A picture that will not decode falls back rather than showing a broken image.**
 *    `onError` is the only signal for truncated or mislabelled bytes, and the platform's
 *    broken-image glyph reads as "this app is broken".
 *
 * Both marks carry `dibs-hub-appicon`, which is what makes the swap free of layout shift: the
 * class states `--dibs-icon` on **both** axes for the glyph and the picture alike
 * (`clipboard.css`), so the arriving icon occupies exactly the space the glyph was holding,
 * at every setting of the text dial. Sizing the picture and not the glyph is the obvious
 * version of this bug — and stating only one of the two axes is the version that actually
 * shipped, because the unstated one keeps `tokens.css`'s smaller glyph height and only the
 * `<img>` moves. The class on both elements is necessary and not sufficient; what pins it
 * is `appIcons.test.tsx` comparing the two computed boxes through the real cascade.
 */
function AppIcon({ app }: { app: AppEntry }) {
  // Seeded from the held answer, synchronously, which is the half of the fix an
  // effect cannot do: a row scrolling back into the window paints its real icon on
  // the first render instead of flashing the glyph for one frame. `?? null` collapses
  // "never asked" and "asked, nothing there" onto the same drawn mark, which is what
  // the row shows for both anyway.
  const [src, setSrc] = useState<string | null>(() => cachedAppIcon(app.id) ?? null);
  const [broken, setBroken] = useState(false);

  useEffect(() => {
    let live = true;
    const held = cachedAppIcon(app.id);
    // Not `setSrc(null)`. `app.id` can change without a remount — `AppRowBody` is
    // exported and `appIconStale.test.tsx` does exactly that — so this still has to
    // reset, but resetting to the held answer rather than to nothing is what stops a
    // known icon blinking off and on.
    setSrc(held ?? null);
    setBroken(false);
    // `undefined` is the only state that owes Rust a question. `null` is an answer.
    if (held === undefined) {
      void appIcon(app.id).then((url) => {
        if (live) setSrc(url);
      });
    }
    return () => {
      live = false;
    };
  }, [app.id]);

  if (src === null || broken) {
    return (
      <svg className="dibs-hub-appicon" viewBox="0 0 16 16">
        <rect x="2" y="2.5" width="12" height="11" rx="2" fill="none" stroke="currentColor" strokeWidth="1.2" />
        <path d="M2 6h12" fill="none" stroke="currentColor" strokeWidth="1.2" />
      </svg>
    );
  }

  return (
    <img
      className="dibs-hub-appicon"
      src={src}
      // Decorative: the wrapping slot is already `aria-hidden`, and the row's name comes
      // from the title, the alias and the word "Application". A real `alt` here would
      // make a screen reader say the application's name twice.
      alt=""
      onError={() => setBroken(true)}
      decoding="async"
      loading="lazy"
      draggable={false}
    />
  );
}

interface AppsEmptyProps {
  readonly error: string | null;
  readonly loading: boolean;
  readonly query: string;
  readonly onWiden?: () => void;
}

/**
 * Every reason the list can be empty, told apart — the same discipline the clip
 * list uses, and for the same reason: "nothing matches" and "the launcher is not
 * in this build" look identical otherwise, and only one of them is the user's to
 * fix.
 *
 * ## What changed, and what the fourth case is for
 *
 * There used to be a *"Type to find an application"* branch here, and it was the
 * defect: reported as *"the launcher panel should show all the applications and then
 * when you search it should filter them instead of showing nothing first."* It is
 * gone, along with the Rust rule it was explaining. An empty query is no longer a
 * reason for this component to render at all.
 *
 * In its place is a case that only exists because of show-all. `AppCatalog`'s first
 * walk runs on its own thread (`lib.rs`, ~60 ms for ~124 bundles), so a Launcher
 * opened immediately after launch asks for everything and is answered with nothing.
 * That used to be indistinguishable from the deliberate empty state and is now
 * indistinguishable from "this Mac has no applications", which is the one thing it
 * must not look like. `useLauncher` keeps `loading` true across a bounded retry, and
 * this is what it says meanwhile.
 *
 * `loading` is therefore checked **before** the query, which is the opposite of the
 * old order and is the whole bug fix: the first thing a cold Launcher knows is that
 * it does not know yet.
 *
 * ## What the two query-shaped states mean now the fallback exists
 *
 * Both got *stronger* rather than weaker, and neither needed new copy — which is the
 * only reason there are still four branches here and not five.
 *
 * `loading` now also covers "the local tiers missed and Rust's ranked answer for this
 * query is still in flight" (`useLauncher`'s `fallbackPending`). That is the same claim
 * `loading` always made — the list does not know yet — so "Finding your applications…"
 * is literally what is happening, and the `loading`-before-`query` order is what stops
 * a false absence flashing up for ~60 ms and then being replaced by Photoshop. The
 * branch order is therefore load-bearing for a second, independent reason now.
 *
 * "No application matches “…”" has become a **stronger** claim, not a stale one: it
 * used to mean "no local tier matched" while Rust's fuzzy matcher might still have had
 * an answer nobody asked for, and it now means nothing matched locally *and* nothing
 * came back from Rust's matcher for the same query. The words were already true and are
 * now true of more, so changing them would be churn; what would have been dishonest is
 * showing them while the answer was pending, and that is what `loading` prevents.
 */
function AppsEmpty({ error, loading, query, onWiden }: AppsEmptyProps) {
  if (error !== null) {
    return (
      <div className="dibs-empty">
        <p className="dibs-hub-error">Could not search your applications.</p>
        <p className="dibs-hub-meta">{error}</p>
      </div>
    );
  }

  if (loading) {
    return (
      <div className="dibs-empty">
        <p>Finding your applications…</p>
      </div>
    );
  }

  if (query.trim() === '') {
    // Settled, and genuinely none. Two causes, and the copy names both rather than
    // guessing: the search paths found nothing, or launching is switched off. This
    // component cannot read `launcher.enabled` and should not learn how — the one
    // place that answers both questions is the pane that owns them.
    return (
      <div className="dibs-empty">
        <p>No applications found</p>
        <p className="dibs-hub-meta">
          Dibs looks in the folders listed under Settings → Launcher, where launching can
          also be switched off.
        </p>
      </div>
    );
  }

  return (
    <div className="dibs-empty">
      {onWiden ? <ScopeEmptyLine scope="apps" query={query} onWiden={onWiden} /> : <p>No application matches “{query}”</p>}
      <p className="dibs-hub-meta">
        <kbd>⌫</kbd> to widen the search.
      </p>
    </div>
  );
}
