/**
 * ↵ on a shortcut row: the run, and the card its output lands in.
 *
 * ## The card's keys, while it is up
 *
 * **The card never takes ↵ or ⎋ from the panel while its run is going** — a run has no deadline,
 * and a card that held ↵ ("Still running") and ⎋ (stop) for as long as it ran trapped both keys
 * for minutes:
 *
 * - **⌘.** — the Mac's own cancel key — **stops** a run that is still going (⌃C to its process
 *   group, `shell::run`), from any tab (`ClipboardSurface`'s hub keys, [`UseShortcutRun.stop`]).
 *   Pressed before Rust has answered with the run's id, the stop is sent the moment it does. The
 *   card says "⌘. stop" while it runs.
 * - **↵ and ⎋ keep their meaning** while it runs: ↵ is the row's under the cursor, ⎋ the text's,
 *   the chip's, the window's ([`isStopChord`] is the only key a running card answers).
 * - **Once it has ended**, ↵ pastes the output where the user was typing — by run id, so Rust pastes
 *   what it kept and the webview never sends text back — and ⌘C copies it, unless text is selected
 *   in the field or on the card; ⎋ closes the card.
 *
 * **A live run's card stays, with its Stop**, through typing and through a hide, and the panel shown
 * again shows it: dropped, it left a run with no deadline and nothing on screen to stop it (bug hunt
 * 030, mini #2). Kept that way it is **detached**: when it ends, ↵ and ⌘C are still the list's — a
 * fresh open's ↵ pastes the top clip, as every fresh open's does — until the user **selects the card,
 * with ↑ from the top row** ([`UseShortcutRun.select`]); then ↵ pastes its output and ↓ goes back
 * to the list. A second row is not started while one runs: its card would replace the live one.
 *
 * A composition owns the bare keys (`isImeKeystroke`): ↵ that accepts a candidate is not a paste.
 */
import { useCallback, useEffect, useRef, useState } from 'react';
import { isImeKeystroke } from '../../../ui/ime';
import { matchesChord, parseAccelerator, type KeyEventLike } from '../accelerator';
import {
  cancelShortcut,
  copyShortcutOutput,
  inputOf,
  pasteShortcutOutput,
  runShortcut,
  type ShortcutOutcome,
  type ShortcutRow,
} from './shortcutsIpc';

/** What the card shows. */
export interface ShortcutCard {
  /** `starting` until Rust says it is running; `running` until it ends; then `ended`. */
  readonly stage: 'starting' | 'running' | 'ended';
  readonly name: string;
  /** The text handed over, if any — shown, so the user sees what the shortcut was given. */
  readonly input: string | null;
  readonly runId: string | null;
  readonly outcome: ShortcutOutcome | null;
  /** Why it did not start — Rust's own sentence. */
  readonly refused: string | null;
  /** The stop was asked for and is on its way. */
  readonly stopping: boolean;
  /** The text changed, or the panel hid, while it ran: the card stayed, and ↵ is the list's. */
  readonly detached: boolean;
  /** Chosen with ↑ from the top row: a detached card's ↵ and ⌘C are its own again. */
  readonly selected: boolean;
}

/** ⌘. — the Mac's cancel key — the stop for a running shortcut. Free in every chord table (`rowChords.test.ts`). */
export const STOP_KEYS = '⌘.';
const STOP_CHORD = parseAccelerator('Cmd+Period');

/**
 * Whether `event` is ⌘.: by the character — the Mac's cancel key is ⌘ and whatever key types a full
 * stop, which on some layouts needs ⇧ — and by `code`, as the chords here are, **only when that key
 * types no other character**. The US full stop's key is V on Dvorak and : on AZERTY: by code alone,
 * the field's ⌘V was taken from it and cancelled. A layout whose letters are not Latin (Cyrillic,
 * Greek) keeps ⌘ on the US keys, and its letter there is not ASCII, so that key is still ⌘..
 * Never with ⌃ or ⌥.
 */
