/**
 * The one field's intent rules: where "Ask AI" goes in All, and when a row is so plainly what the
 * query is about that ⌘↵ may take it along.
 *
 * ## Where the Ask row goes
 *
 * **Always last** — and first only when the user says so, with a leading `?`, a space and a word
 * (`? what is a monad`). Nothing else moves it: not the shape of the query, not what has or has
 * not matched yet.
 *
 * The first version promoted a question-shaped query with no strong match to the top, and a
 * review found why that cannot be done safely. The sources the decision read land at different
 * times — clips, then notes, latches and the calculator a debounce later — so after every
 * keystroke there was a window with Ask at index 0 under a cursor nobody had moved, and ↵ there
 * *sent the query to a provider*. Pasting "what is 100 divided by 12" sent it instead of
 * pasting the answer the calculator was about to show. A row whose ↵ leaves the Mac has to be
 * where the user put the cursor, not where a guess put it.
 *
 * The force needs the space and the word so that text which merely *starts* with `?` — a pasted
 * query string, `?utm_source=…` — is a search like any other. The `?` and the space are not sent.
 *
 * With Ask AI off the row offers Ask instead of asking (`AskRow`), and is placed the same way.
 *
 * ## What "strong" means, and what it is for
 *
 * ⌘↵ attaches the selected row to the question only when the user moved the cursor to it this
 * query, or when the row is plainly what the query asks for (`useFieldAsk`). "Strong" is that
 * second test, built from signals that mean the same thing for a clip and a note, because the
 * three sources rank on incomparable scales (`rows.ts`) and no score threshold could:
 *
 * - **The phrase is there.** A query of three words or more, folded, occurs verbatim in a row's
 *   name or text. A one- or two-word hit is an ordinary search result, which is exactly what must
 *   not be sent along unasked.
 * - **A name the query covers.** Every content word of a name the user gave — a clip's label, a
 *   note's title — is in the query, and those words are at least half of the query's own. "my
 *   aws account id" against a clip named "AWS account ID"; not "the address of the eiffel tower"
 *   against a clip named "Address".
 * - **The query is latched** to a row on screen (`useQueryLatches`): the user chose that row for
 *   this exact query before. Only a latch whose row is shown counts — the hook keeps the last
 *   query's answer until the next lands.
 *
 * Hidden clips can be strong (their text is their name by then) but are never attached.
 *
 * ## Slots, for the rows other streams add
 *
 * `arrangeField` sorts the built sections: answers, then Ask if forced, then the results in
 * `rows.ts`'s own order (clips, notes, the vault, "by meaning", then applications and commands),
 * then Ask. A new kind of answer joins `ANSWER_SECTIONS`; a new kind of result needs nothing here
 * unless its rows should count as strong, which is one case in `rowName`/`rowText` — as the
 * vault's are.
 */
import type { LatchedTarget } from '@dibs/api';
import { clipLabel } from './format';
import { latchKind, type Row, type Section } from './rows';

/** Words with no subject in them, for "a name the query covers". */
const STOP_WORDS: ReadonlySet<string> = new Set([
  'what', 'when', 'where', 'which', 'who', 'whom', 'whose', 'why', 'how',
  'can', 'could', 'would', 'will', 'should', 'shall', 'do', 'does', 'did', 'is', 'are', 'was',
  'were', 'has', 'have', 'may', 'might', 'i', 'you', 'u', 'we', 'it', 'there', 'this', 'that',
  'they', 'he', 'she', 'my', 'your', 'me', 'a', 'an', 'the', 'of', 'in', 'on', 'at', 'to', 'for',
  'from', 'with', 'by', 'about', 'as', 'into', 'and', 'or', 'but', 'please', 'pls', 'our',
  'their', 'his', 'her', 'its', 'mine', 'yours', 'be', 'been', 'am', 'not', 'no', 'if', 'than',
  'then',
]);

