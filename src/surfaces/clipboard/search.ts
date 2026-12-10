/**
 * Search matching for the clipboard list: the four modes from the parity
 * matrix (§7.3) plus the highlight spans the rows draw.
 *
 * Why this lives in the UI at all. `list_clips` narrows; it does not return
 * spans, and the frozen `Clip` contract has no field for them. So the surface
 * recomputes the match over `previewText` for the rows it is about to draw —
 * cheap, and it keeps the highlight guaranteed-consistent with what the user
 * typed rather than trusting a second implementation to agree.
 *
 * ## Index space
 *
 * Spans are UTF-16 code-unit offsets, because that is what `String.slice`
 * takes and the renderer has to slice. Real clipboard content is full of
 * astral-plane characters (the emoji fixture), so every matcher runs its
 * output through `expandToWholeCodePoints` — a span boundary is never allowed
 * to fall between a surrogate pair, which is how you get U+FFFD confetti in a
 * clipboard manager.
 *
 * Case folding uses `foldPreservingLength` rather than `toLowerCase()` for the
 * same reason: `'İ'.toLowerCase()` is *two* code units, and a fold that
 * changes length silently shifts every span after it.
 */

export type SearchMode = 'exact' | 'fuzzy' | 'regex' | 'mixed';
export type ClipSort = 'lastCopiedAt' | 'firstCopiedAt' | 'numberOfCopies';

/** The setting and request use this one closed order vocabulary. */
export const CLIP_SORTS = ['lastCopiedAt', 'firstCopiedAt', 'numberOfCopies'] as const;

export function isClipSort(value: unknown): value is ClipSort {
  return typeof value === 'string' && (CLIP_SORTS as readonly string[]).includes(value);
}

/** Cycle order for the mode chip, and the schema's enum order (§7.3). */
export const SEARCH_MODES = ['exact', 'fuzzy', 'regex', 'mixed'] as const;

export function isSearchMode(value: unknown): value is SearchMode {
  return typeof value === 'string' && (SEARCH_MODES as readonly string[]).includes(value);
}

/** Half-open `[start, end)` range of UTF-16 code units. */
export interface Span {
  readonly start: number;
  readonly end: number;
}

export interface Match {
  readonly spans: readonly Span[];
  /** Higher sorts first. Comparable only within one matcher. */
  readonly score: number;
}

/** Returns `null` when the haystack does not match at all. */
export type Matcher = (haystack: string) => Match | null;

export type MatcherResult =
  | { readonly ok: true; readonly matcher: Matcher; readonly matchesEverything: boolean }
  | { readonly ok: false; readonly error: string };

/**
 * Fuzzy candidate starts to try before giving up on finding a better cluster.
 * Bounds the cost on a pathological haystack (the 8 KB fixture) without
 * changing the answer for anything a human typed.
 */
const MAX_FUZZY_STARTS = 32;

/** Base scores, so `mixed` ranks a literal hit above a scattered one. */
const EXACT_BASE = 1000;
const REGEX_BASE = 500;

/**
 * Lowercase without changing the code-unit length.
 *
 * A handful of code points lowercase to a different length (`İ` → `i̇`).
 * `toLowerCase()` on the whole string would therefore desynchronise every
 * index after such a character from the original — so those code points are
 * left in their original case instead. They then simply fail to match
 * case-insensitively, which is a far smaller bug than a shifted highlight.
 */
export function foldPreservingLength(text: string): string {
  // Fast path: the overwhelmingly common case is that nothing changes length.
  const naive = text.toLowerCase();
  if (naive.length === text.length) return naive;

  let out = '';
  for (const codePoint of text) {
    const lower = codePoint.toLowerCase();
    out += lower.length === codePoint.length ? lower : codePoint;
  }
  return out;
}

function isHighSurrogate(unit: number): boolean {
  return unit >= 0xd800 && unit <= 0xdbff;
}

function isLowSurrogate(unit: number): boolean {
  return unit >= 0xdc00 && unit <= 0xdfff;
}

