import { describe, expect, it } from 'vitest';
import {
  createMatcher,
  expandToWholeCodePoints,
  foldPreservingLength,
  isSearchMode,
  mergeSpans,
  SEARCH_MODES,
  type Match,
} from './search';

function run(mode: Parameters<typeof createMatcher>[0], query: string, haystack: string): Match | null {
  const compiled = createMatcher(mode, query);
  if (!compiled.ok) throw new Error(`expected a compiled matcher, got: ${compiled.error}`);
  return compiled.matcher(haystack);
}

function marked(haystack: string, match: Match | null): string[] {
  return (match?.spans ?? []).map((s) => haystack.slice(s.start, s.end));
}

describe('foldPreservingLength', () => {
  it('lowercases', () => {
    expect(foldPreservingLength('MiXeD')).toBe('mixed');
  });

  // A fold that changes length shifts every span after it, which is how you get
  // a highlight drawn over the wrong characters.
  it('never changes the code-unit length', () => {
    for (const sample of ['İstanbul', 'ẛ', 'ǰ', '🎉 Ω', 'ΣΊΣΥΦΟΣ']) {
      expect(foldPreservingLength(sample)).toHaveLength(sample.length);
    }
  });
});

describe('mergeSpans', () => {
  it('merges overlapping and touching spans', () => {
    expect(mergeSpans([{ start: 5, end: 8 }, { start: 0, end: 3 }, { start: 3, end: 6 }])).toEqual([
      { start: 0, end: 8 },
    ]);
  });

  it('keeps disjoint spans apart', () => {
    expect(mergeSpans([{ start: 0, end: 2 }, { start: 4, end: 6 }])).toEqual([
      { start: 0, end: 2 },
      { start: 4, end: 6 },
    ]);
  });
});

describe('expandToWholeCodePoints', () => {
  it('never leaves a boundary inside a surrogate pair', () => {
    const text = '🎉🚀✨';
    // Every offset from 0..6, including the three that split a pair.
    for (let i = 0; i <= text.length; i++) {
      for (const span of expandToWholeCodePoints(text, [{ start: i, end: text.length }])) {
        expect(text.slice(span.start, span.end)).not.toContain('�');
        expect([...text.slice(span.start, span.end)].join('')).toBe(text.slice(span.start, span.end));
      }
    }
  });
});

describe('exact mode', () => {
  it('matches a literal substring case-insensitively', () => {
    expect(marked('Hello World', run('exact', 'hello', 'Hello World'))).toEqual(['Hello']);
  });

  it('highlights every occurrence', () => {
    expect(marked('ab ab ab', run('exact', 'ab', 'ab ab ab'))).toEqual(['ab', 'ab', 'ab']);
  });

  it('does not match a scattered subsequence', () => {
    expect(run('exact', 'hw', 'Hello World')).toBeNull();
  });

  it('ranks an earlier match higher', () => {
    const early = run('exact', 'x', 'x----------')!;
    const late = run('exact', 'x', '----------x')!;
    expect(early.score).toBeGreaterThan(late.score);
  });
});

describe('fuzzy mode', () => {
  it('matches a subsequence and marks each character', () => {
    const hay = 'retry function';
    expect(marked(hay, run('fuzzy', 'retfn', hay))).toEqual(['ret', 'f', 'n']);
  });

  it('ignores whitespace in the query', () => {
    const hay = 'retry function';
    expect(run('fuzzy', 'ret fn', hay)).not.toBeNull();
  });

  it('returns null when a character is missing', () => {
    expect(run('fuzzy', 'retz', 'retry function')).toBeNull();
  });

  it('prefers the contiguous cluster over a scattered one', () => {
    // 'abc' appears scattered at the start and contiguously at the end.
    const hay = 'a-b-c-xyz-abc';
    expect(marked(hay, run('fuzzy', 'abc', hay))).toEqual(['abc']);
  });

  it('scores a word-boundary match above a mid-word one', () => {
    const boundary = run('fuzzy', 'fn', 'my function')!;
    const midWord = run('fuzzy', 'fn', 'affine')!;
    expect(boundary.score).toBeGreaterThan(midWord.score);
  });

  it('survives an 8 KB haystack', () => {
    const hay = `${'lorem ipsum dolor '.repeat(450)}needle`;
    expect(hay.length).toBeGreaterThan(8000);
    const match = run('fuzzy', 'needle', hay);
    expect(marked(hay, match)).toEqual(['needle']);
  });

  it('matches CJK and emoji content', () => {
    expect(run('fuzzy', '日本語', 'これは日本語のテストです')).not.toBeNull();
    const hay = '🎉🚀 Shipped';
    const match = run('fuzzy', 'ship', hay);
    expect(marked(hay, match)).toEqual(['Ship']);
  });
});

describe('regex mode', () => {
  it('matches a pattern', () => {
    const hay = 'order 12345 shipped';
    expect(marked(hay, run('regex', '\\d+', hay))).toEqual(['12345']);
  });

  it('reports an incomplete pattern instead of throwing', () => {
    const compiled = createMatcher('regex', '(unclosed');
    expect(compiled.ok).toBe(false);
    if (!compiled.ok) expect(compiled.error).toBeTruthy();
  });

  it('terminates on a zero-width pattern', () => {
    // `a*` matches empty at every position; a naive loop never advances.
    const match = run('regex', 'a*', 'bab');
    expect(marked('bab', match)).toEqual(['a']);
  });
});

describe('mixed mode', () => {
  const literal = 'retry function';
  const scattered = 'return fn';

  it('finds a literal phrase', () => {
    expect(marked(literal, run('mixed', 'retry fun', literal))).toEqual(['retry fun']);
  });

  it('falls back to fuzzy when the phrase is absent', () => {
    expect(run('mixed', 'retfn', scattered)).not.toBeNull();
  });

  it('ranks a literal hit above a fuzzy one', () => {
    const exactHit = run('mixed', 'ret', literal)!;
    const fuzzyHit = run('mixed', 'rtn', scattered)!;
    expect(exactHit.score).toBeGreaterThan(fuzzyHit.score);
  });
});

describe('empty query', () => {
  it('matches everything with no spans, in every mode', () => {
    for (const mode of SEARCH_MODES) {
      const compiled = createMatcher(mode, '   ');
      expect(compiled.ok).toBe(true);
      if (compiled.ok) {
        expect(compiled.matchesEverything).toBe(true);
        expect(compiled.matcher('anything')).toEqual({ spans: [], score: 0 });
      }
    }
  });
});

describe('isSearchMode', () => {
  it('accepts the schema enum and rejects anything else', () => {
    for (const mode of SEARCH_MODES) expect(isSearchMode(mode)).toBe(true);
    expect(isSearchMode('Fuzzy')).toBe(false);
    expect(isSearchMode(undefined)).toBe(false);
  });
});
