/**
 * The calendar's row for what is typed, and the card ↵ fills.
 *
 * ## What each moment does
 *
 * - **Typing** asks `agenda_preview` — the grammar and the clock, no EventKit — for the row and the
 *   moment it resolved to. A reply is drawn only while its text is the field's (`useAnswer`'s rule),
 *   so a row read from `remind me at 5 to call` is never drawn — or ↵'d — under `…call Sam`.
 * - **Typing, with `agenda.readAsYouType` on**, also asks `agenda_peek` once the text has been still
 *   for a moment: a read, which Rust answers only once access was granted, and never with a
 *   question or a write.
 * - **↵** sends the text and the row's stamp — never the row's fields — and Rust reads the text
 *   again as the row read it (at the stamp's instant, so ↵ acts on the moment the row showed), asks
 *   macOS the first time, and reads or writes ([`UseAgenda.run`]).
 * - **⌘Z** on a reminder just added takes it back while the window lasts; Rust keeps the clock.
 *
 * ## The card's keys
 *
 * ⎋ closes it; ↵ on "Dibs may not use Calendars" opens System Settings there; ⌘Z undoes a new
 * reminder while the window lasts — and after it, says it is too late rather than passing the key
 * to the list, whose ⌘Z would put back a deleted clip. Everything else is the field's, and the
 * surface drops the card when the text changes — except a card read as you type, which follows
 * the text.
 *
 * **↵ is the card's** once ↵ made it, whatever it says (`fieldAsk.css`: the list behind the card
 * is no longer where the keys go) — and **⌘Z is the card's while it is still asking**. Passed on,
 * a second ↵ reached the row behind the card and added a second reminder, the first with no ⌘Z;
 * and ⌘Z reached the list's undo and put back a deleted clip (bug hunt 030, mini #1).
 *
 * ## One ↵, one reminder
 *
 * **A run in flight blocks another for the same text**, whoever asks — a second ↵, a double click
 * on the row, the row clicked under the card — and **an "Added" card is never replaced by a second
 * write**: the reminder is in Reminders, and ⌘Z on this card is the only way back from it.
 *
 * **A reminder still being written keeps its card** through typing and a hide, as a running
 * shortcut's does, and the card says "Added" with its ⌘Z when the answer lands — dropped, the
 * reminder was written with no card and no ⌘Z, and the same text ↵'d again wrote a second. Kept
 * that way the card is *detached*: ↵ is the list's again, ⌘Z still the reminder's. And **while a
 * reminder's undo window is open, ↵ on its text writes nothing**, card or no card: the card comes
 * back, with its ⌘Z, instead.
 */
import { useCallback, useEffect, useRef, useState } from 'react';
import { isImeKeystroke } from '../../../ui/ime';
import { agendaPeek, agendaPreview, agendaRun, agendaUndo, openAgendaPrivacy, type AgendaAnswer, type AgendaPreview } from './agendaIpc';

const DEBOUNCE_MS = 60;
/** How long the text must be still before a read as you type. */
const SETTLE_MS = 400;

export interface AgendaCard {
  /** `asking` while ↵'s answer is on its way — macOS's question may be up. */
  readonly stage: 'asking' | 'answered';
  /** The text it answers. */
  readonly query: string;
  readonly answer: AgendaAnswer | null;
  /** Why there is no answer — Rust's own sentence. */
  readonly error: string | null;
  /** Read as the user typed, not asked for with ↵. */
  readonly peeked: boolean;
  /** A new reminder was taken back. */
  readonly undone: boolean;
  /** Until when, on this page's clock, ⌘Z is offered. Rust holds the real window. */
  readonly undoUntil: number | null;
  /** ↵ asked it to write — a reminder. */
  readonly writes: boolean;
  /** The text changed, or the panel hid, while it was being written: it stayed, and ↵ is the list's. */
  readonly detached: boolean;
}

export interface UseAgendaOptions {
  readonly notify: (message: string, variant?: 'info' | 'error') => void;
  /** `agenda.readAsYouType`. */
  readonly readAsYouType: boolean;
  /** For a test: the page's clock. */
  readonly now?: () => number;
}

