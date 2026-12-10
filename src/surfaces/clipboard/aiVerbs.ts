/**
 * The one-key verbs: **⌘⇧R** rewrite, **⌘⇧S** summarise, **⌘⇧T** translate, on the row under the
 * cursor in All — the decisions, without a DOM. `useFieldAsk.runVerb` streams the answer into the
 * field's card through `ask_verb`; this module says which keystroke is which verb and what it works
 * on.
 *
 * ## The chord
 *
 * ⌘⇧ and the **physical** key — `event.code` `KeyR`, `KeyS`, `KeyT` — and nothing else held. By
 * position, as every chord in Dibs is (AGENTS.md §2): the letter a key types depends on the
 * layout, and a chord that followed the letter would move on a Russian or a Dvorak keyboard. ⌘R
 * (a file row's reveal), ⌘T (the shell's Terminal), ⌥ and ⌃ chords are someone else's, so the
 * modifiers are exact. The keymap asks `isImeKeystroke` before this, as for every chord.
 *
 * ## What it works on
 *
 * The row under the cursor when it has text of its own: a clip (Rust reads its whole text, not
 * the 4 KiB preview this side holds), a Dibs note, a vault note (at the heading the search
 * matched), the Selection row. **A row with no text of its own refuses**, saying so — an image, a
 * copied file, an application, an answer: what is in the field then is the search that found the
 * row (`saf` for Safari), and sending it would put a search word in front of a model as if the
 * user had written it. What is typed is the text only with no row under the cursor, or on the Ask
 * row, whose whole meaning is the field. Otherwise "Nothing to rewrite here." (§1.1).
 *
 * **A hidden clip is refused here, before Rust is asked**, in Rust's words. It is not a row with
 * no text: the user pressed the key on *that* row, and falling back to the field would answer a
 * different question than the one asked. Rust refuses it too (`ask_verb`); the double refuses it
 * as Rust does (`src/ipc/mock.ts`).
 *
 * ## With Ask off
 *
 * A rewrite and a summary need a model, and with Ask off nothing reaches one: the key says so and
 * where Ask is turned on, and nothing is called. Translation is different — on macOS 26 Apple
 * translates on this Mac with no model at all — so it still goes to `ask_verb`, and Rust decides.
 */
import type { AskVerb, AskVerbSource } from '../ask/types';
import type { KeyEventLike } from './accelerator';
import { UNCERTAIN_TO_AI, clipLabel, clipSecret, clipUncertain } from './format';
import type { Row } from './rows';
import { selectionTitle } from './selection';

/** Each verb's chord, as `verbChord` matches it and the Help sheet prints it. */
export const VERB_KEYS: readonly {
  readonly verb: AskVerb;
  readonly code: string;
  readonly keys: string;
  /** What the Help sheet says it does. */
  readonly label: string;
}[] = [
  { verb: 'rewrite', code: 'KeyR', keys: '⌘⇧R', label: 'rewrite it' },
  { verb: 'summarise', code: 'KeyS', keys: '⌘⇧S', label: 'summarise it' },
  { verb: 'translate', code: 'KeyT', keys: '⌘⇧T', label: 'translate it' },
];

/** The verb this keystroke is, or `null`. */
export function verbChord(event: KeyEventLike): AskVerb | null {
  if (!event.metaKey || !event.shiftKey || event.altKey || event.ctrlKey) return null;
  return VERB_KEYS.find((entry) => entry.code === event.code)?.verb ?? null;
}

/** What a verb works on, and how the card names it — or why it cannot run. */
export type VerbTarget = { readonly source: AskVerbSource; readonly label: string } | { readonly refused: string };

/** The verb's own word, for "Nothing to rewrite here." */
const VERB_WORD: Readonly<Record<AskVerb, string>> = {
  rewrite: 'rewrite',
  summarise: 'summarise',
  translate: 'translate',
};

/** And its past participle, for "nothing is summarised". */
const VERB_DONE: Readonly<Record<AskVerb, string>> = {
  rewrite: 'rewritten',
  summarise: 'summarised',
  translate: 'translated',
};

/** A clip's name on the card: its label, else its first line, cut. */
function clipName(row: Extract<Row, { type: 'clip' }>): string {
  const clip = row.ranked.clip;
  const name = clipLabel(clip) ?? clip.previewText.replace(/\s+/g, ' ').trim();
  return name.length > 40 ? `${name.slice(0, 39)}…` : name;
}

/** See the module comment, "What it works on". */
export function verbTarget(verb: AskVerb, row: Row | undefined, fieldText: string): VerbTarget {
  const word = VERB_WORD[verb];
  switch (row?.type) {
    case undefined:
    case 'ask':
      break;
    case 'clip': {
      const clip = row.ranked.clip;
      if (clipSecret(clip)) return { refused: 'Hidden clips are never sent to an AI provider.' };
      if (clipUncertain(clip)) return { refused: UNCERTAIN_TO_AI };
      if (clip.kind === 'image') return { refused: `An image has no text to ${word}.` };
      if (clip.kind === 'file') return { refused: `A copied file has no text to ${word}.` };
      if (clip.previewText.trim() === '') return { refused: `This clip has no text to ${word}.` };
      return { source: { kind: 'clip', id: clip.id }, label: clipName(row) };
    }
    case 'note':
      return { source: { kind: 'note', id: row.id }, label: row.note.title.trim() || 'Untitled note' };
    case 'vault':
      return row.hit.vaultId
        ? {
            source: {
              kind: 'vault',
              id: row.hit.path,
              vaultId: row.hit.vaultId,
              heading: row.hit.heading ?? null,
            },
            label: row.hit.title,
          }
        : { refused: 'Dibs could not identify which Obsidian vault this note belongs to.' };
    case 'selection':
      return { source: { kind: 'selection' }, label: selectionTitle(row.selection) };
    case 'app':
      return { refused: `${row.app.title} has no text to ${word}.` };
    default:
      return { refused: `There is no text on this row to ${word}.` };
  }
  // On the Ask row, its question — the field without a forcing `? ` (`fieldIntent.askIntent`).
  const typed = row?.type === 'ask' ? row.ask.question.trim() : fieldText.trim();
  if (typed !== '') return { source: { kind: 'text', text: typed }, label: 'what you typed' };
  return { refused: `Nothing to ${word} here.` };
}

/** The verb's past participle — "summarised" — for the card's "only the first … were summarised". */
export function verbDone(verb: AskVerb): string {
  return VERB_DONE[verb];
}

/** With Ask off: the sentence a rewrite or a summary says instead, or `null` — translate goes on. */
export function verbWhileAskIsOff(verb: AskVerb): string | null {
  if (verb === 'translate') return null;
  return `Ask AI is off, so nothing is ${VERB_DONE[verb]} — Settings › Ask turns it on.`;
}