/** Lowercased words: runs of letters and digits, with an apostrophe tail kept (`what's`). */
export function words(text: string): string[] {
  return text.toLowerCase().match(/[\p{L}\p{N}]+(?:['’][\p{L}]+)*/gu) ?? [];
}

/** A word without its apostrophe tail, so `what's` is `what` and `how’d` is `how`. */
function stem(word: string): string {
  return word.split(/['’]/)[0] ?? word;
}

/**
 * `?` — or `？`, or the Arabic `؟` — whitespace, then a word: the only thing that puts Ask first.
 * The second group is what is asked.
 */
const FORCED = /^[?？؟]\s+([\p{L}\p{N}][\s\S]*)$/u;

/** What the field means for Ask. */
export interface AskIntent {
  /** What would be sent: the field, trimmed, without a forcing `? `. Empty means no Ask row. */
  readonly question: string;
  /** The field opened with `? ` and a word, so Ask leads whatever matched. */
  readonly forced: boolean;
}

export function askIntent(fieldText: string): AskIntent {
  const trimmed = fieldText.trim();
  // Trimmed at the end only: a leading space makes the whole text literal, `?` included
  // (`prefix.ts`), so ` ? why` is a search with the Ask row last like any other.
  const forced = FORCED.exec(fieldText.trimEnd());
  return forced ? { question: forced[1]!.trim(), forced: true } : { question: trimmed, forced: false };
}

/** Case and whitespace folded, so a phrase can be looked for in text. */
function fold(text: string): string {
  return text.toLowerCase().replace(/\s+/g, ' ').trim();
}

/** The question as a phrase to find: folded, without the punctuation that ends it. */
function phraseOf(question: string): string {
  return fold(question).replace(/[\s?？!.。]+$/u, '');
}

function contentWords(text: string): string[] {
  return words(text)
    .map(stem)
    .filter((word) => word.length >= 2 && !STOP_WORDS.has(word));
}

/** The same word, allowing a plural or a suffix on either side once both are four letters. */
function sameWord(a: string, b: string): boolean {
  if (a === b) return true;
  return Math.min(a.length, b.length) >= 4 && (a.startsWith(b) || b.startsWith(a));
}

/**
 * The name a user gave a row, if any — the string they are most likely to ask for it by.
 *
 * The one place to extend when a new row type should count as strong. A vault note's title is
 * its file name, which the user chose, so it is a name like a note's. A "by meaning" row is a
 * clip row (`rows.ts`), so it is strong by a clip's rules — though, being a match the words
 * missed, it rarely holds the phrase or the name.
 */
function rowName(row: Row): string | null {
  switch (row.type) {
    case 'clip':
      return clipLabel(row.ranked.clip);
    case 'note':
      return row.note.title.trim() === '' ? null : row.note.title;
    case 'vault':
      return row.hit.title.trim() === '' ? null : row.hit.title;
    default:
      return null;
  }
}

/**
 * A row's own text, as far as the webview holds it. For a vault note that is the one line the
 * search matched (`VaultHit.snippet`) — enough for "the phrase is there", which is the claim.
 */
function rowText(row: Row): string | null {
  switch (row.type) {
    case 'clip':
      return row.ranked.clip.previewText;
    case 'note':
      return row.note.preview;
    case 'vault':
      return row.hit.snippet === '' ? null : row.hit.snippet;
    default:
      return null;
  }
}

/**
 * Whether a name is what the question is asking for: every content word of the name is in the
 * question, and they are at least half of the question's content words.
 */
function nameCovered(name: string, questionWords: readonly string[]): boolean {
  const named = contentWords(name);
  if (named.length === 0 || questionWords.length === 0) return false;
  if (!named.every((word) => questionWords.some((asked) => sameWord(asked, word)))) return false;
  const covered = questionWords.filter((asked) => named.some((word) => sameWord(asked, word)));
  return covered.length * 2 >= questionWords.length;
}

/** Whether this row is plainly what the query asks for — see the module comment. */
export function isStrongRow(row: Row, question: string): boolean {
  const name = rowName(row);
  const text = rowText(row);
  const phrase = phraseOf(question);
  if (words(phrase).length >= PHRASE_MIN_WORDS) {
    if (name !== null && fold(name).includes(phrase)) return true;
    if (text !== null && fold(text).includes(phrase)) return true;
  }
  return name !== null && nameCovered(name, contentWords(question));
}

/** The fewest words a verbatim phrase needs to be more than an ordinary search hit. */
export const PHRASE_MIN_WORDS = 3;

/** Whether the query has been latched to a row that is on screen now. */
export function latchShown(latches: readonly LatchedTarget[], rows: readonly Row[]): boolean {
  return latches.some((latch) =>
    rows.some((row) => latchKind(row) === latch.kind && row.id === latch.targetId),
  );
}

/**
 * Whether ⌘↵ may take this row along without the user having moved to it: it is plainly what
 * the query asks for, or the row this exact query has been latched to.
 */
export function plainlyAbout(row: Row, question: string, latches: readonly LatchedTarget[]): boolean {
  return latchShown(latches, [row]) || isStrongRow(row, question);
}

export type AskPlacement = 'top' | 'last' | 'none';

/** Where the Ask row goes: nowhere for an empty field, first when forced, otherwise last. */
export function askPlacement(intent: AskIntent): AskPlacement {
  if (intent.question === '') return 'none';
  return intent.forced ? 'top' : 'last';
}

/**
 * The sections that hold an answer, which lead the list whatever Ask does: `calc`, the answers
 * router's section (`rows.ts` kept calc's id for it), and `answer` for any later kind.
 */
export const ANSWER_SECTIONS: ReadonlySet<string> = new Set(['calc', 'answer']);

/** The Ask row's id, constant so the cursor and React's key follow it while the query changes. */
export const ASK_ROW_ID = 'ask';

export interface FieldInput {
  /** `buildSections`' answer. */
  readonly sections: readonly Section[];
  /** The query those sections were built for. */
  readonly query: string;
  /** `ai.enabled`. */
  readonly ai: boolean;
}

export interface FieldPlan {
  readonly sections: readonly Section[];
  readonly placement: AskPlacement;
  readonly intent: AskIntent;
}

/** The sections in slot order, with the Ask row where the rules put it. */
export function arrangeField({ sections, query, ai }: FieldInput): FieldPlan {
  const intent = askIntent(query);
  const placement = askPlacement(intent);
  if (placement === 'none') return { sections, placement, intent };
  const answers = sections.filter((section) => ANSWER_SECTIONS.has(section.id));
  const results = sections.filter((section) => !ANSWER_SECTIONS.has(section.id));

  const ask: Section = {
    id: 'ask',
    // No header: the row says what it is, and "Ask AI" over "Ask AI: …" is decoration.
    title: '',
    rows: [
      {
        type: 'ask',
        id: ASK_ROW_ID,
        ask: { question: intent.question, enabled: ai, forced: intent.forced },
      },
    ],
  };
  return {
    sections: placement === 'top' ? [...answers, ask, ...results] : [...answers, ...results, ask],
    placement,
    intent,
  };
}
