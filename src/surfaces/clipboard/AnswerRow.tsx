/**
 * The answer row: the first row of All when the query means something (`useAnswer`).
 *
 * ## Layout
 *
 * Two lines in a row half again as tall as the others. The first is the question as Rust read it,
 * left and muted, and the answer, right and emphasised — `100 USD → AED  ·  367.25 AED`. The
 * second is the subtitle, which is never optional: it says what was assumed (`PST read as
 * Pacific time (PDT on that day)`, `$ read as USD`) and where the answer came from (`Rates 27 Oct
 * · Frankfurter`). One line could not hold both halves and the subtitle; dropping the subtitle
 * would hide exactly the part of the answer a user needs to trust it.
 *
 * Monospace on the answer, for calc's reason: two answers in a row are compared, and
 * proportional digits do not line up.
 *
 * ## What the keys do
 *
 * - **↵ pastes the value** where the user was typing, like a clip (`paste_answer`) — the
 *   design's G1. The value is the paste form, not the row: `367.25`, not `367.25 AED`.
 * - **⌘C copies it**, and leaves the panel open.
 * - On the "Turn on live answers" row, ↵ turns `answers.live` on; the answer follows.
 * - On a row still fetching, neither does anything yet, and the footer offers neither — a hint
 *   for a key that does nothing is AGENTS.md §1.1's first defect.
 */
import type { Answer, AnswerKind } from '@dibs/api';
import './answerRow.css';

/** How much taller than a list row the answer row is: two lines of text, as `textMetrics` sizes one. */
const ANSWER_ROW_SCALE = 1.5;

/** The answer row's height for a list whose rows are `rowHeight`. */
export function answerRowHeight(rowHeight: number): number {
  return Math.round(rowHeight * ANSWER_ROW_SCALE);
}

const GLYPHS: Record<AnswerKind, string> = {
  calculation: '=',
  conversion: '⇄',
  currency: '¤',
  time: '◴',
  date: '▦',
  weather: '☼',
};

/** What ↵ does on this answer: paste it, turn live answers on, fetch it, or nothing yet. */
export type AnswerVerb = 'paste' | 'turnOnLive' | 'fetch' | null;

export function answerVerb(answer: Answer): AnswerVerb {
  if (answer.needsLive) return 'turnOnLive';
  if (answer.fetchOnEnter) return 'fetch';
  if (answer.pending || answer.valueToPaste === '') return null;
  return 'paste';
}

/** The footer's word for ↵ on this row, or `null` when ↵ does nothing here. */
export function answerEnterHint(answer: Answer): string | null {
  switch (answerVerb(answer)) {
    case 'paste':
      return 'paste';
    case 'turnOnLive':
      // The ellipsis says what it is: ↵ asks first (`LiveAnswersConfirm`).
      return 'turn on live answers…';
    case 'fetch':
      return 'get the forecast';
    case null:
      return null;
  }
}

/**
 * Whether the answer row starts with the cursor on it.
 *
 * Only for a strong match: an answer that is not a city still being typed (`fetchOnEnter`, as
 * `weather man` is), and no clip in the list that contains the query — `3pm pst` is a question
 * and also what a copied invite says. Otherwise the cursor starts on the first row below, and the
 * answer is still there, one ↑ away (the re-check, 2026-10-27).
 */
export function answerTakesTheCursor(answer: Answer, query: string, clipTexts: readonly string[]): boolean {
  if (answer.fetchOnEnter) return false;
  const needle = query.trim().toLowerCase();
  return needle === '' || !clipTexts.some((text) => text.toLowerCase().includes(needle));
}

/** Whether ⌘C on this row copies its value — only when there is one to copy. */
export function canCopyAnswer(answer: Answer): boolean {
  return answerVerb(answer) === 'paste';
}

export interface AnswerActions {
  /** Paste the answer to `query` — Rust works it out again and pastes only that. */
  readonly paste: (query: string) => void;
  /** ↵ on an offer: ask whether to turn live answers on — never turn them on outright. */
  readonly turnOnLive: () => void;
  /** Ask Rust to fetch this answer now — a forecast whose city may still be growing. */
  readonly fetch: () => void;
}

/** ↵ on the answer row. */
export function activateAnswer(answer: Answer, actions: AnswerActions): void {
  switch (answerVerb(answer)) {
    case 'paste':
      actions.paste(answer.query);
      return;
    case 'turnOnLive':
      actions.turnOnLive();
      return;
    case 'fetch':
      actions.fetch();
      return;
    case null:
      return;
  }
}

/**
 * Whether `event` is ⌘C meant for the answer: the chord, a value to copy, and no text selected
 * in the field — a selection is what ⌘C copies when there is one, and taking that away would
 * break the field's own copy.
 */
export function isAnswerCopy(event: KeyboardEvent, answer: Answer, chord: (event: KeyboardEvent) => boolean): boolean {
  if (!chord(event) || !canCopyAnswer(answer)) return false;
  const target = event.target;
  if (
    (target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement) &&
    target.selectionStart !== target.selectionEnd
  ) {
    return false;
  }
  return (window.getSelection?.()?.toString() ?? '') === '';
}

export function AnswerRowBody({ answer }: { readonly answer: Answer }) {
  return (
    <div
      className="dibs-hub-answerrow"
      data-kind={answer.kind}
      data-live={answer.needsLive ? 'off' : undefined}
      data-pending={answer.pending ? '' : undefined}
      aria-busy={answer.pending || undefined}
    >
      <span className="dibs-row-kind dibs-hub-answerglyph" aria-hidden>
        {GLYPHS[answer.kind]}
      </span>
      <span className="dibs-hub-answerbody">
        {/* Each part can be cut off by the row's width, so each carries its whole text as a
            tooltip. The subtitle puts its readings first for the same reason (`answers/`). */}
        <span className="dibs-hub-answerline">
          <span className="dibs-hub-answerexpr" title={answer.expression}>
            {answer.expression}
          </span>
          <span className="dibs-hub-answervalue" title={answer.text}>
            {answer.text}
          </span>
        </span>
        <span className="dibs-hub-answersub" title={answer.subtitle}>
          {answer.subtitle}
        </span>
      </span>
    </div>
  );
}
