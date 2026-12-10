/**
 * The `;` grammar's corpora (design §4.2, §9): what makes the Snippets chip and what never does,
 * through `prefix.ts`'s own functions — and, inside the chip, which snippets the text names.
 */
import { describe, expect, it } from 'vitest';
import { chipFromTyping, chipPrefix, prefixHelp, REGISTERED_SCOPES, routeField, type FieldChipScope } from '../prefix';
import namesCorpus from './names.corpus.json';
import { foldName, isValidName, readSnippetQuery, routeSnippets } from './route';
import { snippetSections } from './sections';
import type { SnippetSummary } from './snippetsIpc';

interface NameCase {
  readonly in: string;
  readonly valid: boolean;
  readonly why: string;
}

function summary(name: string, over: Partial<SnippetSummary> = {}): SnippetSummary {
  return { id: `id-${name}`, name, preview: '', secret: false, inputs: [], blocked: false, usedAt: null, useCount: 0, ...over };
}

const SNIPPETS: SnippetSummary[] = [
  summary('sig', { preview: 'Best, Sam' }),
  summary('signature', { preview: 'Kind regards' }),
  summary('greet', { preview: 'Hi {input:Name}, thanks', inputs: [{ label: 'Name', default: null }] }),
  summary('pw', { secret: true }),
];

describe('`;` ALWAYS makes the Snippets chip', () => {
  it.each([
    [';', ';'],
    ['；', '；'],
  ])('typed first into an empty unscoped field: %s', (next, origin) => {
    expect(chipFromTyping({ prev: '', next, pasted: false })).toEqual({ scope: 'snippets', origin });
  });

  it('and Backspace in the chip’s empty field gives the `;` back', () => {
    expect(chipPrefix('snippets', null)).toBe(';');
    expect(chipPrefix('snippets', '；')).toBe('；');
  });

  it('and the Help sheet says so, last — after every row 0.3.0 had, which keep their places — and ↵ there types it', () => {
    const rows = prefixHelp({ ai: false });
    expect(rows.at(-1)).toMatchObject({ prefix: ';', insert: ';' });
    expect(chipFromTyping({ prev: '', next: rows.at(-1)!.insert, pasted: false })?.scope).toBe('snippets');
  });
});

describe('`;` NEVER makes the chip', () => {
  it.each([
    ['pasted', { prev: '', next: ';', pasted: true }],
    ['pasted with a name', { prev: '', next: ';sig', pasted: true }],
    ['typed whole with a name, as a paste lands', { prev: '', next: ';sig', pasted: false }],
    ['after a leading space', { prev: ' ', next: ' ;', pasted: false }],
    ['after other text', { prev: 'a', next: 'a;', pasted: false }],
    ['as a second `;`', { prev: ';', next: ';;', pasted: false }],
  ])('%s', (_why, change) => {
    expect(chipFromTyping(change)).toBeNull();
  });

  it('in a build without snippets', () => {
    const scopes = new Set<FieldChipScope>([...REGISTERED_SCOPES].filter((s) => s !== 'snippets'));
    expect(chipFromTyping({ prev: '', next: ';', pasted: false, scopes })).toBeNull();
    expect(prefixHelp({ ai: false, scopes }).some((r) => r.prefix === ';')).toBe(false);
  });

  it.each([';sig', ' ;sig', 'a;b', ';', ';;'])('and routes `%s` in an unscoped field as a plain search', (text) => {
    expect(routeField({ text, pasted: false }).kind).toBe('all');
  });

  it('and `#` stays reserved, a search', () => {
    expect(routeField({ text: '#sig', pasted: false }).kind).toBe('all');
    expect(chipFromTyping({ prev: '', next: '#', pasted: false })).toBeNull();
  });
});

