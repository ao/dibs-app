/**
 * The Launcher shows every application, and typing narrows it.
 *
 * Reported: *"the launcher panel should show all the applications and then when you search
 * it should filter them instead of showing nothing first."*
 *
 * Its own file rather than more of `hub.test.tsx`, because the claims here are about a
 * *seam* and all five of them are invisible in a component test with a stubbed fetch:
 *
 * 1. an empty query produces a list, and produces it from `list_apps` — the command whose
 *    empty-filter answer is everything — rather than from `list_actions`, whose empty-filter
 *    answer is deliberately nothing;
 * 2. a keystroke narrows what is already held and crosses no IPC boundary at all;
 * 3. the ⌘K verb palette's rule survives untouched, which is the one thing a show-all list
 *    could plausibly have broken;
 * 4. icons are asked for the rows `VirtualList` mounted and not for the list, which is only
 *    observable through the calls that did and did not happen;
 * 5. the bound on the browse payload is disclosed rather than silent.
 *
 * Everything is asserted through the assembled surface and through `callsTo`, so no claim
 * here can pass against a backend that would refuse it.
 */
import { act, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { UserEvent } from '@testing-library/user-event';
import type { Clip } from '@dibs/api';
import { beforeEach, describe, expect, it } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { AppList } from './AppList';
import { ClipboardSurface } from './ClipboardSurface';
import { BROWSE_LIMIT, filterApps, type AppEntry } from './launcherIpc';
import {
  callsTo,
  defaultFakeApps,
  defaultFakeSettings,
  emitMock,
  fake,
  holdCommand,
  makeClip,
  manyFakeApps,
  resetFake,
} from './testing';

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
});

const CLIPS: Clip[] = [makeClip({ id: 'one', previewText: 'first clip' })];

async function renderHub(): Promise<UserEvent> {
  fake.clips = CLIPS.map((clip) => ({ ...clip }));
  const user = userEvent.setup();
  render(<ClipboardSurface />);
  await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
  return user;
}

/** ⌘3. `modes.ts`'s `SCOPES` puts `apps` at index 2, and `hub.test.tsx` pins the label. */
async function enterLauncher(user: UserEvent): Promise<void> {
  await user.keyboard('{Meta>}3{/Meta}');
  await waitFor(() =>
    expect(document.querySelector('.dibs-hub-root')).toHaveAttribute('data-mode', 'apps'),
  );
}

function launcherField(): HTMLInputElement {
  return screen.getByLabelText('Search applications') as HTMLInputElement;
}

/** The Launcher's own rows. `.dibs-hub-main[hidden]` holds the clip list, which must not count. */
function appRows(): HTMLElement[] {
  const panes = Array.from(document.querySelectorAll('.dibs-hub-main')).filter(
    (pane) => !pane.hasAttribute('hidden'),
  );
  return panes.flatMap((pane) => within(pane as HTMLElement).queryAllByRole('option'));
}

function rowTitles(): string[] {
  return appRows().map((row) => row.querySelector('.dibs-hub-apptitle')?.textContent ?? '');
}

// ───────────────────────────────────────────────────────────────────────────
describe('an empty query', () => {
  it('lists every application rather than asking the user to type', async () => {
    const user = await renderHub();
    await enterLauncher(user);

    await waitFor(() => expect(appRows()).toHaveLength(3));
    expect(rowTitles()).toEqual(['Safari', 'Slack', 'Sublime Text']);
    // The prompt this change deletes. Asserted by its exact words because the defect was
    // that they were *shown*, not that some other copy was missing.
    expect(screen.queryByText('Type to find an application')).toBeNull();
  });

  it('asks `list_apps`, with no filter and an explicit bound', async () => {
    const user = await renderHub();
    await enterLauncher(user);
    await waitFor(() => expect(callsTo('list_apps').length).toBeGreaterThan(0));

    // `filter: ''` is the whole point: this is the command whose empty-filter answer is
    // everything. The bound is sent explicitly because Rust's own default is 50
    // (`commands.rs`), which on a real Mac would hide 90 of 140 applications.
    expect(callsTo('list_apps')[0]!.args).toEqual({ filter: '', limit: BROWSE_LIMIT });
  });

  it('does not route the browse through the palette command', async () => {
    const user = await renderHub();
    await enterLauncher(user);
    await waitFor(() => expect(appRows()).toHaveLength(3));

    // `list_actions` with no filter is the palette's *catalogue* fetch and answers with
    // the registry and no applications on purpose. A Launcher that got its rows from
    // there would have to break that rule to work, which is finding 3's subject.
    // Positive control: the same probe below, after a keystroke, is non-zero.
    expect(callsTo('list_actions')).toHaveLength(0);
  });
});

