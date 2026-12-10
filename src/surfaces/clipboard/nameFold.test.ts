/**
 * The name fold in the field is Rust's, case for case: one corpus (`nameFold.corpus.json`) that
 * `snippets::names` and `store::boards` are held to as well
 * (`the_name_fold_is_the_corpus_in_rust_as_in_the_field`). Where the two disagreed, the field
 * offered "New snippet ;café" for a name Rust then refused as taken, or put no exact row first.
 */
import { describe, expect, it } from 'vitest';
import corpus from './nameFold.corpus.json';
import { foldBoardName } from './boards/sections';
import { foldName } from './snippets/route';

interface FoldCase {
  readonly in: string;
  readonly snippet: string;
  readonly board: string;
  readonly why: string;
}

const cases = (corpus as { readonly cases: readonly FoldCase[] }).cases;

describe('the name fold, against the corpus Rust is held to', () => {
  it('has the corpus', () => {
    expect(cases.length).toBeGreaterThanOrEqual(30);
  });

  it.each(cases.map((c) => [c.why, c] as const))('a snippet name: %s', (_why, c) => {
    expect(foldName(c.in)).toBe(c.snippet);
  });

  it.each(cases.map((c) => [c.why, c] as const))('a board name: %s', (_why, c) => {
    expect(foldBoardName(c.in)).toBe(c.board);
  });
});
