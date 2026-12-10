import { describe, expect, it } from 'vitest';
import { rankClips } from './results';
import { createMatcher, type Matcher } from './search';
import { makeClip } from './testing';

function matcher(mode: Parameters<typeof createMatcher>[0], query: string): Matcher {
  const compiled = createMatcher(mode, query);
  if (!compiled.ok) throw new Error(compiled.error);
  return compiled.matcher;
}

const alpha = makeClip({ id: 'a', previewText: 'alpha' });
const beta = makeClip({ id: 'b', previewText: 'beta' });
const gamma = makeClip({ id: 'g', previewText: 'gamma' });
const pinnedDelta = makeClip({ id: 'd', previewText: 'delta', pinned: true });

describe('rankClips', () => {
  it('separates pinned clips from history', () => {
    const results = rankClips([alpha, pinnedDelta, beta], matcher('fuzzy', ''), true);
    expect(results.pinned.map((r) => r.clip.id)).toEqual(['d']);
    expect(results.unpinned.map((r) => r.clip.id)).toEqual(['a', 'b']);
    expect(results.matchedCount).toBe(3);
  });

  // `clipboard.sortBy` is applied by SQL. Re-sorting an unfiltered list by a
  // score every clip ties on would throw that ordering away.
  it('preserves the backend ordering when there is no query', () => {
    const results = rankClips([gamma, alpha, beta], matcher('fuzzy', ''), true);
    expect(results.unpinned.map((r) => r.clip.id)).toEqual(['g', 'a', 'b']);
  });

  it('ranks by match quality when there is a query', () => {
    const exactHit = makeClip({ id: 'exact', previewText: 'ret' });
    const scattered = makeClip({ id: 'scattered', previewText: 'rrrrrrrrrrrrrrrreeeeeeeeeeeeeetttt' });
    const results = rankClips([scattered, exactHit], matcher('fuzzy', 'ret'), false);
    expect(results.unpinned.map((r) => r.clip.id)).toEqual(['exact', 'scattered']);
  });

  it('keeps every clip the backend returned, and ranks the one that matched first', () => {
    // The premise here used to be "drops non-matching clips", and it was right when the backend
    // sent 5,000 unfiltered rows and this function was the filter. It is wrong now.
    //
    // `store::search` matches over the clip's **full text, up to 128 KiB**, while this matcher
    // only ever sees the 4 KB `previewText`. So `match === null` no longer means "not a match" —
    // it can mean "matched 5 KB in, where the preview does not reach". Dropping the row would
    // hide the clip the user searched for, which is the defect the search rewrite existed to
    // fix, moved one layer up.
    //
    // Filtering is Rust's job; ranking and highlighting are this function's.
    const results = rankClips([alpha, beta, gamma], matcher('exact', 'alp'), false);
    expect(results.matchedCount).toBe(3);
    expect(results.unpinned[0]!.clip.id).toBe('a');
    expect(results.unpinned[0]!.spans.length).toBeGreaterThan(0);
    // And the rows the local matcher could not explain are kept, unhighlighted.
    expect(results.unpinned.slice(1).every((r) => r.spans.length === 0)).toBe(true);
  });

  it('carries the spans each row needs to highlight', () => {
    const results = rankClips([alpha], matcher('exact', 'lph'), false);
    const entry = results.unpinned[0]!;
    expect(entry.spans).toEqual([{ start: 1, end: 4 }]);
  });

  it('is stable for equal scores', () => {
    const first = makeClip({ id: 'one', previewText: 'same' });
    const second = makeClip({ id: 'two', previewText: 'same' });
    const results = rankClips([first, second], matcher('exact', 'same'), false);
    expect(results.unpinned.map((r) => r.clip.id)).toEqual(['one', 'two']);
  });

  it('returns nothing when the pattern failed to compile', () => {
    expect(rankClips([alpha], null, false)).toEqual({ pinned: [], unpinned: [], matchedCount: 0 });
  });

  /**
   * A clip's *name* is searchable too.
   *
   * It is the one string in a clip the user wrote themselves, so it is the one
   * they are most likely to type — and a name you cannot search for makes naming
   * decoration rather than a feature. The spans come back in their own array
   * because the row draws the name and the content in different elements.
   */
  describe('a clip’s name', () => {
    const token = makeClip({
      id: 'tok',
      previewText: 'sk-live-8f2b91c04ad7e6',
      meta: { label: 'Prod deploy token' },
    });

    it('ranks a name match above a clip the matcher cannot explain', () => {
      // Naming is only a feature if the name is searchable, and this is the renderer's half of
      // that. Rust's half is the label being in the search index at all — without it the clip
      // never arrives here, which is a regression this test cannot see and `search.rs` owns.
      const results = rankClips([alpha, token], matcher('exact', 'deploy'), false);
      expect(results.unpinned[0]!.clip.id).toBe('tok');
      expect(results.unpinned[0]!.labelSpans.length).toBeGreaterThan(0);
    });

    it('reports the match spans against the name, not the content', () => {
      const entry = rankClips([token], matcher('exact', 'deploy'), false).unpinned[0]!;
      expect(entry.labelSpans).toEqual([{ start: 5, end: 11 }]);
      expect(entry.spans).toEqual([]);
    });

    it('still matches on the content, and reports those spans separately', () => {
      const entry = rankClips([token], matcher('exact', 'sk-live'), false).unpinned[0]!;
      expect(entry.spans).toEqual([{ start: 0, end: 7 }]);
      expect(entry.labelSpans).toEqual([]);
    });

    it('scores on whichever of the two matched better', () => {
      // 'tok' is a run of three in a 17-character name and a scattered fuzzy
      // match in the content; the name has to be allowed to carry the score, or
      // naming a clip would push it *down* the results.
      const noisy = makeClip({ id: 'noisy', previewText: 'ttttoooookkkk' });
      const results = rankClips([noisy, token], matcher('fuzzy', 'tok'), false);
      expect(results.unpinned[0]!.clip.id).toBe('tok');
    });

    it('leaves an unnamed clip’s spans exactly as before', () => {
      const entry = rankClips([alpha], matcher('exact', 'lph'), false).unpinned[0]!;
      expect(entry.spans).toEqual([{ start: 1, end: 4 }]);
      expect(entry.labelSpans).toEqual([]);
    });
  });
});