// ───────────────────────────────────────────────────────────────────────────
describe('typing', () => {
  it('filters the list it is already showing', async () => {
    const user = await renderHub();
    await enterLauncher(user);
    await waitFor(() => expect(appRows()).toHaveLength(3));

    await user.type(launcherField(), 'sl');
    await waitFor(() => expect(rowTitles()).toEqual(['Slack']));

    // Deleting widens it again, from the same held list.
    await user.keyboard('{Backspace}{Backspace}');
    await waitFor(() => expect(appRows()).toHaveLength(3));
  });

  it('costs no round trip, which is why there is no debounce on it any more', async () => {
    const user = await renderHub();
    await enterLauncher(user);
    await waitFor(() => expect(callsTo('list_apps')).toHaveLength(1));

    await user.type(launcherField(), 'slack');
    await waitFor(() => expect(rowTitles()).toEqual(['Slack']));

    // Five characters, one fetch — the one that happened on entry. The old shape was a
    // ranking pass in Rust per settled keystroke; this is `filterApps` over an array.
    expect(callsTo('list_apps')).toHaveLength(1);
  });

  it('keeps Rust frecency order inside a match tier, and puts better matches above it', async () => {
    // `filterApps` directly, because the ordering claim needs an input whose order is
    // known and not the fixture's. The array below is "frecency order" by construction.
    const given: AppEntry[] = [
      { id: 'app.xcode', title: 'Xcode', alias: null },
      { id: 'app.code', title: 'Visual Studio Code', alias: 'Code' },
      { id: 'app.qr', title: 'QR Codes', alias: null },
    ];

    // `code` begins a *word* of two of them and merely sits inside Xcode — so those two
    // keep the order Rust gave them (Visual Studio Code was ahead of QR Codes and stays
    // ahead) and Xcode drops to the substring tier below. That is the ordering rule in one
    // assertion: tier first, then the order it was given, and never a locally invented
    // score. Written the other way round first, which is how I learned `"xcode"` is one
    // word and `startsWith("code")` is false on it.
    expect(filterApps(given, 'code').map((app) => app.title)).toEqual([
      'Visual Studio Code',
      'QR Codes',
      'Xcode',
    ]);
    // The frecency half on its own, with no tier in play: all three hold `o`, inside, so
    // nothing is promoted and the given order survives intact.
    expect(filterApps(given, 'o').map((app) => app.title)).toEqual([
      'Xcode',
      'Visual Studio Code',
      'QR Codes',
    ]);
    // `vsc` is nobody's prefix and is Visual Studio Code's initials, which outranks the
    // substring tier Xcode cannot even reach.
    expect(filterApps(given, 'vsc').map((app) => app.title)).toEqual(['Visual Studio Code']);
    // `x` is a prefix of Xcode's title and merely inside the others — tier before order.
    expect(filterApps(given, 'x').map((app) => app.title)).toEqual(['Xcode']);
  });

  it('matches the alias as well as the title, because Rust fuzzy-matched both', async () => {
    const user = await renderHub();
    await enterLauncher(user);
    await waitFor(() => expect(appRows()).toHaveLength(3));

    // `defaultFakeApps` gives Slack the keyword "Slack Beta", which `appsOnly` narrows to
    // one alias. `beta` names no title at all.
    await user.type(launcherField(), 'beta');
    await waitFor(() => expect(rowTitles()).toEqual(['Slack']));
  });

  it('still asks Rust for the machine commands, which are membership-by-filter', async () => {
    const user = await renderHub();
    await enterLauncher(user);
    await waitFor(() => expect(callsTo('list_apps')).toHaveLength(1));

    await user.type(launcherField(), 'sl');
    // The positive control for the empty-filter assertion above: `list_actions` *is*
    // called once something is typed, with the filter, and it is the commands' route.
    // The last call, with the whole filter: the first can be 's' alone where a loaded
    // runner lets the debounce fire between keystrokes (forced in the follow-up to the
    // 0.5.1 release gate's record-step failures, 2026-12-10).
    await waitFor(() => expect(callsTo('list_actions').at(-1)?.args).toEqual({ filter: 'sl' }));
  });
});

// ───────────────────────────────────────────────────────────────────────────
/**
 * The space, which is the thing a local matcher is most likely to lose.
 *
 * Rust hands nucleo one `Pattern::new(filter, …, AtomKind::Fuzzy)`, and nucleo splits a
 * pattern on whitespace into independent atoms — `ranking.rs`'s own passing test
 * `filter_words_are_matched_independently` is that behaviour pinned ("'pretty json' finds
 * 'Pretty-print JSON' even though those words are not adjacent in that order"), and
 * `AppCatalog::candidates` hands it *every* application, so nothing pre-filtered these
 * queries away before the narrowing moved into the webview.
 *
 * So "⌘3, type `vs code`" worked before this change, and these are the tests that say it
 * still does. The first version of `filterApps` tested the whole query as one literal
 * string against five tiers and answered `[]` to all three of the queries below; not one
 * test in this file contained a space, which is why nothing caught it.
 */
