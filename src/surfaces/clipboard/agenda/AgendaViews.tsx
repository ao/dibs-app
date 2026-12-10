/**
 * The calendar's row and the card ↵ fills.
 *
 * **The row always says the moment it resolved to** — `Today, 5:00 PM`, `In 20 minutes · 10:20 AM`,
 * `Wed 28 Oct` — because a reading the user did not mean must be seen before ↵, not after; and a row
 * that will *write* says so (`adds to Reminders`), because that ↵ changes something outside Dibs.
 *
 * The card is the field's answer card's frame (`fieldAsk.css`), and every hint on it is a key that
 * does that now: ⌘Z only while the reminder can still be taken back, ↵ only where it opens System
 * Settings.
 */
import type { AgendaEventRow, AgendaPreview } from './agendaIpc';
import type { AgendaCard as Card } from './useAgenda';
import '../fieldAsk.css';
import './agenda.css';

export const AGENDA_GLYPH = '▦';

export function AgendaRowBody({ agenda }: { readonly agenda: AgendaPreview }) {
  return (
    <div className="dibs-hub-commandrow dibs-hub-agendarow">
      <span className="dibs-row-kind" aria-hidden>
        {AGENDA_GLYPH}
      </span>
      <span className="dibs-hub-commandtitle">{agenda.title}</span>
      <span className="dibs-hub-agendawhen">
        {agenda.when}
        {agenda.writes ? ' · adds to Reminders' : ''}
      </span>
    </div>
  );
}

/** The card's keys now — never a key that would not do what it says. */
export function agendaCardHints(card: Card, now: number): ReadonlyArray<readonly [string, string]> {
  const answer = card.answer;
  const hints: (readonly [string, string])[] = [];
  // Not on a detached card: its ↵ is the list's (`useAgenda`).
  if (answer?.type === 'needsAccess' && !answer.restricted && !card.detached) hints.push(['↵', 'open System Settings']);
  if (answer?.type === 'added' && !card.undone && card.undoUntil !== null && now <= card.undoUntil) hints.push(['⌘Z', 'undo']);
  hints.push(['esc', 'back']);
  return hints;
}

function EventLine({ event }: { readonly event: AgendaEventRow }) {
  return (
    <li className="dibs-hub-agendaevent" data-now={event.now || undefined}>
      <span className="dibs-hub-agendatime">{event.time}</span>
      <span className="dibs-hub-agendatitle">{event.title}</span>
      {event.calendar !== '' && <span className="dibs-hub-agendacalendar">{event.calendar}</span>}
      {event.location !== null && <span className="dibs-hub-agendalocation">{event.location}</span>}
    </li>
  );
}

function Body({ card }: { readonly card: Card }) {
  if (card.error !== null) {
    return (
      <p className="dibs-hub-fieldcard-error" role="alert">
        {card.error}
      </p>
    );
  }
  const answer = card.answer;
  if (answer === null) return <p className="dibs-hub-fieldcard-waiting">Asking your calendar… macOS may ask you first.</p>;
  switch (answer.type) {
    case 'day':
      return (
        <>
          <p className="dibs-hub-agendahead">{answer.title}</p>
          {answer.events.length === 0 ? (
            <p className="dibs-hub-fieldcard-waiting">Nothing on.</p>
          ) : (
            <ul className="dibs-hub-agendalist">
              {answer.events.map((event, i) => (
                <EventLine key={`${i}-${event.title}`} event={event} />
              ))}
            </ul>
          )}
          {answer.more > 0 && <p className="dibs-hub-fieldcard-more">…and {answer.more} more.</p>}
        </>
      );
    case 'next':
      return (
        <>
          {answer.current.length > 0 && (
            <>
              <p className="dibs-hub-agendahead">Now</p>
              <ul className="dibs-hub-agendalist">
                {answer.current.map((event, i) => (
                  <EventLine key={`now-${i}`} event={event} />
                ))}
              </ul>
            </>
          )}
          {answer.next === null ? (
            // "Else" only after something that is on now.
            <p className="dibs-hub-fieldcard-waiting">{answer.current.length > 0 ? 'Nothing else in the next 7 days.' : 'Nothing in the next 7 days.'}</p>
          ) : (
            <>
              <p className="dibs-hub-agendahead">Next{answer.when !== null ? ` · ${answer.when}` : ''}</p>
              <ul className="dibs-hub-agendalist">
                <EventLine event={answer.next} />
              </ul>
            </>
          )}
        </>
      );
    case 'added':
      return card.undone ? (
        <p className="dibs-hub-fieldcard-stopped">Removed “{answer.title}” from Reminders.</p>
      ) : (
        <p className="dibs-hub-agendahead">
          Added to Reminders: <q>{answer.title}</q> — {answer.when}
        </p>
      );
    case 'needsAccess':
      return (
        <p className="dibs-hub-fieldcard-error" role="alert">
          {answer.message}
        </p>
      );
  }
}

export function AgendaCard({ card, now }: { readonly card: Card; readonly now: number }) {
  return (
    <section className="dibs-hub-fieldcard dibs-hub-agendacard" aria-label="Calendar" aria-busy={card.stage === 'asking'} data-stage={card.stage}>
      <header className="dibs-hub-fieldcard-question">
        <span className="dibs-hub-fieldcard-glyph" aria-hidden>
          {AGENDA_GLYPH}
        </span>
        <q>{card.query}</q>
        {card.peeked && <span className="dibs-hub-fieldcard-via">as you type</span>}
      </header>
      <div className="dibs-hub-fieldcard-body">
        <Body card={card} />
      </div>
      <div className="dibs-hub-fieldcard-hints" aria-hidden>
        {agendaCardHints(card, now).map(([key, label]) => (
          <span className="dibs-hub-hint" key={key}>
            <kbd>{key}</kbd> {label}
          </span>
        ))}
      </div>
    </section>
  );
}

/** The panel footer's hints while the card holds the keyboard — the card's own, nothing else. */
export function AgendaCardHints({ card, now }: { readonly card: Card; readonly now: number }) {
  return (
    <span className="dibs-hub-hints">
      {agendaCardHints(card, now).map(([key, label]) => (
        <span className="dibs-hub-hint" key={key}>
          <kbd>{key}</kbd> {label}
        </span>
      ))}
    </span>
  );
}
