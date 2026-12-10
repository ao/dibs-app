/**
 * What ⌘↵ does on the row under the cursor: **attach** it — a chip on the card, nothing sent until
 * ↵ — or **send** the question in the field, taking the row along by `useFieldAsk`'s ride-along
 * rule. The owner's rule for 0.3.0 is "nothing is sent until ↵", and this is the judgement it
 * needs: a ⌘↵ pressed on a row the user just *found* must not put the search box's contents in
 * front of a model, and one pressed after a question must not sit on it.
 *
 * ## The decision, in order
 *
 * 1. **`? ` and a word** forces Ask (`fieldIntent.askIntent`): send. The user said so.
 * 2. **An empty field** (whitespace is empty): attach the row, if it can ride along; otherwise
 *    there is nothing to do, and the reason is said (§1.1). Never a send: there is no question.
 * 3. **A question** in the field — plainly one, by the rule below: send.
 * 4. **Anything else typed, on a row that can ride along**: attach it, and **keep what was typed**
 *    (`keep`), selected, as the composing card's question — the owner's ruling after the bug hunt
 *    (I1, I5, #13): typed text is never thrown away. It is a request ("convert to json"), which ↵
 *    then asks about the row, or the search that found the row, which the first key typed
 *    replaces. Only a path on a file row is not kept: it is where the file was found, and never a
 *    question (↵ on a composing card leaves a path to the row, `useFieldAsk`).
 * 5. **The Ask row** under the cursor: send — the user chose it, so ⌘↵ there is asking.
 * 6. **Anything else typed, on a row that carries nothing** — a command, a scope word, an answer
 *    row, a hidden clip: nothing is sent, and the sentence says how to ask (§1.1). 0.3.0's first
 *    cut sent the field from there, which put a row's own search ("@cal", a shortcut's name) in
 *    front of a model.
 *
 * ## What a question is
 *
 * Exactly: the trimmed text **ends with a question mark** (`?`, the full-width `？`, the Arabic
 * `؟`), or its **first word** is one of [`OPENERS`] — a question word, a one-key verb's name, or a
 * request word that rarely starts a search (`explain`, `describe`, `define`, `write`, `compare`,
 * `please`) — or its **first two words** are one of [`OPENING_PHRASES`] (`can you`, `could you`,
 * `would you`, `tell me`, `help me`). Words are compared whole, case folded and with an apostrophe
 * tail dropped (`what’s` is `what`, `whatsapp` is not). **Never by length**: an earlier rule called
 * four words a question, and `invoice from acme corp` — how a clip is found — went to a model. And
 * never a word that opens ordinary searches on its own: `may` (a month), `will` (a name), `list`,
 * `do`, `can` (`can opener`), `which`, `make`, `fix` — a request that starts with one is kept and
 * asked on ↵ (step 4), so leaving it out costs one key, while counting it sent searches (the bug
 * hunt's #13). The request words came back after the re-check found the list over-pruned: "can you
 * summarise this" attached a row instead of asking. A mark *inside* the text (`?utm_source=`) is
 * not a question, as `fieldIntent`'s forced `?` rule says too. English openers only: a question in
 * another language counts by its mark.
 *
 * ## What cannot ride along
 *
 * A hidden clip (absent from every verb, `ai.ask` included — AGENTS.md §1.4), an image or a file
 * clip (no text — `actions::carries_text`), a clip with no text at all, and every row that is not
 * a thing: the Ask row, an answer, a command, Dibs's own commands, the Help sheet's prefixes, a
 * scope word, the empty-scope line, a conversation. They are never attached; with a question the
 * question goes alone, as it always has. `askOrAttach.test.ts` holds both halves over a corpus and
 * a property loop.
 *
 * A shell run is not here: it is not a row of All, and the `!` scope's ⌘↵ is the shell's own ask
 * (`shell/useShell.ts`), which already sends a run's context with its fix-or-explain question.
 *
 * ## And what the footer says ⌘↵ will do
 *
 * [`cmdEnterHint`], from the same decision, so the hint and the key cannot disagree (§1.1).
 */