describe('a query with more than one word', () => {
  const APPS: AppEntry[] = [
    { id: 'app.code', title: 'Visual Studio Code', alias: 'Code' },
    { id: 'app.activity', title: 'Activity Monitor', alias: null },
    { id: 'app.safari', title: 'Safari', alias: null },
  ];

  it('finds an application whose words are not adjacent in that order', () => {
    // Every word of the query appears in the name, in order, with "Studio" skipped.
    expect(filterApps(APPS, 'visual code').map((app) => app.title)).toEqual([
      'Visual Studio Code',
    ]);
  });

  it('finds one by the initials of the words it abbreviated', () => {
    // The canonical launcher idiom, and the one the regression lost: `vs` is not the
    // prefix of any single word — it is "Visual Studio" initialled — and `code` is the
    // prefix of the third.
    expect(filterApps(APPS, 'vs code').map((app) => app.title)).toEqual([
      'Visual Studio Code',
    ]);
  });

  it('matches the words in any order, as nucleo does', () => {
    expect(filterApps(APPS, 'code visual').map((app) => app.title)).toEqual([
      'Visual Studio Code',
    ]);
    expect(filterApps(APPS, 'monitor activity').map((app) => app.title)).toEqual([
      'Activity Monitor',
    ]);
  });

  it('spends each word of the name once, so a repeated query word is not a match', () => {
    // Guard on the matcher's own mechanism: without consumption `code code` would match
    // "Visual Studio Code" by claiming its one `Code` twice.
    expect(filterApps(APPS, 'code code')).toEqual([]);
  });

  it('ranks a contiguous prefix above a scattered one', () => {
    const given: AppEntry[] = [
      { id: 'app.scattered', title: 'Visual Noise Studio', alias: null },
      { id: 'app.prefix', title: 'Visual Studio Code', alias: null },
    ];
    // "Visual Studio Code" *starts with* the query, which is tier 1 and beats the
    // word-by-word tier "Visual Noise Studio" reaches — so the better match is promoted
    // over the frecency order it arrived in. The scattered one still appears: the point of
    // the new tier is that it is the lowest, not that it is absent.
    expect(filterApps(given, 'visual studio').map((app) => app.title)).toEqual([
      'Visual Studio Code',
      'Visual Noise Studio',
    ]);
  });

  it('narrows the real list on a query with a space in it', async () => {
    fake.apps = [
      { id: 'app.code', title: 'Visual Studio Code', icon: 'app', source: 'discovered', keywords: ['Code'] },
      ...defaultFakeApps(),
    ];
    const user = await renderHub();
    await enterLauncher(user);
    await waitFor(() => expect(appRows()).toHaveLength(4));

    // Through the assembled surface, because `filterApps` being right is not the same
    // claim as the field reaching it with the space intact.
    await user.type(launcherField(), 'vs code');
    await waitFor(() => expect(rowTitles()).toEqual(['Visual Studio Code']));
  });

  it('the pure function never matches an abbreviation inside a word, by design and permanently', () => {
    // `ps` for "Photoshop" is a subsequence *within one word* — no word starts with it,
    // and no run of initials spells it ("Adobe Photoshop" initials are `ap`). Nucleo
    // matched `ps2025`; `filterApps` matches neither it nor the spaced form, because the
    // space is not what is missing. Written the other way round first, with `ps 2025` as
    // the positive control, which is how the real shape of the limit got measured.
    //
    // This test did **not** change when the fallback landed, and that is the claim worth
    // keeping it for. It used to be named for "the stated limit" of the *list*, and that
    // reading is now false — `useLauncher` recovers `ps2025` by showing Rust's ranked
    // answer, and the surface-level test below proves it reaches the row. What is pinned
    // here is narrower and permanent: `filterApps` is a pure local function with six
    // literal tiers and it will never match a subsequence, because the fallback sits
    // *above* it in `useLauncher` rather than inside it. Two claims, two tests; conflating
    // them is how a renamed test ends up asserting the opposite of its name.
    const adobe: AppEntry[] = [{ id: 'app.ps', title: 'Adobe Photoshop 2025', alias: null }];
    expect(filterApps(adobe, 'ps2025')).toEqual([]);
    expect(filterApps(adobe, 'ps 2025')).toEqual([]);
    // Positive controls on the same fixture, so the miss above is the abbreviation and
    // not the fixture: initials *across* words reach it, and so does a whole word.
    expect(filterApps(adobe, 'ap 2025').map((app) => app.title)).toEqual([
      'Adobe Photoshop 2025',
    ]);
    expect(filterApps(adobe, 'photoshop 2025').map((app) => app.title)).toEqual([
      'Adobe Photoshop 2025',
    ]);
  });
});