export function isStopChord(event: KeyEventLike & { readonly key?: string }): boolean {
  if (event.key === '.' && event.metaKey && !event.ctrlKey && !event.altKey) return true;
  const another = typeof event.key === 'string' && /^[!-~]$/.test(event.key);
  return !another && matchesChord(event, STOP_CHORD);
}

/** Whether the card has ↵ and ⌘C: ended, and not detached — or detached and selected. */
export function holdsKeys(card: ShortcutCard | null): boolean {
  return card !== null && card.stage === 'ended' && (!card.detached || card.selected);
}

export interface UseShortcutRunOptions {
  /** A short message at the foot of the panel. */
  readonly notify: (message: string, variant?: 'info' | 'error') => void;
}

export interface UseShortcutRun {
  readonly card: ShortcutCard | null;
  /** ↵ on a row. */
  readonly start: (row: ShortcutRow) => void;
  /** The card's keys; `true` when the key was the card's. */
  readonly onKeyDown: (event: KeyboardEvent) => boolean;
  /** The text changed or the panel hid: close the card — unless its run is going, whose card stays, detached. */
  readonly dismiss: () => void;
  /** ⌘.: stop the run that is going. `false` when none is. */
  readonly stop: () => boolean;
  /** ↑ from the top row: choose a detached, finished card, so ↵ pastes its output. `false` when there is none to choose. */
  readonly select: () => boolean;
  /** The list's cursor moved off the top row: a chosen card gives ↵ and ⌘C back to the list, where the cursor is drawn. */
  readonly deselect: () => void;
  /** Whether the card has ↵ and ⌘C now ([`holdsKeys`]). */
  readonly holdsKeys: boolean;
}

/** Whether the card has output ↵ can paste. */
export function pasteable(card: ShortcutCard | null): boolean {
  return card?.stage === 'ended' && card.outcome?.state === 'done' && card.outcome.text.trim() !== '';
}

