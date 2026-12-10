/**
 * How a shortcut looks in the list, and the card its output lands in.
 *
 * The row is a command row's shape (`UnifiedList`'s `CommandRowBody`) — a glyph, the name — because
 * a shortcut is the same kind of thing to a user: a named thing you run. When the field holds the
 * whole name and more, the row says what ↵ will hand over, so the input is seen before it is sent.
 *
 * The card is the field's answer card's frame (`FieldAnswerCard`, `fieldAsk.css`), so a shortcut's
 * output and an AI answer read as the same kind of thing — something to paste — and every hint it
 * draws is a key that does that on this card now.
 */
import type { ShortcutRow } from './shortcutsIpc';
import { holdsKeys, pasteable, STOP_KEYS, type ShortcutCard as Card } from './useShortcutRun';
import '../fieldAsk.css';
import './shortcuts.css';

/** The glyph a shortcut row and card wear. */
export const SHORTCUT_GLYPH = '◆';

export function ShortcutRowBody({ shortcut }: { readonly shortcut: ShortcutRow }) {
  return (
    <div className="dibs-hub-commandrow dibs-hub-shortcutrow">
      <span className="dibs-row-kind" aria-hidden>
        {SHORTCUT_GLYPH}
      </span>
      <span className="dibs-hub-commandtitle">{shortcut.name}</span>
      {shortcut.input !== null && (
        <span className="dibs-hub-shortcutinput">
          with <q>{shortcut.input}</q>
        </span>
      )}
    </div>
  );
}

/**
 * What each key does on the card now — never a key that would not. While it runs, only ⌘.: ↵ and
 * ⎋ are the panel's. Detached and not chosen, ↑ from the top row chooses it; chosen, or never
 * detached, ↵ pastes and ⌘C copies.
 */
export function shortcutCardHints(card: Card): ReadonlyArray<readonly [string, string]> {
  if (card.stage !== 'ended') return [[STOP_KEYS, card.stopping ? 'stopping…' : 'stop']];
  if (!holdsKeys(card)) return [...(pasteable(card) ? ([['↑', 'select, from the top row']] as const) : []), ['esc', 'back']];
  return [
    ...(pasteable(card) ? ([['↵', 'paste'], ['⌘C', 'copy']] as const) : []),
    ...(card.selected ? ([['↓', 'the list']] as const) : []),
    ['esc', 'back'],
  ];
}

export function ShortcutCard({ card }: { readonly card: Card }) {
  const outcome = card.outcome;
  const busy = card.stage !== 'ended';
  return (
    <section
      className="dibs-hub-fieldcard dibs-hub-shortcutcard"
      aria-label={`Shortcut: ${card.name}`}
      aria-busy={busy}
      aria-current={card.selected || undefined}
      data-stage={card.stage}
      data-selected={card.selected || undefined}
    >
      <header className="dibs-hub-fieldcard-question">
        <span className="dibs-hub-fieldcard-glyph" aria-hidden>
          {SHORTCUT_GLYPH}
        </span>
        <span className="dibs-hub-shortcutname">{card.name}</span>
        {card.input !== null && (
          <span className="dibs-hub-fieldcard-via">
            given <q>{card.input}</q>
          </span>
        )}
      </header>
      <div className="dibs-hub-fieldcard-body">
        {card.refused !== null ? (
          <p className="dibs-hub-fieldcard-error" role="alert">
            {card.refused}
          </p>
        ) : busy ? (
          <p className="dibs-hub-fieldcard-waiting">{card.stopping ? 'Stopping…' : 'Running… it may be waiting for you in a dialog.'}</p>
        ) : outcome === null ? null : outcome.state === 'stopped' ? (
          <p className="dibs-hub-fieldcard-stopped">Stopped</p>
        ) : outcome.state === 'failed' ? (
          // The tool's own words (spec §10): never a friendlier sentence instead.
          <p className="dibs-hub-fieldcard-error" role="alert">
            {outcome.message ?? 'It failed and said nothing.'}
          </p>
        ) : outcome.text.trim() === '' ? (
          <p className="dibs-hub-fieldcard-waiting">It ran, and gave nothing back.</p>
        ) : (
          <pre className="dibs-hub-shortcutoutput">{outcome.text}</pre>
        )}
      </div>
      {outcome?.truncated && (
        <p className="dibs-hub-fieldcard-more" role="status">
          It gave back more than Dibs keeps; ↵ pastes the first part shown here.
        </p>
      )}
      <div className="dibs-hub-fieldcard-hints" aria-hidden>
        {shortcutCardHints(card).map(([key, label]) => (
          <span className="dibs-hub-hint" key={key}>
            <kbd>{key}</kbd> {label}
          </span>
        ))}
      </div>
    </section>
  );
}

/** The panel footer's hints while the card holds ↵ — the card's own, nothing else ([`holdsKeys`]). */
export function ShortcutCardHints({ card }: { readonly card: Card }) {
  return (
    <span className="dibs-hub-hints">
      {shortcutCardHints(card).map(([key, label]) => (
        <span className="dibs-hub-hint" key={key}>
          <kbd>{key}</kbd> {label}
        </span>
      ))}
    </span>
  );
}