// ───────────────────────────────────────────────────────────────────────────
/**
 * Calling out to Rust when the local tiers find nothing.
 *
 * Reported: *"the 'ps' thing should probably be done as part of the call out."*
 *
 * "As part of the call out" is literal, and it is the whole design. `list_actions` is
 * already sent once per settled keystroke for the machine commands, and its reply has
 * always carried up to twelve ranked application rows for the same filter that
 * `commandsOnly` threw away. The fallback reads them (`launcherIpc::listRanked`). So the
 * claims below are about *which rows are shown*, never about a new request — and the
 * call-counting assertions are what keep that honest.
 *
 * Measured first, because the feature is void if the premise is false: under the exact
 * `Pattern::new(…, AtomKind::Fuzzy)` configuration `ranking.rs` builds, nucleo 0.5.0
 * scores `ps` against "Adobe Photoshop 2025" at 46, `ps2025` at 144 and `ps 2025` at
 * 160. Rust really does match what `filterApps` cannot.
 */
describe('the fallback to Rust', () => {
  /**
   * Three applications, two of which Rust cannot reach with `ps` either.
   *
   * Narrow on purpose. The double has no scoring, so it answers in fixture order, and a
   * broad fixture would make "which three rows" ambiguous — `fuzzyNames` says so. These
   * two controls are chosen by measurement: `ps` is not a subsequence of "Xcode",
   * "Terminal", `app.xcode` or `app.terminal`, so the one row that can come back is the
   * one being asserted. (The ids matter: Rust searches the id too, every id starts with
   * `app.`, and `app.safari` *does* subsequence-match `ps` — which is why the default
   * fixture is wrong for this test.)
   */
  function adobeFixture() {
    return [
      { id: 'app.xcode', title: 'Xcode', icon: 'app', source: 'discovered', keywords: [] },
      {
        id: 'app.adobe-photoshop-2025',
        title: 'Adobe Photoshop 2025',
        icon: 'app',
        source: 'discovered',
        keywords: [],
      },
      { id: 'app.terminal', title: 'Terminal', icon: 'app', source: 'discovered', keywords: [] },
    ];
  }

  it('reaches a row only Rust can match, without asking Rust anything new', async () => {
    fake.apps = adobeFixture();
    const user = await renderHub();
    await enterLauncher(user);
    await waitFor(() => expect(appRows()).toHaveLength(3));
    expect(callsTo('list_apps')).toHaveLength(1);

    await user.type(launcherField(), 'ps2025');

    // The request shape is untouched: `{ filter }` and nothing else. `toEqual` on the
    // whole args object is deliberate — adding so much as a `limit` would break it, which
    // is the constraint that picked this call over the other one. The last call, waited
    // for: the first can be 'p' alone where a loaded runner lets the debounce fire between
    // keystrokes (forced in the follow-up to the 0.5.1 release gate's record-step
    // failures, 2026-12-10).
    await waitFor(() => expect(callsTo('list_actions').at(-1)?.args).toEqual({ filter: 'ps2025' }));

    // The row the six local tiers cannot produce: no word begins with `ps`, the initials
    // are `ap2`, and "adobe photoshop 2025" has no adjacent `p``s`. The sibling test
    // above asserts `filterApps('ps2025')` is still exactly `[]`, permanently.
    await waitFor(() => expect(rowTitles()).toEqual(['Adobe Photoshop 2025']));

    // What makes this "part of the call out" rather than a new call: one browse, the one
    // on entry — a fallback routed through `list_apps` would show up here, and would also
    // fire `refresh_if_stale` on every keystroke in Rust.
    expect(callsTo('list_apps')).toHaveLength(1);
  });

  it('leaves the fast path alone when the local filter answers', async () => {
    // `defaultFakeApps` plus nothing: `sl` is Slack's prefix locally, and the control is
    // Sublime Text — Rust's subsequence matcher *does* reach it (`s`…`l` in "sublime"),
    // so if the fallback fired for a query the local filter had already answered, this
    // list would be two rows long. It is one.
    const user = await renderHub();
    await enterLauncher(user);
    await waitFor(() => expect(appRows()).toHaveLength(3));

    await user.type(launcherField(), 'sl');
    await waitFor(() => expect(rowTitles()).toEqual(['Slack']));

    // Held for a moment, because the fallback's rows would arrive *after* the local ones
    // — a bare assertion here could pass by running too early.
    await new Promise((resolve) => setTimeout(resolve, 150));
    expect(rowTitles()).toEqual(['Slack']);
    expect(callsTo('list_apps')).toHaveLength(1);
  });

  it('says nothing matches only when Rust missed it too', async () => {
    fake.apps = adobeFixture();
    const user = await renderHub();
    await enterLauncher(user);
    await waitFor(() => expect(appRows()).toHaveLength(3));

    await user.type(launcherField(), 'zzz');

    // The claim this copy now makes is the stronger one: nothing locally *and* nothing
    // from Rust's matcher for the same query. `zzz` is the negative control that misses
    // in both — it scored `None` against every haystack in the nucleo measurement.
    // In the scope's own words (design G8): "Nothing in Apps for 'zzz' — search everything (⌘1)".
    expect(await screen.findByText(/^Nothing in Apps for 'zzz'/)).toBeInTheDocument();
    // And it is not still waiting: a settled empty answer must settle the list.
    expect(screen.queryByText('Finding your applications…')).toBeNull();
  });

  it('does not fire for bare `ps` on a machine that ships Apps, Maps and Tips', async () => {
    // The limitation, as a test rather than only as a comment. The trigger is "the local
    // filter found nothing", and tier 4 is a plain substring — so on a real Mac the three
    // bundles in `/System/Applications` whose names contain the literal `ps` answer `ps`
    // locally, the fallback never fires, and Photoshop stays absent. Measured on this
    // machine: `ls /System/Applications | grep -i ps` → Apps.app, Maps.app, Tips.app.
    //
    // Written as a test because a comment stating a limitation is the thing this project
    // calls "a label about the machine that is right once": the next person to read the
    // headline will assume `ps` works, re-open the ticket, and find the behaviour pinned.
    fake.apps = [
      ...adobeFixture(),
      { id: 'app.maps', title: 'Maps', icon: 'app', source: 'discovered', keywords: [] },
      { id: 'app.tips', title: 'Tips', icon: 'app', source: 'discovered', keywords: [] },
    ];
    const user = await renderHub();
    await enterLauncher(user);
    await waitFor(() => expect(appRows()).toHaveLength(5));

    await user.type(launcherField(), 'ps');
    await waitFor(() => expect(rowTitles()).toEqual(['Maps', 'Tips']));

    await new Promise((resolve) => setTimeout(resolve, 150));
    // Still absent, after the reply that *does* contain it has had time to arrive. Rust
    // scores `ps` on "Adobe Photoshop 2025" at 46 and would have sent the row; the local
    // filter answering at all is what stops it being shown.
    expect(rowTitles()).toEqual(['Maps', 'Tips']);
    // The longer form is the one a person types to disambiguate, and it is recovered —
    // the positive control for the same fixture, so the miss above is the trigger and not
    // the fixture.
    await user.type(launcherField(), '2025');
    await waitFor(() => expect(rowTitles()).toEqual(['Adobe Photoshop 2025']));
  });
});