export function useShortcutRun({ notify }: UseShortcutRunOptions): UseShortcutRun {
  const [card, setCard] = useState<ShortcutCard | null>(null);
  const cardRef = useRef<ShortcutCard | null>(null);
  cardRef.current = card;
  /** Which start the card belongs to, so a late event from a dismissed run is not drawn. */
  const generation = useRef(0);
  /** The start whose stop was asked for before Rust named its run: cancelled once it does. */
  const stopOnStart = useRef<number | null>(null);
  /** The start whose run is still going, and its name — set at once, so a second start in the same tick sees it. */
  const live = useRef<{ readonly start: number; readonly name: string } | null>(null);
  const notifyRef = useRef(notify);
  notifyRef.current = notify;

  const close = useCallback(() => {
    generation.current += 1;
    setCard(null);
  }, []);

  const dismiss = useCallback(() => {
    // A live run keeps its card, and so its Stop, until it ends — detached, so ↵ is the list's.
    if (live.current !== null) {
      setCard((was) => (was === null || was.detached ? was : { ...was, detached: true, selected: false }));
      return;
    }
    close();
  }, [close]);

  const stop = useCallback((): boolean => {
    const current = cardRef.current;
    const going = live.current;
    if (current === null || current.stage === 'ended' || going === null) return false;
    if (current.stopping) return true;
    setCard((was) => (was === null ? was : { ...was, stopping: true }));
    if (current.runId !== null) {
      cancelShortcut(current.runId).catch((err: unknown) => notifyRef.current(String(err instanceof Error ? err.message : err), 'error'));
    } else {
      // Rust has the ↵ but has not named the run yet: `start`'s answer sends the stop.
      stopOnStart.current = going.start;
    }
    return true;
  }, []);

  const select = useCallback((): boolean => {
    const current = cardRef.current;
    if (current === null || !current.detached || current.selected || !pasteable(current)) return false;
    setCard((was) => (was === null ? was : { ...was, selected: true }));
    return true;
  }, []);

  const deselect = useCallback(() => {
    setCard((was) => (was === null || !was.selected ? was : { ...was, selected: false }));
  }, []);

  const start = useCallback((row: ShortcutRow) => {
    if (live.current !== null) {
      notifyRef.current(`“${live.current.name}” is still running — ${STOP_KEYS} stops it.`);
      return;
    }
    const mine = ++generation.current;
    live.current = { start: mine, name: row.name };
    const ended = () => {
      if (live.current?.start === mine) live.current = null;
    };
    const input = inputOf(row);
    setCard({
      stage: 'starting',
      name: row.name,
      input: input.kind === 'text' ? input.text : null,
      runId: null,
      outcome: null,
      refused: null,
      stopping: false,
      detached: false,
      selected: false,
    });
    runShortcut(row.id, input, (event) => {
      ended();
      if (generation.current !== mine) return;
      setCard((was) => (was === null ? was : { ...was, stage: 'ended', outcome: event.outcome, stopping: false }));
    })
      .then((started) => {
        if (generation.current !== mine) return;
        if (stopOnStart.current === mine) {
          stopOnStart.current = null;
          cancelShortcut(started.runId).catch((err: unknown) => notifyRef.current(String(err instanceof Error ? err.message : err), 'error'));
        }
        // The end can arrive before the start's reply (a shortcut that answers at once).
        setCard((was) => (was === null ? was : { ...was, runId: started.runId, stage: was.stage === 'ended' ? 'ended' : 'running' }));
      })
      .catch((err: unknown) => {
        ended();
        if (generation.current !== mine) return;
        setCard((was) => (was === null ? was : { ...was, stage: 'ended', refused: String(err instanceof Error ? err.message : err) }));
      });
  }, []);

  const onKeyDown = useCallback((event: KeyboardEvent): boolean => {
    if (isImeKeystroke(event)) return false;
    const current = cardRef.current;
    if (current === null) return false;
    const plain = !event.metaKey && !event.altKey && !event.ctrlKey && !event.shiftKey;

    // ⎋ closes a finished card; while the run goes on it is the panel's, as with no card up.
    if (event.key === 'Escape' && plain) {
      if (current.stage !== 'ended') return false;
      event.preventDefault();
      close();
      return true;
    }

    // ↓ from a selected card is back to the list.
    if (event.key === 'ArrowDown' && plain && current.selected) {
      event.preventDefault();
      setCard((was) => (was === null ? was : { ...was, selected: false }));
      return true;
    }

    // ↵ and ⌘C are the list's while the run goes on, and on a detached card nobody selected.
    if (!holdsKeys(current)) return false;

    if ((event.key === 'Enter' || event.code === 'NumpadEnter') && plain) {
      event.preventDefault();
      if (!pasteable(current) || current.runId === null) {
        notifyRef.current('There is nothing to paste.');
        return true;
      }
      pasteShortcutOutput(current.runId)
        .then(close)
        .catch((err: unknown) => notifyRef.current(String(err instanceof Error ? err.message : err), 'error'));
      return true;
    }

    if (event.code === 'KeyC' && event.metaKey && !event.shiftKey && !event.altKey && !event.ctrlKey) {
      const field = document.activeElement;
      const fieldSelection = field instanceof HTMLInputElement && field.selectionStart !== field.selectionEnd;
      if (fieldSelection || (window.getSelection()?.toString() ?? '').trim() !== '') return false;
      if (!pasteable(current) || current.runId === null) return false;
      event.preventDefault();
      copyShortcutOutput(current.runId)
        .then(() => notifyRef.current(`Copied what “${current.name}” gave back.`))
        .catch((err: unknown) => notifyRef.current(String(err instanceof Error ? err.message : err), 'error'));
      return true;
    }
    return false;
  }, [close]);

  // Nothing to clean up on unmount but late events, which the generation drops.
  useEffect(() => () => {
    generation.current += 1;
  }, []);

  return { card, start, onKeyDown, dismiss, stop, select, deselect, holdsKeys: holdsKeys(card) };
}