/**
 * Nudge span boundaries outward so neither end splits a surrogate pair.
 * Every matcher's last step.
 */
export function expandToWholeCodePoints(text: string, spans: readonly Span[]): Span[] {
  return spans.map(({ start, end }) => {
    let s = start;
    let e = end;
    if (s > 0 && isLowSurrogate(text.charCodeAt(s)) && isHighSurrogate(text.charCodeAt(s - 1))) s -= 1;
    if (e < text.length && isLowSurrogate(text.charCodeAt(e)) && isHighSurrogate(text.charCodeAt(e - 1))) e += 1;
    return { start: s, end: e };
  });
}

/** Merge overlapping and touching spans so the renderer emits one `<mark>`. */
export function mergeSpans(spans: readonly Span[]): Span[] {
  if (spans.length === 0) return [];
  const sorted = [...spans].sort((a, b) => a.start - b.start || a.end - b.end);
  const out: Span[] = [];
  for (const span of sorted) {
    const last = out[out.length - 1];
    if (last && span.start <= last.end) {
      if (span.end > last.end) out[out.length - 1] = { start: last.start, end: span.end };
    } else {
      out.push({ start: span.start, end: span.end });
    }
  }
  return out;
}

function finish(text: string, spans: readonly Span[], score: number): Match {
  return { spans: mergeSpans(expandToWholeCodePoints(text, spans)), score };
}

const MATCH_EVERYTHING: Match = { spans: [], score: 0 };

/**
 * Compile a query once per keystroke, then run it over every candidate.
 *
 * Returns a result rather than throwing: an in-progress regex like `(` is the
 * normal state of a user typing one, and it has to render as a hint in the
 * footer, not as a crashed panel.
 */
export function createMatcher(mode: SearchMode, query: string): MatcherResult {
  const trimmed = query.trim();
  if (trimmed === '') {
    return { ok: true, matcher: () => MATCH_EVERYTHING, matchesEverything: true };
  }

  switch (mode) {
    case 'exact':
      return { ok: true, matcher: exactMatcher(trimmed), matchesEverything: false };
    case 'regex':
      return compileRegexMatcher(trimmed);
    case 'fuzzy':
      return { ok: true, matcher: fuzzyMatcher(trimmed), matchesEverything: false };
    case 'mixed':
      return { ok: true, matcher: mixedMatcher(trimmed), matchesEverything: false };
  }
}

/** Every literal occurrence, case-insensitively. */
function exactMatcher(query: string): Matcher {
  const needle = foldPreservingLength(query);
  return (haystack) => {
    const hay = foldPreservingLength(haystack);
    const spans: Span[] = [];
    let from = 0;
    for (;;) {
      const at = hay.indexOf(needle, from);
      if (at === -1) break;
      spans.push({ start: at, end: at + needle.length });
      from = at + needle.length;
    }
    if (spans.length === 0) return null;
    const first = spans[0]!.start;
    return finish(haystack, spans, EXACT_BASE - Math.min(first, 2000) * 0.1 + spans.length);
  };
}

function compileRegexMatcher(query: string): MatcherResult {
  let re: RegExp;
  try {
    // No `u` flag: it rejects patterns a user reasonably types (`\d+%` is
    // fine, but a stray `\p` or an unescaped `{` becomes a hard error), and a
    // search box should be forgiving.
    re = new RegExp(query, 'gi');
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : String(err) };
  }

  return {
    ok: true,
    matchesEverything: false,
    matcher: (haystack) => {
      re.lastIndex = 0;
      const spans: Span[] = [];
      for (;;) {
        const m = re.exec(haystack);
        if (m === null) break;
        // A zero-width match (`a*`, `^`) would loop forever on the same index.
        if (m[0].length === 0) {
          re.lastIndex += 1;
          if (re.lastIndex > haystack.length) break;
          continue;
        }
        spans.push({ start: m.index, end: m.index + m[0].length });
        if (spans.length > 500) break; // Highlighting more than this is noise.
      }
      if (spans.length === 0) return null;
      return finish(haystack, spans, REGEX_BASE - Math.min(spans[0]!.start, 2000) * 0.1);
    },
  };
}