// ───────────────────────────────────────────────────────────────────────────
describe('the ⌘K verb palette', () => {
  it('still offers verbs and not applications on an empty filter', async () => {
    // Sixty applications in the catalogue — the exact thing `AppCatalog::candidates`
    // refuses to put in front of a clip's six verbs.
    fake.apps = [...defaultFakeApps(), ...manyFakeApps(60)];
    const user = await renderHub();
    await screen.findAllByRole('option');
    // ⌘1 is the hub's opening mode and it holds application rows too, so the browse has
    // already happened once by now. The claim is that opening the palette does not add
    // one — recorded rather than assumed to be zero, because assuming it was zero is what
    // this assertion got wrong on its first run.
    await waitFor(() => expect(callsTo('list_apps')).toHaveLength(1));
    const browsesBefore = callsTo('list_apps').length;

    await user.keyboard('{ArrowRight}');
    const panel = await waitFor(() => {
      const found = document.querySelector('.dibs-actions-root[data-variant="overlay"]');
      expect(found).not.toBeNull();
      return found as HTMLElement;
    });
    await screen.findByLabelText('Search actions');

    // The verbs are there — the positive control, so "no applications" is not passing
    // because the panel is empty.
    expect(within(panel).getByText('Trim whitespace')).toBeInTheDocument();
    // And not one of the 63 applications is.
    expect(within(panel).queryByText('Safari')).toBeNull();
    expect(within(panel).queryByText('Browser 00')).toBeNull();
    expect(within(panel).queryByText('Browser 59')).toBeNull();

    // The mechanism, not just the appearance: the palette's catalogue fetch sends no
    // filter, and that is what makes the membership rule fire in Rust.
    expect(callsTo('list_actions').map((call) => call.args)).toContainEqual({});
    // And the palette does not reach for the browse command: its rows are the registry's,
    // not the catalogue's, which is the structural version of the two assertions above.
    expect(callsTo('list_apps')).toHaveLength(browsesBefore);
  });
});

