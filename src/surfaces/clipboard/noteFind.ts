/**
 * ⌘F inside one note: where the matches are, which one is current, and where to scroll.
 *
 * A note is the one thing in Dibs long enough to need finding *within*. The list's own
 * search finds the note; this finds the line. Tinycast has neither (`⌘F Find in Floating
 * Notes`, open, no maintainer reply), so a user who wants the sentence about the token has
 * to read the whole note.
 *
 * ## Why it reuses the list's folding, not `toLowerCase()`
 *
 * Every offset here becomes either a `<mark>` in the highlight mirror or a
 * `setSelectionRange` on the textarea, so an offset that is off by one paints the wrong
 * characters. A handful of code points lowercase to a *different length* (`İ` → `i̇`), which
 * desynchronises every index after them — so this uses `foldPreservingLength` from
 * `search.ts`, the same function the clip matcher uses, for the same reason. Those code
 * points then simply fail to match case-insensitively, which is a much smaller bug than a
 * highlight over the wrong word.
 *
 * ## Why the match list is capped
 *
 * A one-character query over a long note matches thousands of times, and every match is a
 * DOM node in the mirror. Nothing on screen needs more than a count and the current hit, so
 * the list stops at `FIND_MATCH_CAP` and says so in the count.
 *
 * Pure — the component holds the query and the index and does nothing else — so the
 * wrapping, the counting and the scroll arithmetic are all assertable without a DOM.
 */
import { expandToWholeCodePoints, foldPreservingLength, type Span } from './search';

/** As many matches as the find bar will track. Past this the count reads `1 of 1000+`. */
export const FIND_MATCH_CAP = 1000;

export interface FindResult {
  /** Non-overlapping, ascending, at most `FIND_MATCH_CAP` of them. */
  readonly matches: readonly Span[];
  /** True when the note has more matches than the cap. */
  readonly truncated: boolean;
}

const NOTHING: FindResult = { matches: [], truncated: false };

/**
 * Every literal occurrence of `query` in `text`, case-insensitively.
 *
 * Literal, not fuzzy and not regex, unlike the clip search — which is deliberate. ⌘F in a
 * note is "take me to the word I can see in my head", and a fuzzy find bar answers a
 * different question by matching things the user did not type. The query is used exactly as
 * given, including trailing spaces: in prose `the ` and `the` are different searches.
 */
export function findInNote(text: string, query: string): FindResult {
  if (query === '' || text === '') return NOTHING;

  const needle = foldPreservingLength(query);
  const hay = foldPreservingLength(text);
  const found: Span[] = [];
  let from = 0;
  for (;;) {
    const at = hay.indexOf(needle, from);
    if (at === -1) break;
    if (found.length === FIND_MATCH_CAP) {
      return { matches: expandToWholeCodePoints(text, found), truncated: true };
    }
    found.push({ start: at, end: at + needle.length });
    // Non-overlapping: `aa` in `aaaa` is two hits, not three. Stepping by one would make
    // ⌘G walk through hits that visually overlap, which reads as the same hit twice.
    from = at + needle.length;
  }

  if (found.length === 0) return NOTHING;
  return { matches: expandToWholeCodePoints(text, found), truncated: false };
}

/**
 * The index to move to, wrapping at both ends. `-1` when there is nothing to move to.
 *
 * Wrapping rather than stopping, because a find bar that goes dead at the last match makes
 * the user guess whether there are no more matches or the key stopped working.
 */
export function stepIndex(count: number, current: number, delta: number): number {
  if (count <= 0) return -1;
  return (((current + delta) % count) + count) % count;
}

/**
 * The first match at or after `caret`, wrapping to the first match. `-1` when there are
 * none.
 *
 * This is what makes opening the find bar land on the hit *below where you were reading*
 * rather than at the top of the note.
 */
export function firstIndexFrom(matches: readonly Span[], caret: number): number {
  if (matches.length === 0) return -1;
  for (let i = 0; i < matches.length; i += 1) {
    if (matches[i]!.start >= caret) return i;
  }
  return 0;
}

/**
 * What the find bar says: `3 of 12`, `1 of 1000+`, `No matches`, or nothing at all.
 *
 * A string rather than a component, so the exact words are pinned by a test. The count is
 * the whole feedback loop of a find bar — Tinycast's absent ⌘F is one thing, but a ⌘F with
 * no count is a key that appears not to have worked when the match is off screen.
 */
export function findStatus(result: FindResult, current: number, query: string): string {
  if (query === '') return '';
  if (result.matches.length === 0) return 'No matches';
  const total = result.truncated ? `${FIND_MATCH_CAP}+` : String(result.matches.length);
  const at = current < 0 ? 1 : current + 1;
  return `${at} of ${total}`;
}

/** Which logical line an offset falls on, counting from zero. */
export function lineIndexAt(text: string, offset: number): number {
  const upto = Math.max(0, Math.min(offset, text.length));
  let lines = 0;
  for (let i = 0; i < upto; i += 1) {
    if (text.charCodeAt(i) === 10) lines += 1;
  }
  return lines;
}

/** One line of breathing room above or below the hit, so it is not flush against an edge. */
const SCROLL_MARGIN_LINES = 1;

/**
 * Where to scroll the body so the match's line is on screen — or `scrollTop` unchanged when
 * it already is.
 *
 * Arithmetic, in a pure function, for the reason `textMetrics` gives: a scroll position is a
 * number derived from a font and a viewport, and getting it wrong is invisible in a
 * screenshot and obvious in use.
 *
 * It assumes one visual row per logical line, which soft wrapping makes false for long
 * lines. That is why this is a *nudge* rather than a guarantee: the browser's own caret
 * scrolling finishes the job the moment focus returns to the field, and being approximately
 * right beats not scrolling at all when the hit is two hundred lines down.
 */
export function scrollTopFor(
  lineIndex: number,
  lineHeight: number,
  clientHeight: number,
  scrollTop: number,
): number {
  if (!(lineHeight > 0) || !(clientHeight > 0)) return scrollTop;
  const margin = lineHeight * SCROLL_MARGIN_LINES;
  const top = lineIndex * lineHeight;
  if (top - margin < scrollTop) return Math.max(0, top - margin);
  const bottom = top + lineHeight + margin;
  if (bottom > scrollTop + clientHeight) return bottom - clientHeight;
  return scrollTop;
}
