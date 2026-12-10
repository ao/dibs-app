import { describe, expect, it } from 'vitest';
import { canHighlight, grammarFor, highlight, type Span, type SpanKind } from './highlight';

function join(spans: Span[]): string {
  return spans.map((s) => s.text).join('');
}

function textOf(spans: Span[], kind: SpanKind): string[] {
  return spans.filter((s) => s.kind === kind).map((s) => s.text);
}

describe('highlight — fence tags', () => {
  it('maps common aliases to a grammar', () => {
    expect(grammarFor('ts')).toBe('typescript');
    expect(grammarFor('TSX')).toBe('typescript');
    expect(grammarFor('rs')).toBe('rust');
    expect(grammarFor('bash')).toBe('shell');
    expect(grammarFor('yml')).toBe('yaml');
  });

  it('ignores anything after the language in the fence info string', () => {
    expect(grammarFor('ts title="example.ts"')).toBe('typescript');
  });

  it('reports no grammar rather than guessing', () => {
    expect(grammarFor('brainfuck')).toBeNull();
    expect(grammarFor(undefined)).toBeNull();
    expect(canHighlight('cobol')).toBe(false);
    expect(canHighlight('python')).toBe(true);
  });
});

describe('highlight — fidelity', () => {
  it('never alters the code it is given', () => {
    const code = 'const x = "a\\"b"; // trailing\n\tif (x) {}\n';
    expect(join(highlight(code, 'ts'))).toBe(code);
  });

  it('returns one plain span for an unknown language, so nothing is mis-coloured', () => {
    const code = 'IDENTIFICATION DIVISION.\nPROGRAM-ID. HELLO.';
    expect(highlight(code, 'cobol')).toEqual([{ text: code, kind: 'plain' }]);
  });

  it('returns nothing for empty input', () => {
    expect(highlight('', 'ts')).toEqual([]);
  });
});

describe('highlight — classification', () => {
  it('separates keywords, strings, numbers and comments in TypeScript', () => {
    const spans = highlight('const n = 42; // note\nreturn "hi";', 'ts');
    expect(textOf(spans, 'keyword')).toEqual(['const', 'return']);
    expect(textOf(spans, 'number')).toEqual(['42']);
    expect(textOf(spans, 'string')).toEqual(['"hi"']);
    expect(textOf(spans, 'comment')).toEqual(['// note']);
  });

  it('does not treat a keyword substring inside an identifier as a keyword', () => {
    const spans = highlight('constant = iffy;', 'ts');
    expect(textOf(spans, 'keyword')).toEqual([]);
  });

  it('keeps an escaped quote inside a string', () => {
    const spans = highlight('let s = "a\\"b" + 1;', 'ts');
    expect(textOf(spans, 'string')).toEqual(['"a\\"b"']);
  });

  it('handles a block comment that contains code-like text', () => {
    const spans = highlight('/* const x = 1; */ let y;', 'ts');
    expect(textOf(spans, 'comment')).toEqual(['/* const x = 1; */']);
    expect(textOf(spans, 'keyword')).toEqual(['let']);
  });

  it('recognises Python triple-quoted strings before single quotes', () => {
    const spans = highlight('x = """a "b" c"""', 'python');
    expect(textOf(spans, 'string')).toEqual(['"""a "b" c"""']);
  });

  it('treats a shell # as a comment and a Rust // as a comment', () => {
    expect(textOf(highlight('echo hi # why', 'bash'), 'comment')).toEqual(['# why']);
    expect(textOf(highlight('let x = 1; // why', 'rust'), 'comment')).toEqual(['// why']);
  });

  it('folds SQL keyword case, because SQL is written both ways', () => {
    expect(textOf(highlight('SELECT 1 FROM t', 'sql'), 'keyword')).toEqual(['SELECT', 'FROM']);
    expect(textOf(highlight('select 1 from t', 'sql'), 'keyword')).toEqual(['select', 'from']);
  });

  it('merges neighbouring spans of one kind so the DOM stays small', () => {
    const spans = highlight('aaa bbb ccc', 'ts');
    expect(spans).toHaveLength(1);
    expect(spans[0]?.kind).toBe('plain');
  });
});

describe('highlight — mid-stream input', () => {
  // Answers stream, so at any instant the fence content is truncated. Resyncing
  // wrongly here is what makes a code block flicker as tokens land.
  it('runs an unterminated string to the end instead of failing', () => {
    const code = 'const greeting = "half a str';
    const spans = highlight(code, 'ts');
    expect(join(spans)).toBe(code);
    expect(textOf(spans, 'string')).toEqual(['"half a str']);
  });

  it('runs an unterminated block comment to the end', () => {
    const code = 'let x = 1;\n/* explaining why';
    const spans = highlight(code, 'ts');
    expect(join(spans)).toBe(code);
    expect(textOf(spans, 'comment')).toEqual(['/* explaining why']);
  });

  it('classifies a prefix the same way it classifies the whole, for shared text', () => {
    const whole = 'const answer = 42; // done';
    const prefix = whole.slice(0, 14);
    const wholeKeywords = textOf(highlight(whole, 'ts'), 'keyword');
    const prefixKeywords = textOf(highlight(prefix, 'ts'), 'keyword');
    expect(prefixKeywords).toEqual(wholeKeywords.slice(0, prefixKeywords.length));
  });
});