// ───────────────────────────────────────────────────────────────────────────
describe('icons on a long list', () => {
  /**
   * Sixty rows against a jsdom viewport of 880 px and a 36 px row — `VirtualList`'s
   * `UNMEASURED_VIEWPORT_PX` and `textMetrics(15)` — so about thirty are mounted and the
   * tail is not. The numbers are not asserted; what is asserted is that the count is
   * bounded below the list and that a row past the window was never asked for.
   */
  it('are fetched for the rows that are mounted, not for the list', async () => {
    fake.apps = manyFakeApps(60);
    const user = await renderHub();
    await enterLauncher(user);
    await waitFor(() => expect(appRows().length).toBeGreaterThan(10));
    await waitFor(() => expect(callsTo('get_app_icon').length).toBeGreaterThan(0));

    const asked = callsTo('get_app_icon').map((call) => call.args.id);
    // Positive control first: the top of the list *was* asked, so a bounded count is
    // windowing and not a broken fetch.
    expect(asked).toContain('app.browser-00');
    expect(asked.length).toBeLessThan(60);
    // The tail is beyond the window and beyond the overscan. Nobody can see it, so
    // nothing was read off disk for it.
    expect(asked).not.toContain('app.browser-59');
  });

  it('are asked for once per application, however often a row remounts', async () => {
    fake.apps = defaultFakeApps();
    const user = await renderHub();
    await enterLauncher(user);
    await waitFor(() => expect(callsTo('get_app_icon').length).toBeGreaterThan(0));

    // `s` → `sl` → `s` takes Safari out of the list and puts it back. `VirtualList` keys
    // rows by the application id, so that is a real unmount and remount — and the webview
    // cache is what stops it being a second IPC call.
    await user.type(launcherField(), 'sl');
    await waitFor(() => expect(rowTitles()).toEqual(['Slack']));
    await user.keyboard('{Backspace}');
    await waitFor(() => expect(appRows()).toHaveLength(3));

    const forSafari = callsTo('get_app_icon').filter((call) => call.args.id === 'app.safari');
    expect(forSafari).toHaveLength(1);
  });

  /**
   * **What is NOT asserted here, and why there is no test for it.**
   *
   * Two independent guards suppress that second IPC call — `launcherIpc::appIcon` returns
   * the held answer, and `AppIcon` does not call it at all — so removing *either one alone*
   * leaves the assertion above green. Found by mutating them one at a time; only removing
   * both turns it red, which is the honest description of the pair.
   *
   * The component guard's extra effect is meant to be the first paint: a row remounting
   * into `VirtualList`'s window renders its real icon immediately rather than showing the
   * glyph for one frame. A test was written for that and **deleted**, because it passed with
   * the guard removed as well. `render()` goes through `act()`, which drains the microtask
   * that resolves an already-held icon before the query can run, so jsdom cannot distinguish
   * the two renders — and by the same argument a real browser runs that microtask before it
   * paints, so the frame very likely never reached a screen either. The guard is kept as the
   * cheaper and simpler path, not as a fix for a flash anyone has seen. If someone later
   * claims it removes a visible flicker, that claim is unmeasured.
   */
});

// ───────────────────────────────────────────────────────────────────────────
describe('the bound on one browse', () => {
  it('is disclosed when it is reached', async () => {
    fake.apps = manyFakeApps(BROWSE_LIMIT);
    const user = await renderHub();
    await enterLauncher(user);

    expect(
      await screen.findByText(
        `Showing the first ${BROWSE_LIMIT.toLocaleString()} applications Dibs found. ` +
          'Typing narrows these; it does not look past them.',
      ),
    ).toBeInTheDocument();
  });

  it('does not offer typing as a way past it, because typing never re-asks', async () => {
    // The disclosure used to end "Type to reach the rest." It is the one sentence on
    // this surface that a user would *act* on, and it could not work: `browseApps` is
    // called once per `enabled` transition and `filterApps` narrows the held array, so
    // nothing beyond the bound is reachable by typing. A silent cap is a defect; an
    // instruction that does nothing is a worse one, because the user follows it.
    fake.apps = manyFakeApps(BROWSE_LIMIT);
    const user = await renderHub();
    await enterLauncher(user);
    await screen.findByText(/Showing the first/);
    expect(callsTo('list_apps')).toHaveLength(1);

    await user.type(launcherField(), 'browser 1999');
    // Positive control that the typing landed at all: the commands *are* re-asked.
    await waitFor(() => expect(callsTo('list_actions').length).toBeGreaterThan(0));

    expect(callsTo('list_apps')).toHaveLength(1);
    expect(screen.queryByText(/reach the rest/)).toBeNull();
  });

  it('says nothing when it is not, which is every real machine', async () => {
    const user = await renderHub();
    await enterLauncher(user);
    await waitFor(() => expect(appRows()).toHaveLength(3));

    expect(screen.queryByText(/Showing the first/)).toBeNull();
  });

  it('is not a row the arrows can land on', async () => {
    fake.apps = manyFakeApps(BROWSE_LIMIT);
    const user = await renderHub();
    await enterLauncher(user);
    const notice = await screen.findByText(/Showing the first/);

    // A list is a promise about what ↵ does. A footnote inside the listbox would be a
    // row that cannot keep it.
    expect(notice.closest('[role="option"]')).toBeNull();
    expect(notice.closest('[role="listbox"]')).toBeNull();
  });
});