import { askIntent } from './fieldIntent';
import { UNCERTAIN_TO_AI, clipSecret, clipUncertain } from './format';
import type { Row } from './rows';

/** A row as this decision sees it: only what ⌘↵ needs to know about it. */
export type AttachSubject =
  /** `rides` is false for a hidden clip, an image, a file clip and a clip with no text; `why` says why. */
  | { readonly kind: 'clip'; readonly rides: boolean; readonly why: string | null }
  | { readonly kind: 'note' }
  | { readonly kind: 'vault' }
  | { readonly kind: 'file'; readonly path: string }
  | { readonly kind: 'app'; readonly name: string; readonly alias: string | null }
  | { readonly kind: 'selection' }
  /** The Ask row: the user chose it, so ⌘↵ there asks whatever is typed. It carries nothing. */
  | { readonly kind: 'ask' }
  /** A row that is not a thing, or no row at all: it carries nothing. */
  | { readonly kind: 'other' };

export type AskOrAttach =
  | { readonly action: 'send' }
  /**
   * `keep`: what was typed stays in the field, selected — the question to ask about the row on ↵,
   * or the search that found it, which typing replaces. `false` for an empty field and a path.
   */
  | { readonly action: 'attach'; readonly keep: boolean }
  /** Nothing to do, and the sentence that says so. */
  | { readonly action: 'nothing'; readonly why: string };

/** The words a question opens with. Whole words; see the module comment. */
export const OPENERS: ReadonlySet<string> = new Set([
  // Interrogatives, and the auxiliaries a yes/no question opens with that no search does.
  'what', 'why', 'how', 'when', 'where', 'who', 'whom', 'whose',
  'is', 'are', 'was', 'were', 'does', 'did', 'could', 'should', 'would',
  // The one-key verbs' own names, and their kin: only a request to a model starts with one.
  'summarise', 'summarize', 'translate', 'rewrite', 'proofread', 'shorten',
  // Request words that rarely start a search.
  'explain', 'describe', 'define', 'write', 'compare', 'please',
]);

/** The two words a request opens with, where the first alone opens searches too (`can opener`). */
export const OPENING_PHRASES: ReadonlySet<string> = new Set(['can you', 'could you', 'would you', 'tell me', 'help me']);

const ENDS_WITH_A_QUESTION_MARK = /[?？؟]$/u;