export interface UseAgenda {
  readonly card: AgendaCard | null;
  /** ↵ on the row. */
  readonly run: (preview: AgendaPreview) => void;
  readonly onKeyDown: (event: KeyboardEvent) => boolean;
  /** The text changed or the panel hid: the card goes — except a reminder still being written, kept detached. */
  readonly dismiss: () => void;
}

/**
 * The row for the field's text, or `null` — the ordinary case. Its own hook, apart from the card's,
 * because All's sections are built from it before anything a card needs exists.
 */
export function useAgendaPreview(query: string, enabled: boolean): AgendaPreview | null {
  const [reply, setReply] = useState<AgendaPreview | null>(null);
  const latest = useRef(0);
  useEffect(() => {
    const seq = ++latest.current;
    if (!enabled || query.trim() === '') {
      setReply(null);
      return;
    }
    const timer = setTimeout(() => {
      agendaPreview(query)
        .then((row) => {
          if (seq === latest.current) setReply(row);
        })
        .catch((err: unknown) => {
          if (seq === latest.current) setReply(null);
          console.debug('[agenda] preview unavailable', err);
        });
    }, DEBOUNCE_MS);
    return () => clearTimeout(timer);
  }, [enabled, query]);
  const trimmed = query.trim();
  return enabled && reply !== null && reply.query === trimmed ? reply : null;
}

/**
 * What a second ↵ on an "Added" card says: that the reminder is in already — and ⌘Z only while ⌘Z
 * can still take it back. Past the window ⌘Z says it is too late, so naming it then sends the user
 * to a key that refuses them (AGENTS.md §1.1).
 */
function alreadyAdded(title: string, undoUntil: number | null, at: number): string {
  const undoable = undoUntil !== null && at <= undoUntil;
  return undoable ? `“${title}” is already in Reminders — ⌘Z takes it back.` : `“${title}” is already in Reminders — remove it there if it should not be.`;
}

