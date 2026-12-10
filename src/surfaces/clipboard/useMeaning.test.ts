/**
 * `useMeaning` follows its clips between searches.
 *
 * The group's rows come from a `semantic_search` reply. Before this the hook subscribed to
 * nothing, so after ⌥⌫, ⌥S, a rename or Clear history the group kept the clip as the reply had
 * it — a hidden clip's text stayed on screen until the query changed. These hold the hook's half:
 * it hears `clip:*` without asking Rust again, a Clear takes every clip out and asks again for the
 * ones that survived it, and a reply that was already on its way when a clip was hidden does not
 * bring it back.
 */
import { act, renderHook, waitFor } from '@testing-library/react';
import type { Clip } from '@dibs/api';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const { search } = vi.hoisted(() => ({ search: vi.fn() }));

vi.mock('../../ipc/client', () => import('./testing'));
vi.mock('./recallIpc', () => ({ semanticSearch: (query: string) => search(query) }));

import type { SemanticResults } from './recallIpc';
import { emitMock, makeClip, resetFake } from './testing';
import { useMeaning } from './useMeaning';

const A = makeClip({ id: 'a', previewText: 'automobile cover' });
const B = makeClip({ id: 'b', previewText: 'vehicle policy' });

function results(clips: Clip[]): SemanticResults {
  return { matches: clips.map((clip) => ({ clip, score: 0.02, why: ['meaning'] })), filters: [] };
}

function ids(answer: SemanticResults | null): string[] | null {
  return answer === null ? null : answer.matches.map((m) => m.clip.id);
}

beforeEach(() => {
  resetFake();
  search.mockReset();
});

describe('useMeaning', () => {
  it('the group follows a delete without a new search', async () => {
    search.mockResolvedValue(results([A, B]));
    const { result } = renderHook(() => useMeaning('car insurance', true));
    await waitFor(() => expect(ids(result.current)).toEqual(['a', 'b']));

    act(() => emitMock('clip:removed', { id: 'a' }));

    expect(ids(result.current)).toEqual(['b']);
    // Followed, not re-asked: the group patches what it holds, and Rust is asked once per query.
    expect(search).toHaveBeenCalledTimes(1);
  });

  it('clearing the history drops its clips at once, then asks again for the ones that survived', async () => {
    // Review M3. A Clear keeps pinned clips by default, and they vanished from the group until the
    // query changed. The event does not say which clear it was — "Erase everything now" takes the
    // pinned ones too — so the group shows none of them at once, and then what Rust still finds.
    const pinned = { ...A, pinned: true };
    search.mockResolvedValueOnce(results([pinned, B])).mockResolvedValueOnce(results([pinned]));
    const { result } = renderHook(() => useMeaning('car insurance', true));
    await waitFor(() => expect(ids(result.current)).toEqual(['a', 'b']));

    act(() => emitMock('history:cleared', null));

    expect(ids(result.current)).toEqual([]);
    await waitFor(() => expect(ids(result.current)).toEqual(['a']));
    expect(search).toHaveBeenCalledTimes(2);
  });

  it('a reply already on its way when a clip is hidden does not bring it back', async () => {
    // Rust ran the scan before the hide, so its reply still holds the clip as it was. The events
    // heard since the request went out are applied to the reply before it is shown — the same
    // patch, so the privacy rule is one rule and not two.
    let reply: (answer: SemanticResults) => void = () => {};
    search.mockImplementation(() => new Promise<SemanticResults>((resolve) => (reply = resolve)));
    const { result } = renderHook(() => useMeaning('car insurance', true));
    await waitFor(() => expect(search).toHaveBeenCalledTimes(1));

    act(() => emitMock('clip:updated', { ...A, meta: { secret: true } }));
    await act(async () => reply(results([A, B])));

    expect(ids(result.current)).toEqual(['b']);
  });
});
