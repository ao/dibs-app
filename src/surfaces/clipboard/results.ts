/**
 * Candidates → what the two lists actually draw.
 *
 * Kept pure and separate from the surface because ordering is the part of a
 * clipboard manager users notice instantly and tests notice never: pinned
 * clips above history, best match first while searching, and the backend's own
 * sort (`clipboard.sortBy`) preserved exactly when there is nothing to rank by.
 */
import type { Clip } from '@dibs/api';
import { clipLabel } from './format';
import type { Matcher, Span } from './search';

export interface RankedClip {
  readonly clip: Clip;
  /** Match spans within `clip.previewText`. */
  readonly spans: readonly Span[];
  /**
   * Match spans within the clip's *name*, when it has one.
   *
   * A separate array rather than one offset into a concatenation, because the
   * row draws the two in different elements — the name as the headline, the
   * content muted underneath it.
   */
  readonly labelSpans: readonly Span[];
}

const NO_SPANS: readonly Span[] = [];

export interface Results {
  /** Pinned matches, for the pinned section. */
  readonly pinned: readonly RankedClip[];
  /** Everything else, for the main list. */
  readonly unpinned: readonly RankedClip[];
  readonly matchedCount: number;
}

const EMPTY: Results = { pinned: [], unpinned: [], matchedCount: 0 };

export function rankClips(
  clips: readonly Clip[],
  matcher: Matcher | null,
  /**
   * True for an empty query. The backend already applied `clipboard.sortBy`;
   * re-sorting by a score every clip ties on would destroy that order for no
   * reason.
   */
  preserveBackendOrder: boolean,
): Results {
  if (matcher === null) return EMPTY;

  const scored: { ranked: RankedClip; score: number; matched: boolean; index: number }[] = [];

  clips.forEach((clip, index) => {
    const match = matcher(clip.previewText);

    /**
     * A named clip has to be findable by the name the user gave it.
     *
     * Naming a token "Prod deploy token" and then not being able to type "prod
     * deploy" to reach it would make the name decoration rather than a feature —
     * and the name is the one string in a clip the user chose themselves, so it
     * is the string they are most likely to search for.
     */
    const label = clipLabel(clip);
    const labelMatch = label === null ? null : matcher(label);

    // **Not dropped when the local matcher misses.**
    //
    // It used to `return` here, on the assumption that the renderer could re-derive what the
    // backend had decided. That assumption died with the search rewrite: Rust now matches over
    // the clip's **full text, up to 128 KiB**, while this matcher only ever sees the 4 KB
    // `previewText`. So a word 5 KB into a document comes back over IPC as a genuine hit and a
    // `return` here would *hide the row the user searched for* — the same defect the rewrite
    // was for, moved one layer up.
    //
    // The row is kept with no spans and a zero score. The consequence is deliberate and worth
    // stating: such a row draws without a highlight, because there is nothing in the preview to
    // highlight. Highlighting is now decoration over an answer Rust already gave, rather than
    // the thing that decides membership.
    scored.push({
      ranked: {
        clip,
        spans: match?.spans ?? NO_SPANS,
        labelSpans: labelMatch?.spans ?? NO_SPANS,
      },
      // The better of the two. No bonus for the name: it already wins on merit
      // most of the time (it is short, so a match covers more of it), and an
      // invented multiplier is a number nobody can justify later.
      score: Math.max(match?.score ?? 0, labelMatch?.score ?? 0),
      /**
       * Whether the local matcher could explain this row at all.
       *
       * Load-bearing since rows stopped being dropped, and it is not the same question as
       * "is the score high". `search.ts` documents its score as **signed** — a scattered
       * subsequence in a long string scores *negative* — so a kept non-match sitting at 0
       * outranked a genuine fuzzy hit, and the CJK fixture's row stopped being first for a
       * query that only it matched. Sorting on `matched` before `score` is what keeps
       * "explained by the preview" ahead of "matched somewhere Rust can see and we cannot".
       */
      matched: match !== null || labelMatch !== null,
      index,
    });
  });

  if (!preserveBackendOrder) {
    // Matched first, then by score, then by original index — stable, so the list does not
    // reshuffle between keystrokes that score identically. The `matched` term has to come
    // first because the score is signed; see its comment above.
    scored.sort(
      (a, b) =>
        Number(b.matched) - Number(a.matched) || b.score - a.score || a.index - b.index,
    );
  }

  const pinned: RankedClip[] = [];
  const unpinned: RankedClip[] = [];
  for (const { ranked } of scored) {
    (ranked.clip.pinned ? pinned : unpinned).push(ranked);
  }

  return { pinned, unpinned, matchedCount: scored.length };
}