/** The card ↵ fills — and, with `agenda.readAsYouType` on, the read as the user types. */
export function useAgenda(query: string, enabled: boolean, options: UseAgendaOptions): UseAgenda {
  const [card, setCard] = useState<AgendaCard | null>(null);
  const cardRef = useRef<AgendaCard | null>(null);
  cardRef.current = card;
  const latest = useRef(0);
  const asked = useRef(0);
  /** The text whose ↵ is still being answered — set at once, so a second ↵ in the same tick sees it. */
  const flying = useRef<string | null>(null);
  /** Reminders added this session, by their text, until their undo window ends — card or no card. */
  const added = useRef(new Map<string, { readonly answer: Extract<AgendaAnswer, { type: 'added' }>; readonly undoUntil: number }>());
  const opts = useRef(options);
  opts.current = options;
  const now = useCallback(() => (opts.current.now ?? Date.now)(), []);

  useEffect(() => {
    const seq = ++latest.current;
    const trimmed = query.trim();
    // A card read as you type is about the text; a new text is a new read.
    if (cardRef.current?.peeked && cardRef.current.query !== trimmed) setCard(null);
    if (!enabled || trimmed === '') return;
    const settle = opts.current.readAsYouType
      ? setTimeout(() => {
          agendaPeek(query)
            .then((answer) => {
              if (seq !== latest.current || answer === null) return;
              // ↵'s own card is never replaced by a read the user did not ask for.
              if (cardRef.current !== null && !cardRef.current.peeked) return;
              setCard({ stage: 'answered', query: trimmed, answer, error: null, peeked: true, undone: false, undoUntil: null, writes: false, detached: false });
            })
            .catch((err: unknown) => console.debug('[agenda] peek unavailable', err));
        }, SETTLE_MS)
      : undefined;
    return () => {
      if (settle !== undefined) clearTimeout(settle);
    };
  }, [enabled, query]);

  /** The text changed or the panel hid: the card goes — unless a reminder is still being written. */
  const dismiss = useCallback(() => {
    const shown = cardRef.current;
    if (shown !== null && shown.stage === 'asking' && shown.writes) {
      if (!shown.detached) setCard({ ...shown, detached: true });
      return;
    }
    asked.current += 1;
    setCard(null);
  }, []);

  /** ⎋: the card goes, whatever it is doing. A reminder's answer is still kept (`added`). */
  const close = useCallback(() => {
    asked.current += 1;
    setCard(null);
  }, []);

  // The window's end, as a render. The ⌘Z hint is drawn from the card with the page's clock at
  // render (`agendaCardHints`), and nothing else draws the card again when the 30 seconds are up —
  // so without this the hint went on promising an undo that ⌘Z no longer did.
  useEffect(() => {
    const until = card?.undoUntil ?? null;
    if (card === null || until === null) return;
    const shown = card;
    const expire = () => setCard((was) => (was === shown ? { ...was, undoUntil: null } : was));
    const left = until - now();
    if (left < 0) {
      expire();
      return;
    }
    // A millisecond past it, so `now() <= undoUntil` is already false when this runs.
    const timer = setTimeout(expire, left + 1);
    return () => clearTimeout(timer);
  }, [card, now]);

  const run = useCallback(
    (preview: AgendaPreview) => {
      if (flying.current === preview.query) {
        opts.current.notify('Still asking your calendar — the answer lands here.');
        return;
      }
      const shown = cardRef.current;
      // A reminder still being written keeps its card, and so its ⌘Z, until its answer lands —
      // through another row's ↵ as through typing and a hide. Replaced, it landed with no card;
      // or the second row took the EventKit thread and the reminder was refused with nothing to
      // say so. (⎋ closes it, and then another row may ask.)
      if (flying.current !== null && shown !== null && shown.stage === 'asking' && shown.writes) {
        opts.current.notify('Still adding your reminder — ↵ again once its card says it is in.');
        return;
      }
      if (shown !== null && !shown.peeked && shown.query === preview.query && shown.answer?.type === 'added' && !shown.undone) {
        opts.current.notify(alreadyAdded(shown.answer.title, shown.undoUntil, now()));
        return;
      }
      // Added already, and still undoable, with its card gone: no second write — the card comes
      // back, so its ⌘Z is at hand again.
      const kept = added.current.get(preview.query);
      if (kept !== undefined && now() <= kept.undoUntil) {
        asked.current += 1;
        setCard({ stage: 'answered', query: preview.query, answer: kept.answer, error: null, peeked: false, undone: false, undoUntil: kept.undoUntil, writes: true, detached: false });
        opts.current.notify(alreadyAdded(kept.answer.title, kept.undoUntil, now()));
        return;
      }
      if (kept !== undefined) added.current.delete(preview.query);
      const mine = ++asked.current;
      flying.current = preview.query;
      const writes = preview.writes;
      setCard({ stage: 'asking', query: preview.query, answer: null, error: null, peeked: false, undone: false, undoUntil: null, writes, detached: false });
      // Kept as it was when the answer lands: still detached, if the text moved on meanwhile.
      const detached = () => cardRef.current?.detached ?? false;
      agendaRun(preview)
        .then((answer) => {
          const undoUntil = answer.type === 'added' ? now() + answer.undoSeconds * 1000 : null;
          // Remembered whatever became of the card: ⎋ may have closed it, and the reminder is in.
          if (answer.type === 'added' && undoUntil !== null) added.current.set(preview.query, { answer, undoUntil });
          if (asked.current !== mine) return;
          setCard({ stage: 'answered', query: preview.query, answer, error: null, peeked: false, undone: false, undoUntil, writes, detached: detached() });
        })
        .catch((err: unknown) => {
          if (asked.current !== mine) return;
          setCard({
            stage: 'answered',
            query: preview.query,
            answer: null,
            error: String(err instanceof Error ? err.message : err),
            peeked: false,
            undone: false,
            undoUntil: null,
            writes,
            detached: detached(),
          });
        })
        .finally(() => {
          // Whatever happened to the card meanwhile — a dismissed card's run was still in flight.
          if (flying.current === preview.query) flying.current = null;
        });
    },
    [now],
  );

  const onKeyDown = useCallback(
    (event: KeyboardEvent): boolean => {
      if (isImeKeystroke(event)) return false;
      const current = cardRef.current;
      if (current === null) return false;
      const plain = !event.metaKey && !event.altKey && !event.ctrlKey && !event.shiftKey;
      if (event.key === 'Escape' && plain) {
        event.preventDefault();
        close();
        return true;
      }
      const answer = current.answer;
      if ((event.key === 'Enter' || event.code === 'NumpadEnter') && plain) {
        // A card the text or a hide moved on from is not ↵'s, whatever it answered: ↵ is the
        // list's, for what is typed now — a fresh open's ↵ pastes the top clip, as the footer says.
        if (current.detached) return false;
        if (answer?.type === 'needsAccess' && !answer.restricted) {
          event.preventDefault();
          openAgendaPrivacy(answer.entity).catch((err: unknown) => opts.current.notify(String(err instanceof Error ? err.message : err), 'error'));
          return true;
        }
        // A card read as you type is not ↵'s either: ↵ on the row asks for real.
        if (current.peeked) return false;
        // ↵ made this card, so ↵ is the card's — never the row's behind it.
        event.preventDefault();
        if (current.stage === 'asking') opts.current.notify('Still asking your calendar — the answer lands here.');
        else if (answer?.type === 'added' && !current.undone) opts.current.notify(alreadyAdded(answer.title, current.undoUntil, now()));
        // Taken, so never silent (AGENTS.md §1.1): the list's ↵ is back once the card is.
        else opts.current.notify('esc goes back to the list.');
        return true;
      }
      const undoChord = event.code === 'KeyZ' && event.metaKey && !event.shiftKey && !event.altKey && !event.ctrlKey;
      if (undoChord && current.stage === 'asking') {
        // Not the list's: its ⌘Z would put back a deleted clip while the card asks about a reminder.
        event.preventDefault();
        opts.current.notify('Still asking your calendar — ⌘Z can take a reminder back once it is added.');
        return true;
      }
      // ⌘Z on a card that says "Added to Reminders" is about that reminder, whenever it is pressed.
      // Not claimed, it reaches the list's own ⌘Z, which puts back the last *deleted clip*
      // (`undoDelete`) while the card goes on saying the reminder was added — so past the window,
      // or after it was taken back, the card keeps the key and says why it did nothing (§1.1).
      if (undoChord && answer?.type === 'added') {
        event.preventDefault();
        if (current.undone) {
          opts.current.notify(`“${answer.title}” is already removed from Reminders.`);
          return true;
        }
        if (current.undoUntil === null || now() > current.undoUntil) {
          // Rust's own sentence for it (`AgendaError::UndoExpired`).
          opts.current.notify('It is too late to undo that here — remove it in Reminders.');
          return true;
        }
        agendaUndo(answer.undoToken)
          .then(() => {
            added.current.delete(current.query);
            setCard((was) => (was === current ? { ...was, undone: true, undoUntil: null } : was));
            opts.current.notify(`Removed “${answer.title}” from Reminders.`);
          })
          .catch((err: unknown) => opts.current.notify(String(err instanceof Error ? err.message : err), 'error'));
        return true;
      }
      return false;
    },
    [close, now],
  );

  return { card, run, onKeyDown, dismiss };
}

/** The one empty list, so a render without suggestions hands the sections memo the same array. */
const NO_SUGGESTIONS: readonly AgendaPreview[] = [];

/** What `@calendar` offers before anything is typed: the three reads, in the order people want them. */
export const AGENDA_SUGGESTIONS = ['agenda', 'tomorrow', 'next meeting'] as const;

/**
 * `@calendar` with nothing typed: the rows for [`AGENDA_SUGGESTIONS`], read the way any typed text
 * is — so each says its own date — and only while `on`. Nothing is read from the calendar here.
 */
export function useAgendaSuggestions(on: boolean): readonly AgendaPreview[] {
  const [rows, setRows] = useState<readonly AgendaPreview[]>(NO_SUGGESTIONS);
  useEffect(() => {
    if (!on) {
      setRows(NO_SUGGESTIONS);
      return;
    }
    let cancelled = false;
    Promise.all(AGENDA_SUGGESTIONS.map((text) => agendaPreview(text).catch(() => null)))
      .then((found) => {
        if (!cancelled) setRows(found.filter((row): row is AgendaPreview => row !== null));
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [on]);
  return rows;
}