/**
 * `mixed` = the phrase if you typed one, otherwise the letters.
 *
 * Maccy's own "mixed" mode is a literal-then-fuzzy fallback; keeping the exact
 * base score means a clip containing the phrase always outranks one that only
 * happens to contain the letters, which is the behaviour that makes the mode
 * worth having.
 */
function mixedMatcher(query: string): Matcher {
  const exact = exactMatcher(query);
  const fuzzy = fuzzyMatcher(query);
  return (haystack) => exact(haystack) ?? fuzzy(haystack);
}

function isWordChar(ch: string): boolean {
  return /[\p{L}\p{N}]/u.test(ch);
}

/**
 * Subsequence match, scored.
 *
 * Whitespace is stripped from the needle so "ret fn" finds `retry function`
 * without the space having to appear.
 */
function fuzzyMatcher(query: string): Matcher {
  const needle = foldPreservingLength(query).replace(/\s+/g, '');
  if (needle === '') return () => MATCH_EVERYTHING;

  const firstChar = needle[0]!;

  return (haystack) => {
    const hay = foldPreservingLength(haystack);
    const occurrences = indexOccurrences(hay);

    const starts = occurrences.get(firstChar);
    if (!starts) return null;

    let best: number[] | null = null;
    let bestScore = -Infinity;

    for (let i = 0; i < starts.length && i < MAX_FUZZY_STARTS; i++) {
      const positions = greedyForward(occurrences, needle, starts[i]!);
      if (!positions) break; // Later starts can only fail too.
      const score = scoreFuzzy(haystack, hay, positions);
      if (score > bestScore) {
        bestScore = score;
        best = positions;
      }
    }

    if (!best) return null;
    return finish(
      haystack,
      best.map((start) => ({ start, end: start + 1 })),
      bestScore,
    );
  };
}

/** char → ascending code-unit indices. Built once per haystack, O(n). */
function indexOccurrences(hay: string): Map<string, number[]> {
  const map = new Map<string, number[]>();
  for (let i = 0; i < hay.length; i++) {
    const ch = hay.charAt(i);
    const list = map.get(ch);
    if (list) list.push(i);
    else map.set(ch, [i]);
  }
  return map;
}

/** Smallest index in the ascending list that is strictly greater than `after`. */
function firstAfter(list: readonly number[], after: number): number | null {
  let lo = 0;
  let hi = list.length;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (list[mid]! <= after) lo = mid + 1;
    else hi = mid;
  }
  return lo < list.length ? list[lo]! : null;
}

/** The tightest match that starts exactly at `start`, or `null`. */
function greedyForward(
  occurrences: Map<string, number[]>,
  needle: string,
  start: number,
): number[] | null {
  const positions = [start];
  let prev = start;
  for (let k = 1; k < needle.length; k++) {
    const list = occurrences.get(needle.charAt(k));
    if (!list) return null;
    const next = firstAfter(list, prev);
    if (next === null) return null;
    positions.push(next);
    prev = next;
  }
  return positions;
}

/**
 * Rewards what a human reads as a good match: contiguous runs, hits on word
 * and camelCase boundaries, and an early start.
 */
function scoreFuzzy(original: string, folded: string, positions: readonly number[]): number {
  let score = 0;

  for (let k = 0; k < positions.length; k++) {
    const at = positions[k]!;

    if (at === 0) score += 12;
    else if (!isWordChar(folded.charAt(at - 1))) score += 8;
    else if (original.charAt(at) !== folded.charAt(at)) score += 6; // camelCase hump

    if (k > 0) {
      const gap = at - positions[k - 1]! - 1;
      if (gap === 0) score += 10;
      else score -= Math.min(gap, 20);
    }
  }

  // Prefer an earlier start, and a match that fills more of a short clip over
  // the same match buried in a long one.
  score -= Math.min(positions[0]!, 400) * 0.1;
  score += (positions.length / Math.max(folded.length, 1)) * 8;

  return score;
}
