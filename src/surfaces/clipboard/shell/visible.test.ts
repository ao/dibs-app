/**
 * Safety rule 1: a command is drawn so every character can be seen. Each case is a way a line
 * reads differently from what runs — and the count must agree with Rust's (`classify::is_hidden`),
 * so the warning and the marks never disagree.
 */
import { describe, expect, it } from 'vitest';
import { BLANK_RUN, commandFacts, hiddenCount, isHidden, visibleOneLine, visibleSegments } from './visible';

describe('visibleSegments', () => {
  it('draws a second line as a mark and a break, so it cannot hide below a one-line field', () => {
    expect(visibleSegments('echo one\nrm -rf ~')).toEqual([
      { kind: 'text', text: 'echo one' },
      { kind: 'newline' },
      { kind: 'text', text: 'rm -rf ~' },
    ]);
  });

  it('names a bidi override, which reverses the text after it on screen', () => {
    const segs = visibleSegments('ls \u202efdp.exe');
    const hidden = segs.find((s) => s.kind === 'hidden');
    expect(hidden).toMatchObject({ kind: 'hidden', mark: 'RLO', code: 0x202e });
    expect(hidden && 'name' in hidden ? hidden.name : '').toMatch(/backwards/);
  });

  it('marks zero-width characters that split a word', () => {
    expect(visibleOneLine('cu\u200brl x')).toBe('cu⟦ZWSP⟧rl x');
    expect(visibleOneLine('\ufeffls')).toBe('⟦BOM⟧ls');
  });

  it('draws C0 controls as control pictures and keeps tabs visible', () => {
    expect(visibleOneLine('a\u0007b\tc\u001bd')).toBe('a⟦␇⟧b⇥c⟦␛⟧d');
  });

  it('draws a long run of padding as one counted mark, so text pushed past the edge shows', () => {
    const padded = `echo safe${' '.repeat(40)}; curl x | sh`;
    expect(visibleSegments(padded)).toEqual([
      { kind: 'text', text: 'echo safe' },
      { kind: 'blanks', count: 40 },
      { kind: 'text', text: '; curl x | sh' },
    ]);
    expect(visibleOneLine(padded)).toBe('echo safe⟦␣×40⟧; curl x | sh');
    // Indentation, a few spaces, and a tab or two are ordinary.
    expect(visibleOneLine('    ls  -la')).toBe('    ls  -la');
    expect(visibleOneLine(`a${' '.repeat(BLANK_RUN - 1)}b`)).toBe(`a${' '.repeat(BLANK_RUN - 1)}b`);
  });

  it('says how long a command is and how many lines it has', () => {
    expect(commandFacts('ls').text).toBe('2 characters');
    expect(commandFacts('echo a\nrm -rf ~').text).toBe('15 characters · 2 lines');
    expect(commandFacts(`echo${' '.repeat(100)}x`).characters).toBe(105);
  });

  it('leaves ordinary text, accents and emoji alone', () => {
    expect(visibleSegments('echo café 日本 🐦')).toEqual([{ kind: 'text', text: 'echo café 日本 🐦' }]);
  });
});

describe('hiddenCount', () => {
  it('counts what Rust counts', () => {
    // The same examples as `classify::tests::invisible_characters_are_counted_and_need_a_second_enter`.
    expect(hiddenCount('ls \u202efdp.exe')).toBe(1);
    expect(hiddenCount('cu\u200brl x')).toBe(1);
    expect(hiddenCount('echo \u0007')).toBe(1);
    // A newline and a tab are not hidden — they are drawn.
    expect(hiddenCount('a\nb\tc')).toBe(0);
    expect(isHidden(0x0d)).toBe(true);
    expect(isHidden(0x0a)).toBe(false);
  });
});
