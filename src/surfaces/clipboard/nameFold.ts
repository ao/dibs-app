/**
 * The name fold, as Rust folds a snippet's or a board's name (`snippets::names::fold`,
 * `store::boards::fold_name`, both `store::normalize::fold` with accents kept) — so the field offers
 * "New snippet ;café" exactly when Rust would take that name, and puts the exact name first.
 *
 * Rust's steps, in Rust's order, over Rust's own tables (`nameFoldTables.ts`):
 *
 * 1. **width** — the three full-width and half-width ranges to their width-neutral form;
 * 2. LONG S and LONG S WITH DOT ABOVE to `s` and `ṡ`, as the index's tokenizer folds them;
 * 3. **compose** — one left-to-right pass joining a starter and the mark after it when the pair has
 *    a precomposed form, as typing it would have given. It is not full NFC: no canonical
 *    reordering, no Hangul jamo, no second mark on an already-composed letter;
 * 4. **lowercase**, one code point at a time — never `String.prototype.toLowerCase` over the whole
 *    name, which writes a final sigma as `ς` where Rust's `char::to_lowercase` writes `σ`;
 * 5. step 2 again.
 *
 * White space is Rust's (`char::is_whitespace`, Unicode's White_Space), not JavaScript's `\s`:
 * NEXT LINE is white space and ZERO WIDTH NO-BREAK SPACE is not. `nameFold.corpus.json` holds both
 * sides to the same answers.
 */
import { COMPOSE, WIDTH } from './nameFoldTables';

const WIDTH_OF = new Map<number, number>(WIDTH);
/** `(starter, mark)` as one number: a mark is below U+110000, so this cannot collide. */
const COMPOSED = new Map<number, number>(COMPOSE.map(([base, mark, joined]) => [base * 0x110000 + mark, joined]));

function widthFold(cp: number): number {
  return cp >= 0xff01 && cp <= 0xffe6 ? (WIDTH_OF.get(cp) ?? cp) : cp;
}

function caseFoldExtra(cp: number): number {
  return cp === 0x17f ? 0x73 : cp === 0x1e9b ? 0x1e61 : cp;
}

function composePair(base: number, mark: number): number | undefined {
  // No mark in the table is below U+0300 (`normalize.rs`'s `compose_pair`).
  return mark < 0x300 ? undefined : COMPOSED.get(base * 0x110000 + mark);
}

/** Rust's `compose`: one pending starter, one code point of lookahead, looping after a join. */
function compose(cps: readonly number[]): number[] {
  const out: number[] = [];
  let i = 0;
  let pending: number | undefined;
  for (;;) {
    const base = pending ?? cps[i++];
    pending = undefined;
    if (base === undefined) return out;
    const next = cps[i++];
    if (next === undefined) {
      out.push(base);
      return out;
    }
    const joined = composePair(base, next);
    if (joined !== undefined) {
      pending = joined;
    } else {
      pending = next;
      out.push(base);
    }
  }
}

/** `store::normalize::fold(text, Accents::Keep)`. */
export function foldText(text: string): string {
  const cps = [...text].map((ch) => caseFoldExtra(widthFold(ch.codePointAt(0) ?? 0)));
  let out = '';
  for (const cp of compose(cps)) {
    for (const lower of String.fromCodePoint(cp).toLowerCase()) {
      out += String.fromCodePoint(caseFoldExtra(lower.codePointAt(0) ?? 0));
    }
  }
  return out;
}

/** Unicode's White_Space, which Rust's `char::is_whitespace` is. */
const RUST_SPACE = '[\\t-\\r \\u0085\\u00a0\\u1680\\u2000-\\u200a\\u2028\\u2029\\u202f\\u205f\\u3000]';
const ENDS = new RegExp(`^${RUST_SPACE}+|${RUST_SPACE}+$`, 'gu');
const RUNS = new RegExp(`${RUST_SPACE}+`, 'gu');

/** Rust's `str::trim`. */
export function trimRust(text: string): string {
  return text.replace(ENDS, '');
}

/** Rust's `split_whitespace().join(" ")`: the words, one space between. */
export function wordsRust(text: string): string {
  return trimRust(text).replace(RUNS, ' ');
}
