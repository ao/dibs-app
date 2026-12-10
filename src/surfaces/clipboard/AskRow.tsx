/**
 * The Ask row: "Ask AI: ‘<query>’", or — with Ask AI off — the offer to turn it on.
 *
 * Its own file so `UnifiedList` gains one `case`, and so the copy lives beside the reason for
 * it. The row is placed by `fieldIntent.arrangeField`; what ↵ does on it is `useFieldAsk`'s.
 *
 * ## Off, it opens Ask and sends nothing
 *
 * The same promise as `AskOff`: while the switch is off nothing is sent anywhere, and a row in a
 * list never turns the switch on. ↵ or a click opens the Ask tab's own card with the question
 * waiting — exactly what ⌘5 does — and the switch is that card's button.
 */
import type { Row } from './rows';
import './fieldAsk.css';

type AskModel = Extract<Row, { type: 'ask' }>['ask'];

export function AskRowBody({ ask }: { readonly ask: AskModel }) {
  return (
    <div className="dibs-hub-askrow" data-enabled={ask.enabled}>
      <span className="dibs-row-kind dibs-hub-askglyph" aria-hidden>
        {/* A speech bubble with a spark: Ask, as distinct from a saved conversation's plain bubble. */}
        <svg viewBox="0 0 16 16">
          <path
            d="M2.5 3.5h11v7h-6l-3 2.5v-2.5h-2z"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.4"
            strokeLinejoin="round"
          />
          <path d="M8 5.2v3.1M6.45 6.75h3.1" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" />
        </svg>
      </span>
      <span className="dibs-hub-asktitle">
        Ask AI: <q className="dibs-hub-askquestion">{ask.question}</q>
      </span>
      <span className="dibs-hub-askwhy">{ask.enabled ? 'your own model' : 'off — opens Ask, sends nothing'}</span>
    </div>
  );
}
