/**
 * The fallback's timing claims, with the reply held open.
 *
 * Reported: *"the 'ps' thing should probably be done as part of the call out."*
 *
 * Its own file, and at the hook rather than the surface, for one reason: every claim here
 * is about a *window* — the ~60 ms between a keystroke and Rust's answer, and the case of
 * two answers arriving out of order. `appsBrowse.test.tsx` asserts the fallback through
 * the assembled surface, which is the right place for "does the row appear"; it cannot
 * assert "and nothing false was shown meanwhile", because a test that waits for a state
 * the app passes through in under a second races it. The repo already learned that once,
 * in the four-empty-states test, and wrote down why.
 *
 * So `listRanked` is held open here and released by hand. That makes the in-flight state
 * a thing the test *holds* rather than a thing it hopes to catch, and it makes reply order
 * something the test chooses rather than something the scheduler chooses.
 *
 * Everything else is real: `browseApps` goes through the actual `launcherIpc` to the
 * actual double, so the local filter, the catalogue and `filterApps` are not stubbed. The
 * only seam is the one call whose timing is the subject.
 */
import { act, render, renderHook, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

/**
 * One pending `listRanked` per call, resolvable in any order.
 *
 * Declared before the `vi.mock` factory that closes over it and reset per test, because a
 * leaked deferred would make the next test's first reply arrive from the previous one.
 */
interface Pending {
  readonly filter: string;
  readonly settle: (apps: readonly { id: string; title: string; alias: string | null }[]) => void;
  readonly fail: (message: string) => void;
}
let pending: Pending[] = [];

vi.mock('./launcherIpc', async (importOriginal) => {
  const actual = await importOriginal<typeof import('./launcherIpc')>();
  return {
    ...actual,
    // `browseApps`, `filterApps` and `FALLBACK_ROWS` stay real — see the header.
    listRanked: (filter: string) =>
      new Promise((resolve, reject) => {
        pending.push({
          filter,
          settle: (apps) => resolve({ commands: [], apps }),
          fail: (message) => reject(new Error(message)),
        });
      }),
  };
});

import { ClipboardSurface } from './ClipboardSurface';
import { callsTo, fake, resetFake, defaultFakeSettings } from './testing';
import { useLauncher } from './useLauncher';

const PHOTOSHOP = { id: 'app.adobe-photoshop-2025', title: 'Adobe Photoshop 2025', alias: null };

beforeEach(() => {
  resetFake();
  fake.settings = defaultFakeSettings();
  pending = [];
  // Two applications `ps2025` cannot reach locally and whose ids Rust cannot reach with it
  // either — so the only rows that can appear are the ones a test hands to `settle`.
  fake.apps = [
    { id: 'app.xcode', title: 'Xcode', icon: 'app', source: 'discovered', keywords: [] },
    { id: 'app.terminal', title: 'Terminal', icon: 'app', source: 'discovered', keywords: [] },
  ];
});

/** The hook with a settled catalogue, which is the precondition for any fallback at all. */
async function mounted(query: string) {
  // `true, true` is ⌘3: a mode drawing applications is on screen *and* they are the whole
  // list. The second flag is the fallback's gate — ⌘1 passes `true, false` and gets none of
  // what this file tests, which `unified.test.tsx` asserts from the mixed list's side.
  const view = renderHook(({ q }: { q: string }) => useLauncher(q, true, true), {
    initialProps: { q: query },
  });
  // `loading` false and two rows means the browse landed: before it does, "nothing
  // matched" is not yet a fact and `wantsFallback` deliberately refuses to fire.
  await waitFor(() => expect(view.result.current.loading).toBe(false));
  return view;
}

/** One pending call for `filter`, once the 60 ms debounce has let it through. */
async function awaitCall(filter: string): Promise<Pending> {
  await waitFor(() => expect(pending.some((call) => call.filter === filter)).toBe(true));
  return pending.find((call) => call.filter === filter)!;
}

describe('while Rust has not answered yet', () => {
  it('reports loading rather than an absence, so no false "no match" is drawn', async () => {
    const view = await mounted('');
    expect(view.result.current.apps.map((app) => app.title)).toEqual(['Xcode', 'Terminal']);

    view.rerender({ q: 'ps2025' });

    // The local filter has already missed — `filterApps` is synchronous, so this is the
    // state the very next render is in, with the reply still in flight.
    await waitFor(() => expect(view.result.current.loading).toBe(true));
    expect(view.result.current.apps).toEqual([]);

    // That `loading` is what `AppList` reads *before* the query, which is why the user
    // sees "Finding your applications…" and not "No application matches “ps2025”". Held
    // open deliberately: this is the window the surface test cannot pin.
    const call = await awaitCall('ps2025');
    await act(async () => {
      call.settle([PHOTOSHOP]);
    });

    expect(view.result.current.loading).toBe(false);
    expect(view.result.current.apps.map((app) => app.title)).toEqual(['Adobe Photoshop 2025']);
  });

  it('settles on a real absence when Rust misses it too', async () => {
    const view = await mounted('');
    view.rerender({ q: 'zzz' });
    await waitFor(() => expect(view.result.current.loading).toBe(true));

    const call = await awaitCall('zzz');
    await act(async () => {
      call.settle([]);
    });

    // Settled, empty, and *not* loading — which is the only state in which `AppList` is
    // allowed to say nothing matches. A pending state that never resolved would leave the
    // list saying "finding" forever over a query that genuinely has no answer.
    expect(view.result.current.loading).toBe(false);
    expect(view.result.current.apps).toEqual([]);
  });

  it('settles rather than hanging when the command is broken', async () => {
    const view = await mounted('');
    view.rerender({ q: 'ps2025' });
    await waitFor(() => expect(view.result.current.loading).toBe(true));

    const call = await awaitCall('ps2025');
    await act(async () => {
      call.fail('action registry not registered');
      await Promise.resolve();
    });

    // The reason the rejection path tags its reply with the query: an untagged failure
    // leaves the fallback pending forever, so a build with no `list_actions` would sit on
    // "Finding your applications…" instead of saying nothing matched. A broken command is
    // a settled answer of none.
    await waitFor(() => expect(view.result.current.loading).toBe(false));
    expect(view.result.current.apps).toEqual([]);
    // And it stays the *launcher's* error-free state: `error` is the catalogue's field, and
    // a `list_actions` failure must not put a message about verbs under a heading about
    // applications (`UseLauncher.error`).
    expect(view.result.current.error).toBeNull();
  });
});

describe('`loading` is a state the hook can always leave', () => {
  it('does not stay pending when no mode drawing applications is on screen', async () => {
    // The invariant `loading`'s own comment states — "must not be a state the hook can enter
    // and never leave" — asserted rather than asserted *about*. Both effects above return
    // early on `!enabled`, so nothing can tag `ranked` while it is false; a `fallbackPending`
    // computed without an `enabled` term would therefore be true forever here, and any future
    // consumer of `loading` outside apps mode would inherit a spinner that never stops.
    //
    // The catalogue is deliberately settled *first*, with `enabled` true, because that is what
    // makes the trap reachable: `catalogue` is held across the flip on purpose (arriving back
    // must not blank the list), so after it `local` is empty, the query is non-empty and only
    // `enabled` is left to say that nothing is running.
    const view = renderHook(
      ({ q, on }: { q: string; on: boolean }) => useLauncher(q, on, true),
      { initialProps: { q: '', on: true } },
    );
    await waitFor(() => expect(view.result.current.loading).toBe(false));

    view.rerender({ q: 'zzz', on: false });

    expect(view.result.current.loading).toBe(false);
    // And no request was made for it either: the only pending calls are from before the flip.
    expect(pending.some((call) => call.filter === 'zzz')).toBe(false);
  });
});

describe('an answer that arrives for the wrong query', () => {
  it('is not drawn, even when it arrives last', async () => {
    const view = await mounted('');

    view.rerender({ q: 'ps2025' });
    const first = await awaitCall('ps2025');

    // The field moves on before the first reply lands. Two calls are genuinely in flight.
    view.rerender({ q: 'ps2026' });
    const second = await awaitCall('ps2026');

    // Out of order on purpose: the stale one resolves *after* the fresh one, which is the
    // case a plain "last write wins" gets wrong.
    //
    // Measured which gate carries this: deleting the `latest` sequence guard fails this
    // test, and deleting the query tag does not. So it is the pre-existing guard that
    // holds here, and the honest reading is that the fallback **inherits** a race defence
    // rather than needing a new one — which is the design's central claim. The next test
    // isolates what only the tag can catch. One gate, one test, each named for the gate it
    // actually exercises.
    await act(async () => {
      second.settle([]);
    });
    await act(async () => {
      first.settle([PHOTOSHOP]);
    });

    // Photoshop answers `ps2025`, and the field says `ps2026`. Drawing it would be a row
    // that does not match what is typed — DIBS-M51 criterion 5, which requires a result to
    // declare the query its rows answer precisely so this is decidable.
    expect(view.result.current.apps).toEqual([]);
    // `loading` is the assertion that actually catches the regression, and it is worth
    // saying which way round: with the guard deleted, the stale reply overwrites `ranked`
    // with a tag for `ps2025`, the tag gate then correctly refuses the rows — and the hook
    // is left *pending forever*, saying "Finding your applications…" over a query it has
    // already answered. A dropped stale reply is not the same as a hidden one.
    expect(view.result.current.loading).toBe(false);
  });

  it('is not drawn in the debounce window either, which the sequence guard cannot cover', async () => {
    const view = await mounted('');

    view.rerender({ q: 'ps2025' });
    const first = await awaitCall('ps2025');
    await act(async () => {
      first.settle([PHOTOSHOP]);
    });
    expect(view.result.current.apps.map((app) => app.title)).toEqual(['Adobe Photoshop 2025']);

    // Now type one more character. For the next ~60 ms no request is in flight at all, so
    // the `latest` counter has nothing to reject — `ranked` simply holds a valid, settled
    // answer to the query the user has just stopped typing. Only the query *tag* can tell
    // that state from a settled answer to this one.
    view.rerender({ q: 'ps2025x' });

    expect(view.result.current.apps).toEqual([]);
    expect(view.result.current.loading).toBe(true);
  });

  it('clears the held answer when the query is emptied', async () => {
    const view = await mounted('');

    view.rerender({ q: 'ps2025' });
    const first = await awaitCall('ps2025');
    await act(async () => {
      first.settle([PHOTOSHOP]);
    });
    expect(view.result.current.apps.map((app) => app.title)).toEqual(['Adobe Photoshop 2025']);

    // An empty query is "no request at all", and it must drop the held rows with it:
    // leaving them would put a fuzzy match for a deleted query above the full list.
    view.rerender({ q: '' });
    await waitFor(() =>
      expect(view.result.current.apps.map((app) => app.title)).toEqual(['Xcode', 'Terminal']),
    );
    expect(view.result.current.loading).toBe(false);
  });
});

/**
 * The same window, through the assembled surface.
 *
 * The hook test above proves `loading` is true while the reply is in flight. That is only
 * half the claim the user sees: the other half is that `AppList` reads *that* boolean and
 * draws "Finding your applications…" from it, which is a coupling between two files —
 * `useLauncher` folding `fallbackPending` into `loading`, and `AppList` checking `loading`
 * **before** the query. Each half is pinned alone (here, and by the four-empty-states test
 * in `appsBrowse.test.tsx`); neither pins the wire between them, so a refactor that stopped
 * folding, or that reordered `AppList`'s branches, would leave a user-visible flash of a
 * false absence with a green suite.
 *
 * Possible here and nowhere else only because this file holds the reply: the window lasts
 * ~60 ms of real time in `appsBrowse.test.tsx`, and a surface test that waits for it races
 * it. Held open, it is a state the test owns.
 */
describe('the false absence, through the surface', () => {
  it('says "Finding your applications…" rather than "No application matches" while Rust is answering', async () => {
    // Photoshop joins the *catalogue* here, which changes nothing about the trigger — the
    // pure function still cannot match `ps2025`, which `appsBrowse.test.tsx` pins — and makes
    // the row's icon resolve, because the double refuses `get_app_icon` for an id its
    // catalogue does not hold exactly as `AppCatalog::noun` does.
    fake.apps = [
      ...fake.apps,
      {
        id: PHOTOSHOP.id,
        title: PHOTOSHOP.title,
        icon: 'app',
        source: 'discovered',
        keywords: [],
      },
    ];
    const user = userEvent.setup();
    render(<ClipboardSurface />);
    await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(0));
    await user.keyboard('{Meta>}3{/Meta}');
    await waitFor(() =>
      expect(document.querySelector('.dibs-hub-root')).toHaveAttribute('data-mode', 'apps'),
    );
    await waitFor(() => expect(screen.getByText('Xcode')).toBeInTheDocument());

    await user.type(screen.getByLabelText('Search applications'), 'ps2025');
    const call = await awaitCall('ps2025');

    // The local filter has already missed — `filterApps` is synchronous — so this is the
    // frame in which a surface that trusted `local` alone would publish an absence.
    expect(screen.getByText('Finding your applications…')).toBeInTheDocument();
    expect(screen.queryByText(/No application matches|Nothing in Apps for/)).toBeNull();

    await act(async () => {
      call.settle([PHOTOSHOP]);
    });

    const pane = Array.from(document.querySelectorAll('.dibs-hub-main')).find(
      (el) => !el.hasAttribute('hidden'),
    )!;
    await waitFor(() =>
      expect(within(pane as HTMLElement).getByText('Adobe Photoshop 2025')).toBeInTheDocument(),
    );
    // Never shown, not merely gone: the absence copy must not have appeared and been
    // replaced, which is the flash this whole arrangement exists to prevent.
    expect(screen.queryByText(/No application matches|Nothing in Apps for/)).toBeNull();
  });
});

describe('the cap on what a fallback may append', () => {
  it('shows at most three, because the trigger does not screen the noise', async () => {
    const view = await mounted('');
    view.rerender({ q: 'ps2025' });
    const call = await awaitCall('ps2025');

    // Rust sends up to `MAX_DISCOVERED_ROWS` — twelve — and for a two-letter query a
    // measured 75 of this machine's 139 real bundles match `ps`, because `best_match`
    // searches the `app.`-prefixed id as well as the title. Taking all twelve would paste a
    // dozen strangers into a list that said "no match" a moment ago. The cap is the
    // fallback's safety property, not the trigger: 2,343 local-zero two- and three-letter
    // queries match more than three applications (`FALLBACK_ROWS`).
    await act(async () => {
      call.settle(
        Array.from({ length: 12 }, (_unused, i) => ({
          id: `app.row-${i}`,
          title: `Row ${i}`,
          alias: null,
        })),
      );
    });

    // Three, and the first three — Rust's rank order is the only order these rows have,
    // so the cap takes a prefix and never re-sorts.
    expect(view.result.current.apps.map((app) => app.title)).toEqual(['Row 0', 'Row 1', 'Row 2']);
  });
});