describe('a name', () => {
  it('is read with the app’s fold: case and width', () => {
    expect(foldName('SIG')).toBe('sig');
    expect(foldName('ｓｉｇ')).toBe('sig');
    expect(foldName('Café')).not.toBe(foldName('Cafe'));
  });

  it.each(['sig', 'sig-work', 'a.b_c', '1', 'café', '日本'])('may be %s', (name) => expect(isValidName(name)).toBe(true));
  it.each(['', 'my sig', '-sig', ';sig', '{date}', 's'.repeat(33)])('may not be %j', (name) => expect(isValidName(name)).toBe(false));

  // One corpus with Rust (`snippets::names::tests::what_a_name_is_is_the_corpus_in_rust_as_in_the_field`).
  // Rust's rule is `char::is_alphanumeric` — Unicode's Alphabetic, wider than the letter categories —
  // so a Thai name like `;สวัสดี`, whose vowel signs are marks, was stored by Rust and refused here:
  // no "New snippet ;สวัสดี", and an editor that would not write the name.
  it.each((namesCorpus as { readonly cases: readonly NameCase[] }).cases.map((c) => [c.why, c] as const))(
    'is what Rust says it is: %s',
    (_why, c) => expect(isValidName(c.in)).toBe(c.valid),
  );

  it('ends at the first space; what follows is the text', () => {
    expect(readSnippetQuery('greet Sam Smith')).toEqual({ word: 'greet', rest: 'Sam Smith' });
    expect(readSnippetQuery('sig ')).toEqual({ word: 'sig', rest: '' });
    expect(readSnippetQuery('sig')).toEqual({ word: 'sig', rest: null });
  });
});

describe('inside the chip, the text names snippets', () => {
  const names = (text: string) => routeSnippets(SNIPPETS, text).matches.map((m) => m.summary.name);

  it('`;` alone lists every snippet in Rust’s order and offers a new one', () => {
    const route = routeSnippets(SNIPPETS, '');
    expect(route.matches.map((m) => m.summary.name)).toEqual(['sig', 'signature', 'greet', 'pw']);
    expect(route.offer).toBe('');
  });

  it('a word puts its exact name first, then names it starts, then what else it fuzzily matches', () => {
    expect(names('sig')).toEqual(['sig', 'signature']);
    expect(names('SIG')).toEqual(['sig', 'signature']);
    expect(names('ｓｉｇ')).toEqual(['sig', 'signature']);
    expect(routeSnippets(SNIPPETS, 'sig').matches[0]!.exact).toBe(true);
    expect(routeSnippets(SNIPPETS, 'sig').offer).toBeNull();
  });

  it('a word no snippet is called offers to make it — when it can be a name', () => {
    expect(routeSnippets(SNIPPETS, 'si').offer).toBe('si');
    expect(routeSnippets(SNIPPETS, 'addr').offer).toBe('addr');
    expect(routeSnippets(SNIPPETS, ';').offer).toBeNull();
  });

  it('`;name text` is that snippet alone, the text filling its first question', () => {
    expect(routeSnippets(SNIPPETS, 'greet Sam Smith').matches).toEqual([
      { summary: SNIPPETS[2], input: 'Sam Smith', exact: true },
    ]);
    expect(routeSnippets(SNIPPETS, 'GREET Ana').matches[0]!.input).toBe('Ana');
  });

  it('words naming no snippet are a search over names and previews', () => {
    expect(names('best')).toEqual(['sig']);
    expect(names('kind regards')).toEqual(['signature']);
    expect(routeSnippets(SNIPPETS, 'kind regards').offer).toBeNull();
  });

  it('a hidden snippet is found by its name and never by its text, which the webview never has', () => {
    expect(names('pw')).toEqual(['pw']);
    expect(SNIPPETS[3]!.preview).toBe('');
  });

  it('an empty search says how out, searching everything for the `;` and all', () => {
    const rows = snippetSections(SNIPPETS, ';;')[0]!.rows;
    expect(rows).toEqual([{ type: 'snippet', id: 'snippet:none', snippet: { kind: 'none', text: ';;' } }]);
  });
});

describe('`;name text` splits at any space — the ideographic one too (bug hunt 040 #14)', () => {
  it('reads U+3000, which a Japanese or Chinese input method types for the space bar, as the end of the name', () => {
    expect(readSnippetQuery('greet　さくら')).toEqual({ word: 'greet', rest: 'さくら' });
    expect(readSnippetQuery('greet　')).toEqual({ word: 'greet', rest: '' });
    expect(readSnippetQuery('greet Sam　Smith')).toEqual({ word: 'greet', rest: 'Sam　Smith' });
    const { matches } = routeSnippets(SNIPPETS, 'greet　さくら');
    expect(matches.map((m) => [m.summary.name, m.input])).toEqual([['greet', 'さくら']]);
  });
});
