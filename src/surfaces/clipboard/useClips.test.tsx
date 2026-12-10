/**
 * The list hook's two local edits around a delete you can take back (`DIBS-M55`): dropping a
 * row, and putting it back.
 *
 * Asserted at the hook because the double the surface tests run against does not emit
 * `clip:removed` for a delete, and the production app does — so the surface tests cannot see
 * the second report of one delete, which is the case the first test is about.
 */
import { act, renderHook, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('../../ipc/client', () => import('./testing'));

import { callsTo, emitMock, fake, makeClip, resetFake } from './testing';
import { MAX_FETCH, PAGE, useClips } from './useClips';

const A = makeClip({ id: 'a' });
const B = makeClip({ id: 'b' });
const C = makeClip({ id: 'c' });

beforeEach(() => {
  resetFake();
  fake.clips = [A, B, C].map((c) => ({ ...c }));
});

async function mounted(query = '') {
  const view = renderHook(({ q }: { q: string }) => useClips(q, 'exact', 'firstCopiedAt', 999), {
    initialProps: { q: query },
  });
  await waitFor(() => expect(view.result.current.loading).toBe(false));
  return view;
}

const ids = (clips: readonly { id: string }[]) => clips.map((c) => c.id);

describe('useClips around a delete', () => {
  it('counts one delete once, though the panel and Rust both report it', async () => {
    // ⌥⌫ drops the row when `delete_clip` answers, and Rust emits `clip:removed` for the same
    // id. Both reach `removeLocal`, and the count used to fall by two — the footer's "of M"
    // one low per delete, and one high again after every ⌘Z.
    const view = await mounted();
    expect(view.result.current.historyCount).toBe(3);

    act(() => view.result.current.removeLocal('b'));
    act(() => emitMock('clip:removed', { id: 'b' }));

    expect(view.result.current.historyCount).toBe(2);
    expect(ids(view.result.current.clips)).toEqual(['a', 'c']);
  });

  it('counts a second delete of a clip that came back by being copied again', async () => {
    // Copying a held clip's bytes revives the same id (`trash::revive`) and the panel hears
    // `clip:added`, not an undo. The first removal must not still be on record, or this
    // delete is taken for a second report of it and the footer keeps counting a clip that
    // is gone.
    const view = await mounted();
    act(() => view.result.current.removeLocal('b'));
    // The fake still holds `b`, which is the revived clip as the backend would list it.
    act(() => emitMock('clip:added', { ...B }));
    await waitFor(() => expect(ids(view.result.current.clips)).toEqual(['a', 'b', 'c']));
    expect(view.result.current.historyCount).toBe(3);

    act(() => view.result.current.removeLocal('b'));

    expect(view.result.current.historyCount).toBe(2);
  });

  it('puts a restored clip back where it was, without asking for the list again', async () => {
    // DIBS-M55 criterion 11's "without a refetch", at the layer that decides it.
    const view = await mounted();
    act(() => view.result.current.removeLocal('b'));
    const asked = callsTo('list_clips').length;

    act(() => view.result.current.restoreLocal([B]));

    expect(ids(view.result.current.clips)).toEqual(['a', 'b', 'c']);
    expect(view.result.current.historyCount).toBe(3);
    // Past the debounce, to be sure nothing was scheduled either.
    await new Promise((resolve) => setTimeout(resolve, 120));
    expect(callsTo('list_clips')).toHaveLength(asked);
  });

  it('asks for the list again when the clip left a different search than the one on screen', async () => {
    // A row deleted under one query is not evidence about another: membership is SQL's.
    const view = await mounted();
    act(() => view.result.current.removeLocal('b'));
    view.rerender({ q: 'zzz' });
    await waitFor(() => expect(callsTo('list_clips').at(-1)?.args.query).toBe('zzz'));
    await waitFor(() => expect(view.result.current.stale).toBe(false));
    const asked = callsTo('list_clips').length;

    act(() => view.result.current.restoreLocal([B]));

    await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(asked));
  });
});

describe('useClips when a copy lands', () => {
  it('keeps the last row the panel holds at the cap, where no next page will be asked for', async () => {
    // The reload a copy causes asked for the same limit, so the copy on top pushed the bottom
    // row out of it — and a cursor on that row was clamped onto the one above, so ↵ pasted that.
    // Short of the cap the list asks for the next page as it nears its end; at the cap it never
    // does, so there the row was always lost.
    fake.clips = Array.from({ length: MAX_FETCH + 5 }, (_, i) => makeClip({ id: `h${i}` }));
    const view = renderHook(() => useClips('', 'exact', 'firstCopiedAt', 0));
    // Polled every 5 ms rather than waitFor's 50: a hook's state changes no DOM, so waitFor only
    // looks again on its interval, and 25 pages of it were 1.3 s of this, the suite's slowest test.
    const soon = { interval: 5 };
    await waitFor(() => expect(view.result.current.clips).toHaveLength(PAGE), soon);
    for (let held = PAGE; held < MAX_FETCH; held += PAGE) {
      act(() => view.result.current.loadMore());
      await waitFor(() => expect(view.result.current.clips).toHaveLength(held + PAGE), soon);
    }
    const last = `h${MAX_FETCH - 1}`;
    expect(view.result.current.clips.at(-1)!.id).toBe(last);

    fake.clips = [makeClip({ id: 'new' }), ...fake.clips];
    act(() => emitMock('clip:added', fake.clips[0]!));

    await waitFor(() => expect(view.result.current.clips[0]!.id).toBe('new'));
    expect(callsTo('list_clips').at(-1)!.args.limit).toBe(MAX_FETCH + 1);
    expect(view.result.current.clips.at(-1)!.id).toBe(last);
  });
});

describe('useClips sort order', () => {
  it('changing sort by refetches the same query in the new order', async () => {
    // Regression: Rust read clipboard.sortBy out of band and the fetch effect did not depend on it,
    // so changing the setting left the old rows in place until an unrelated reload.
    const view = renderHook(
      ({ sort }: { sort: 'firstCopiedAt' | 'numberOfCopies' }) => useClips('same query', 'exact', sort, 999),
      { initialProps: { sort: 'firstCopiedAt' as 'firstCopiedAt' | 'numberOfCopies' } },
    );
    await waitFor(() => expect(view.result.current.loading).toBe(false));
    const before = callsTo('list_clips').length;

    view.rerender({ sort: 'numberOfCopies' });

    await waitFor(() => expect(callsTo('list_clips').length).toBeGreaterThan(before));
    expect(callsTo('list_clips').at(-1)?.args).toMatchObject({
      query: 'same query',
      mode: 'exact',
      sort: 'numberOfCopies',
    });
  });
});