/** A word, case folded, its apostrophe tail and any punctuation round it dropped. */
function bare(word: string): string {
  return word
    .toLowerCase()
    .split(/['’]/)[0]!
    .replace(/^[^\p{L}\p{N}]+|[^\p{L}\p{N}]+$/gu, '');
}

/** Whether the field holds a question — the exact rule is the module comment's. */
export function isQuestion(text: string): boolean {
  const trimmed = text.trim();
  if (trimmed === '') return false;
  if (ENDS_WITH_A_QUESTION_MARK.test(trimmed)) return true;
  const [first = '', second = ''] = trimmed.split(/\s+/);
  return OPENERS.has(bare(first)) || OPENING_PHRASES.has(`${bare(first)} ${bare(second)}`);
}

/** A clip's text can ride along unless it is hidden, has none, or is an image or a file. */
function clipSubject(row: Extract<Row, { type: 'clip' }>): AttachSubject {
  const clip = row.ranked.clip;
  if (clipSecret(clip)) {
    return { kind: 'clip', rides: false, why: 'Hidden clips are never sent to an AI provider — type a question to ask without it.' };
  }
  // Rust refuses it as it refuses a hidden one (`ask_attachment`): no ⌘↵ attach is drawn.
  if (clipUncertain(clip)) {
    return { kind: 'clip', rides: false, why: `${UNCERTAIN_TO_AI.replace(/\.$/, '')} — type a question to ask without it.` };
  }
  if (clip.kind === 'image') return { kind: 'clip', rides: false, why: 'An image has no text to attach — type a question to ask without it.' };
  if (clip.kind === 'file') return { kind: 'clip', rides: false, why: 'A copied file has no text to attach — type a question to ask without it.' };
  if (clip.previewText.trim() === '') return { kind: 'clip', rides: false, why: 'This clip has no text to attach — type a question to ask without it.' };
  return { kind: 'clip', rides: true, why: null };
}

/** The row under the cursor, as this decision sees it. */
export function subjectOf(row: Row | undefined): AttachSubject {
  switch (row?.type) {
    case 'clip':
      return clipSubject(row);
    case 'note':
      return { kind: 'note' };
    case 'vault':
      return { kind: 'vault' };
    case 'file':
      return { kind: 'file', path: row.file.path };
    case 'app':
      return { kind: 'app', name: row.app.title, alias: row.app.alias };
    case 'selection':
      return { kind: 'selection' };
    case 'ask':
      return { kind: 'ask' };
    default:
      return { kind: 'other' };
  }
}

/** Whether ⌘↵ could ever attach this row. */
export function canRideAlong(subject: AttachSubject): boolean {
  if (subject.kind === 'clip') return subject.rides;
  return subject.kind !== 'other' && subject.kind !== 'ask';
}

/**
 * The field as a path: `／` and `～` are what an input method types for `/` and `~` (NFKC folds
 * both), and `〜`, the wave dash, is what a Japanese one types for `~` (NFKC leaves it).
 */
function asPath(typed: string): string {
  return typed.normalize('NFKC').replace(/^〜/, '~');
}

/**
 * Whether the field holds a path (`/…`, `~…`, in their full-width forms too): somewhere to go,
 * never a question. ↵ on a composing card leaves such a field to the row (`useFieldAsk`).
 */
export function looksLikePath(text: string): boolean {
  const path = asPath(text.trim());
  return path.startsWith('/') || path.startsWith('~');
}

/** How to ask, said where ⌘↵ kept the text and sent nothing (the module comment, step 6). */
const HOW_TO_ASK = '⌘↵ asks a question: end it with “?”, or press ↵ on the Ask row.';

/** ⌘↵'s decision for this field text on this row. */
export function askOrAttach(fieldText: string, subject: AttachSubject): AskOrAttach {
  if (askIntent(fieldText).forced) return { action: 'send' };
  const rides = canRideAlong(subject);
  const typed = fieldText.trim();
  if (typed === '') {
    if (rides) return { action: 'attach', keep: false };
    return {
      action: 'nothing',
      why: subject.kind === 'clip' && subject.why !== null ? subject.why : 'Type a question first — ⌘↵ asks it.',
    };
  }
  if (isQuestion(typed)) return { action: 'send' };
  if (rides) return { action: 'attach', keep: !(subject.kind === 'file' && looksLikePath(typed)) };
  if (subject.kind === 'ask') return { action: 'send' };
  // A row that cannot ride along: its own reason, then how to ask.
  const reason = subject.kind === 'clip' && subject.why !== null ? subject.why.split(' — ')[0]! : null;
  return { action: 'nothing', why: reason === null ? HOW_TO_ASK : `${reason} — ${HOW_TO_ASK}` };
}


/**
 * What the footer says ⌘↵ will do here: `attach`, `ask`, or `null` where it does nothing worth
 * naming (an empty field on a row that cannot ride along) — and with Ask off it never attaches,
 * and asks only by putting the cursor on the Ask row (`useFieldAsk.askFrom`).
 */
export function cmdEnterHint(fieldText: string, subject: AttachSubject, aiEnabled: boolean): 'attach' | 'ask' | null {
  if (!aiEnabled) return askIntent(fieldText).question === '' ? null : 'ask';
  const decision = askOrAttach(fieldText, subject).action;
  return decision === 'attach' ? 'attach' : decision === 'send' ? 'ask' : null;
}
