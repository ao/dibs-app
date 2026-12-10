/**
 * Turning a clip's text plus its match spans into something a 44px row can
 * draw.
 *
 * Two jobs, both pure so they can be tested without a DOM:
 *
 * 1. `segmentize` — interleave matched and unmatched runs.
 * 2. `clampForRow` — bound how much text a row renders, and *scroll the window
 *    to the match* when the match is past the clamp. A row that says
 *    `Lorem ipsum dolor…` when you searched for a word 4 KB in tells you
 *    nothing about why it matched; showing `…the word you typed…` tells you
 *    everything. This is the one legitimate place to truncate (§15.5.7) — the
 *    preview pane never does.
 */
import { expandToWholeCodePoints, mergeSpans, type Span } from './search';

/** How much of a clip a single row is willing to render. */
export const ROW_TEXT_CLAMP = 320;

/** Context kept before a match when the window has to scroll to reach it. */
const LEAD_IN = 32;

export interface Segment {
  readonly text: string;
  readonly matched: boolean;
}

/**
 * Split `text` at every span boundary. Spans must be non-overlapping and
 * ascending — `mergeSpans` guarantees both.
 */
export function segmentize(text: string, spans: readonly Span[]): Segment[] {
  if (spans.length === 0) return text === '' ? [] : [{ text, matched: false }];

  const out: Segment[] = [];
  let at = 0;
  for (const span of spans) {
    const start = Math.max(at, Math.min(span.start, text.length));
    const end = Math.max(start, Math.min(span.end, text.length));
    if (start > at) out.push({ text: text.slice(at, start), matched: false });
    if (end > start) out.push({ text: text.slice(start, end), matched: true });
    at = end;
  }
  if (at < text.length) out.push({ text: text.slice(at), matched: false });
  return out;
}

/**
 * Cut a span list at `at`, returning the spans before it and the spans after
 * it rebased to zero.
 *
 * Used by file rows, which render the directory and the basename as separate
 * elements so the *directory* is what gets truncated. Ellipsising the end of a
 * path — which is what a single element would do — hides the filename, i.e. the
 * only part the user is looking for.
 */
export function splitSpans(spans: readonly Span[], at: number): [Span[], Span[]] {
  const before: Span[] = [];
  const after: Span[] = [];
  for (const span of spans) {
    if (span.start < at) before.push({ start: span.start, end: Math.min(span.end, at) });
    if (span.end > at) after.push({ start: Math.max(span.start, at) - at, end: span.end - at });
  }
  return [before, after];
}

export interface ClampedRow {
  readonly text: string;
  readonly spans: readonly Span[];
  /** True when `text` starts mid-clip, so the row can draw a leading `…`. */
  readonly leadingEllipsis: boolean;
}

/**
 * Nudge an offset off a surrogate-pair boundary, outward.
 * `dir` is -1 for a start offset and +1 for an end offset.
 */
function safeOffset(text: string, at: number, dir: -1 | 1): number {
  if (at <= 0 || at >= text.length) return Math.max(0, Math.min(at, text.length));
  const unit = text.charCodeAt(at);
  const isLowSurrogate = unit >= 0xdc00 && unit <= 0xdfff;
  const prev = text.charCodeAt(at - 1);
  const isHighSurrogate = prev >= 0xd800 && prev <= 0xdbff;
  return isLowSurrogate && isHighSurrogate ? at + dir : at;
}

export function clampForRow(
  text: string,
  spans: readonly Span[],
  max: number = ROW_TEXT_CLAMP,
): ClampedRow {
  if (text.length <= max) return { text, spans, leadingEllipsis: false };

  const first = spans[0];
  // Only scroll the window when the match would otherwise be off the end.
  const needsScroll = first !== undefined && first.start > max - LEAD_IN;
  const rawStart = needsScroll ? Math.max(0, first.start - LEAD_IN) : 0;
  const start = safeOffset(text, rawStart, -1);
  const end = safeOffset(text, Math.min(text.length, start + max), 1);

  const shifted: Span[] = [];
  for (const span of spans) {
    if (span.end <= start || span.start >= end) continue;
    shifted.push({
      start: Math.max(span.start, start) - start,
      end: Math.min(span.end, end) - start,
    });
  }

  const sliced = text.slice(start, end);
  return {
    text: sliced,
    spans: mergeSpans(expandToWholeCodePoints(sliced, shifted)),
    leadingEllipsis: start > 0,
  };
}
