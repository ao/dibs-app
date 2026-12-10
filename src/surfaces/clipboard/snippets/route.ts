/**
 * What the Snippets chip's text means (design §4.2) — pure, so the grammar is a corpus.
 *
 * The chip itself is made by `prefix.ts`'s `chipFromTyping`: `;` typed first in an empty, unscoped
 * All field, never pasted. Inside it, the field's text T:
 *
 * | T | Rows |
 * |---|---|
 * | empty (`;` alone) | every snippet, the most used on this Mac first — and "New snippet…" last |
 * | one word, `na` | the snippet named exactly `na` first, then names that start with it, then the rest of a fuzzy match over name and preview; "New snippet ;na" last when no snippet is called `na` and it is a valid name |
 * | `name rest`, `name` exactly a snippet | that snippet alone, `rest` filling its first question |
 * | words naming no snippet | a fuzzy search over names and previews |
 *
 * A name is read with the app's fold (width, case), as Rust reads it (`snippets::names::fold`):
 * `;SIG` and `;ｓｉｇ` are `;sig`.
 */
import { foldText, trimRust } from '../nameFold';
import { createMatcher } from '../search';
import type { SnippetSummary } from './snippetsIpc';

/** The most characters a name may have — `snippets::names::MAX_NAME_CHARS`. */
export const MAX_NAME_CHARS = 32;

/** The chip's text, read: the first word, and what follows its first space. */
export interface SnippetQuery {
  readonly word: string;
  /** `null` when there was no space; `''` for `;sig ` with nothing after it. */
  readonly rest: string | null;
}

/**
 * Any space ends the name — the ideographic space U+3000 too, which a Japanese or Chinese input
 * method types for the space bar (bug hunt 040 #14), and which no name can hold (`isValidName`).
 */
const NAME_END = /\s/u;

export function readSnippetQuery(text: string): SnippetQuery {
  const space = text.search(NAME_END);
  if (space < 0) return { word: text, rest: null };
  return { word: text.slice(0, space), rest: text.slice(space + 1).trim() };
}

/** A name as Rust folds it — `snippets::names::fold`, which `nameFold.ts` mirrors case for case. */
export function foldName(name: string): string {
  return foldText(trimRust(name));
}

/**
 * Rust's `char::is_alphanumeric`: Unicode's Alphabetic, or a number. Alphabetic, not `\p{L}` — it
 * holds the vowel signs of Thai and the Indic scripts and Arabic's vowel marks, which are marks
 * and not letters, so `[\p{L}\p{N}]` refused `;สวัสดี` while Rust stored it. The same set as Rust's
 * over every scalar, in V8 and in JavaScriptCore; `names.corpus.json` holds the two together.
 */
const NAME_START = /^[\p{Alphabetic}\p{N}]$/u;
const NAME_CHAR = /^[\p{Alphabetic}\p{N}_.-]$/u;

/** Whether `name` could be a snippet's name — `snippets::names::validate`'s rule. */
export function isValidName(name: string): boolean {
  const chars = [...name];
  if (chars.length === 0 || chars.length > MAX_NAME_CHARS) return false;
  if (!NAME_START.test(chars[0]!)) return false;
  return chars.every((c) => NAME_CHAR.test(c));
}

/** One snippet the chip shows, with the text that fills its first question when there is one. */
export interface SnippetMatch {
  readonly summary: SnippetSummary;
  /** `;name rest`: the `rest`. */
  readonly input: string | null;
  /** The field names it exactly. */
  readonly exact: boolean;
}

export interface SnippetRoute {
  readonly matches: readonly SnippetMatch[];
  /**
   * The "New snippet" row: `''` for "New snippet…" (nothing typed), a name for "New snippet ;na",
   * `null` for none.
   */
  readonly offer: string | null;
}

/** The rows for the chip's text, over the snippets in `;` alone's order (Rust's). */
export function routeSnippets(snippets: readonly SnippetSummary[], text: string): SnippetRoute {
  if (text.trim() === '') {
    return { matches: snippets.map((summary) => ({ summary, input: null, exact: false })), offer: '' };
  }
  const { word, rest } = readSnippetQuery(text.trimStart());
  const key = foldName(word);
  const exact = snippets.find((s) => foldName(s.name) === key);
  if (rest !== null && exact !== undefined) {
    return { matches: [{ summary: exact, input: rest, exact: true }], offer: null };
  }
  const query = rest === null ? word : text.trim();
  const starts = rest === null ? snippets.filter((s) => s !== exact && foldName(s.name).startsWith(key)) : [];
  const seen = new Set<SnippetSummary>([...(exact ? [exact] : []), ...starts]);
  const made = createMatcher('fuzzy', query);
  const fuzzy =
    made.ok
      ? snippets.filter((s) => !seen.has(s) && (made.matcher(s.name) !== null || (s.preview !== '' && made.matcher(s.preview) !== null)))
      : [];
  const matches: SnippetMatch[] = [
    ...(exact && rest === null ? [{ summary: exact, input: null, exact: true }] : []),
    ...starts.map((summary) => ({ summary, input: null, exact: false })),
    ...fuzzy.map((summary) => ({ summary, input: null, exact: false })),
  ];
  const offer = rest === null && exact === undefined && isValidName(word) ? word : null;
  return { matches, offer };
}
