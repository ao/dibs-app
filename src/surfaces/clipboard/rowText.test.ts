import { describe, expect, it } from 'vitest';
import { clampForRow, ROW_TEXT_CLAMP, segmentize, splitSpans } from './rowText';

describe('segmentize', () => {
  it('returns one unmatched segment when there are no spans', () => {
    expect(segmentize('hello', [])).toEqual([{ text: 'hello', matched: false }]);
  });

  it('interleaves matched and unmatched runs', () => {
    expect(segmentize('abcdef', [{ start: 1, end: 3 }, { start: 4, end: 5 }])).toEqual([
      { text: 'a', matched: false },
      { text: 'bc', matched: true },
      { text: 'd', matched: false },
      { text: 'e', matched: true },
      { text: 'f', matched: false },
    ]);
  });

  it('handles a span at each end', () => {
    expect(segmentize('abc', [{ start: 0, end: 1 }, { start: 2, end: 3 }])).toEqual([
      { text: 'a', matched: true },
      { text: 'b', matched: false },
      { text: 'c', matched: true },
    ]);
  });

  it('clips spans that run past the end of the text', () => {
    expect(segmentize('ab', [{ start: 1, end: 99 }])).toEqual([
      { text: 'a', matched: false },
      { text: 'b', matched: true },
    ]);
  });

  it('reassembles into the original text', () => {
    const text = 'the quick brown fox';
    const spans = [{ start: 4, end: 9 }, { start: 16, end: 19 }];
    expect(segmentize(text, spans).map((s) => s.text).join('')).toBe(text);
  });
});

describe('splitSpans', () => {
  it('rebases the trailing half to zero', () => {
    const [before, after] = splitSpans([{ start: 2, end: 4 }, { start: 8, end: 10 }], 6);
    expect(before).toEqual([{ start: 2, end: 4 }]);
    expect(after).toEqual([{ start: 2, end: 4 }]);
  });

  it('splits a span that straddles the cut', () => {
    const [before, after] = splitSpans([{ start: 4, end: 9 }], 6);
    expect(before).toEqual([{ start: 4, end: 6 }]);
    expect(after).toEqual([{ start: 0, end: 3 }]);
  });
});

describe('clampForRow', () => {
  it('leaves short text alone', () => {
    const result = clampForRow('short', []);
    expect(result).toEqual({ text: 'short', spans: [], leadingEllipsis: false });
  });

  it('bounds how much a row renders', () => {
    const text = 'x'.repeat(9000);
    const result = clampForRow(text, []);
    expect(result.text).toHaveLength(ROW_TEXT_CLAMP);
    expect(result.leadingEllipsis).toBe(false);
  });

  // A row that shows the first 320 characters when the match is 4 KB in tells
  // you nothing about why it matched.
  it('scrolls the window to a match that is past the clamp', () => {
    const text = `${'a'.repeat(4000)}needle${'b'.repeat(4000)}`;
    const spans = [{ start: 4000, end: 4006 }];
    const result = clampForRow(text, spans);

    expect(result.leadingEllipsis).toBe(true);
    expect(result.text).toContain('needle');
    const span = result.spans[0]!;
    expect(result.text.slice(span.start, span.end)).toBe('needle');
  });

  it('keeps an early match in place rather than scrolling', () => {
    const text = `needle${'b'.repeat(4000)}`;
    const result = clampForRow(text, [{ start: 0, end: 6 }]);
    expect(result.leadingEllipsis).toBe(false);
    expect(result.text.startsWith('needle')).toBe(true);
  });

  it('never splits a surrogate pair at the window edge', () => {
    // 500 emoji: every clamp boundary lands mid-pair unless it is corrected.
    const text = '🎉'.repeat(500);
    for (const max of [51, 52, 53]) {
      const result = clampForRow(text, [], max);
      expect(result.text).not.toContain('�');
      expect([...result.text].every((ch) => ch === '🎉')).toBe(true);
    }
  });

  it('drops spans that fall outside the window', () => {
    const text = `${'a'.repeat(50)}Q${'b'.repeat(9000)}`;
    const result = clampForRow(text, [{ start: 50, end: 51 }]);
    expect(result.spans).toHaveLength(1);
    for (const span of result.spans) {
      expect(span.end).toBeLessThanOrEqual(result.text.length);
    }
  });
});