// ───────────────────────────────────────────────────────────────────────────
/**
 * The launcher's own settings, changed while the Launcher is already on screen.
 *
 * A staleness class the move from fetch-per-keystroke to fetch-per-mode-entry created:
 * the old shape self-healed within one keystroke, and the new one holds the list it
 * fetched on arrival. Rust invalidates its side immediately — `set_enabled(false)`
 * empties the snapshot and `set_search_paths` marks it stale — so without a refetch the
 * webview draws rows whose ids `AppCatalog::noun` no longer resolves, and ↵ on one of
 * them fails with "no application with id". The mirror case is as bad: switch the
 * launcher *on* and ⌘3 keeps saying there are none.
 *
 * Settings is its own surface, so the clipboard hub is never remounted by the change.
 * `settings:changed` is the announcement of a completed write (`set_setting` writes and
 * then emits), which is why that event and not a poll.
 */
describe('a launcher setting that changes under an open Launcher', () => {
  it('re-asks when the launcher is switched on', async () => {
    fake.apps = [];
    const user = await renderHub();
    await enterLauncher(user);
    // Settle the cold-open retries first, so the count below is not one of them.
    await screen.findByText('No applications found');
    const before = callsTo('list_apps').length;

    fake.apps = defaultFakeApps();
    emitMock('settings:changed', { key: 'launcher.enabled', value: true });

    await waitFor(() => expect(rowTitles()).toEqual(['Safari', 'Slack', 'Sublime Text']));
    expect(callsTo('list_apps').length).toBeGreaterThan(before);
  });

  it('re-asks when the search paths change', async () => {
    const user = await renderHub();
    await enterLauncher(user);
    await waitFor(() => expect(appRows()).toHaveLength(3));

    fake.apps = manyFakeApps(4);
    emitMock('settings:changed', { key: 'launcher.searchPaths', value: ['/Applications'] });

    await waitFor(() =>
      expect(rowTitles()).toEqual(['Browser 0', 'Browser 1', 'Browser 2', 'Browser 3']),
    );
  });

  it('ignores a setting that is not about applications', async () => {
    const user = await renderHub();
    await enterLauncher(user);
    await waitFor(() => expect(callsTo('list_apps')).toHaveLength(1));

    // The control for the two above: every write emits this event, and refetching the
    // whole catalogue on each one would put a walk of /Applications behind the text
    // dial. Nothing about `appearance.textSize` can change what is installed.
    emitMock('settings:changed', { key: 'appearance.textSize', value: 17 });
    emitMock('settings:changed', { key: 'clipboard.historySize', value: 500 });

    // Asserted by *overtaking* rather than by waiting, because "no refetch happened"
    // has no event to wait for and the first version of this test passed with the key
    // filter removed. A relevant key is emitted last; once its refetch has landed, the
    // two above have had at least as long to produce one and did not.
    fake.apps = manyFakeApps(4);
    emitMock('settings:changed', { key: 'launcher.searchPaths', value: ['/Applications'] });
    await waitFor(() => expect(appRows()).toHaveLength(4));

    expect(callsTo('list_apps')).toHaveLength(2);
  });
});

// ───────────────────────────────────────────────────────────────────────────
describe('the empty list, when it is empty', () => {
  /**
   * The cold open, as a transition rather than as a transient.
   *
   * `AppCatalog::new` does no I/O and the first walk runs on its own thread (`lib.rs`,
   * ~60 ms for ~124 bundles), so the first answer to an empty filter is an empty list —
   * which under show-all is indistinguishable from "this Mac has no applications". An
   * empty `fake.apps` stands in for a walk in progress, and is filled in to stand for it
   * finishing.
   *
   * The claim is the **retry**: nothing is typed, no mode is switched, and ⌘1 → ⌘3 is not
   * a refetch because both draw application rows — so the only route from zero rows to
   * three is `useLauncher` asking again on its own. The first version of this test instead
   * waited for the "Finding your applications…" copy to appear, and it was flaky: that
   * state lasts 850 ms, and under a full file it had already settled before the query ran.
   * The copy is asserted deterministically below, against `AppList` directly.
   */
  it('asks again when an empty filter answers empty, with no user action', async () => {
    fake.apps = [];
    // The first browse is held, so no retry can have been asked while the count below is
    // read. It used to be read "well inside the first 100 ms retry", a race with the clock:
    // a loaded runner read it after the retry had asked again, the count was never 1 again,
    // and the retries ran out on an empty catalogue (the follow-up to the 0.5.1 release
    // gate's record-step failures, 2026-12-10).
    const first = holdCommand('list_apps');
    const user = await renderHub();
    await waitFor(() => expect(callsTo('list_apps')).toHaveLength(1));
    // It answers nothing, a walk in progress, and the retry that answer starts is held in
    // turn, so the walk is over (the catalogue filled in) before the retry can read it,
    // however late the act below returns.
    first();
    const retry = holdCommand('list_apps');
    await act(async () => {});
    fake.apps = defaultFakeApps();
    retry();
    await enterLauncher(user);

    await waitFor(() => expect(appRows()).toHaveLength(3));
    expect(callsTo('list_apps').length).toBeGreaterThan(1);
  });

  it('holds the list it has rather than blanking it on an answer it is about to question', async () => {
    const user = await renderHub();
    await enterLauncher(user);
    await waitFor(() => expect(appRows()).toHaveLength(3));

    // Leave ⌘3 and come back by way of a mode that does *not* draw applications, which
    // is what makes `enabled` flip and the fetch happen again — and make that fetch
    // answer empty, as a refresh caught mid-walk would.
    fake.apps = [];
    await user.keyboard('{Meta>}2{/Meta}');
    await waitFor(() =>
      expect(document.querySelector('.dibs-hub-root')).toHaveAttribute('data-mode', 'clips'),
    );
    await enterLauncher(user);
    await waitFor(() => expect(callsTo('list_apps').length).toBeGreaterThan(1));

    // Still three. The empty answer was questioned, not published. Nothing is asserted
    // about what happens after the retries exhaust here — "says there are none once it
    // has stopped asking" is that claim, and it starts from no list at all.
    expect(appRows()).toHaveLength(3);
  });

  it('says there are none once it has stopped asking', async () => {
    fake.apps = [];
    const user = await renderHub();
    await enterLauncher(user);

    // Finite retries, because "no applications" is a legitimate answer — `launcher.enabled`
    // can be off — and a surface that said "finding" forever would be lying.
    expect(
      await screen.findByText('No applications found'),
    ).toBeInTheDocument();
    expect(screen.queryByText('Finding your applications…')).toBeNull();
    // And not the typed-query message: nothing was typed, so "no match" would blame the
    // user for a machine state.
    expect(screen.queryByText(/No application matches|Nothing in Apps for/)).toBeNull();
  });

  it('tells a failed browse apart from an empty one, in the backend words', async () => {
    fake.failures.set('list_apps', 'launcher is not in this build');
    const user = await renderHub();
    await enterLauncher(user);

    expect(await screen.findByText('Could not search your applications.')).toBeInTheDocument();
    expect(screen.getByText('launcher is not in this build')).toBeInTheDocument();
    // §10: the real message, and never also the settled-empty copy, which would read as
    // "you have no applications" for what is a broken build.
    expect(screen.queryByText('No applications found')).toBeNull();
  });

  /**
   * The four empty states, told apart, against `AppList` directly.
   *
   * Deterministic where the assembled surface is not: three of these are states the hub
   * passes through in under a second, and a test that waited for one of them raced it. The
   * ordering is the fix the user reported, so it is worth pinning on its own — `loading` is
   * checked *before* the query, which is the opposite of the old order. With them the other
   * way round, a cold open shows "No applications found", which is the one thing it must
   * never say about a machine full of them.
   */
  it('tells its four empty states apart, loading before query', () => {
    const props = {
      apps: [] as readonly AppEntry[],
      selectedIndex: 0,
      rowHeight: 36,
      onSelect: () => {},
      onActivate: () => {},
    };

    const cold = render(<AppList {...props} query="" loading error={null} />);
    expect(cold.getByText('Finding your applications…')).toBeInTheDocument();
    cold.unmount();

    // Still loading *and* something typed: the walk, not the query, is why there is
    // nothing — so still "finding", never "no match".
    const typing = render(<AppList {...props} query="saf" loading error={null} />);
    expect(typing.getByText('Finding your applications…')).toBeInTheDocument();
    expect(typing.queryByText(/No application matches/)).toBeNull();
    typing.unmount();

    const settled = render(<AppList {...props} query="" loading={false} error={null} />);
    expect(settled.getByText('No applications found')).toBeInTheDocument();
    settled.unmount();

    const noMatch = render(<AppList {...props} query="zzz" loading={false} error={null} />);
    expect(noMatch.getByText('No application matches “zzz”')).toBeInTheDocument();
    noMatch.unmount();

    // An error beats all three, including `loading`: a failed browse is not a slow one.
    const failed = render(<AppList {...props} query="" loading error="no such command" />);
    expect(failed.getByText('Could not search your applications.')).toBeInTheDocument();
    expect(failed.queryByText('Finding your applications…')).toBeNull();
  });

  it('says nothing matches when something was typed and the list is not empty', async () => {
    const user = await renderHub();
    await enterLauncher(user);
    await waitFor(() => expect(appRows()).toHaveLength(3));

    await user.type(launcherField(), 'zzz');
    expect(await screen.findByText(/Nothing in Apps for 'zzz'/)).toBeInTheDocument();
    expect(screen.queryByText('No applications found')).toBeNull();
  });
});
