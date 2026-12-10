/**
 * The Selection row's data: `ask_selection`, read afresh when the panel opens with Ask on, and
 * dropped when it hides or Ask goes off.
 *
 * ## One read per opening, and it is this one
 *
 * Rust reads the frontmost application's selection once per opening of the panel, behind Ask's
 * gates, and only while the panel is on screen (`ask_selection`). The hub starts that read —
 * `fresh: true` — on **every** show, whatever scope the panel opens onto, and hands the answer to
 * the Ask tab's chip as well (`AskSurface`'s `selection`), so an opening has exactly one read.
 * Nothing re-reads it within an opening: a re-read per keystroke or per tab switch would ask
 * another application a question whose answer cannot have changed.
 *
 * Every show, not every show that followed a hide: the user clicks into another app and the
 * hotkey brings the panel back, and Rust shows it again with no `surface:hidden` between. Treating
 * that as "the same opening" kept the first app's selection on the row, one ↵ from being attached
 * to a question about the second. So a show drops what was held at once — nothing stale can be
 * attached while the new read is on its way — and the answer replaces it.
 *
 * A mount is not an opening: the panel is created hidden at launch and kept warm, so nothing was
 * selected *for* it. With Ask off nothing is read; turned on mid-opening, the read happens then.
 * The same holds for the row's own switch, `ai.readSelection`, and for a capture the user paused
 * (`clipboard.capturePaused`): Rust refuses the read then too (`ai::selection::read`), and this
 * side does not ask.
 *
 * ## And why it is dropped on hide
 *
 * A paragraph selected an hour ago and still on the row would be offered — and, one ↵ later,
 * attached — to a question about something else. The hide is when it stops being "what I was just
 * looking at", so the row goes with it; an answer that lands after the hide is dropped too.
 */
import { useEffect, useRef, useState } from 'react';
import { onDibsEvent } from '../../ipc/events';
import { askSelection } from '../ask/askIpc';
import type { AskSelection } from '../ask/types';

/** Whether the selection may be read: Ask on, the Selection row's switch on, capture running. */
export function selectionReadable(aiEnabled: boolean, settings: Readonly<Record<string, unknown>>): boolean {
  return aiEnabled && settings['ai.readSelection'] !== false && settings['clipboard.capturePaused'] !== true;
}

/**
 * `aiEnabled`: Ask's switch — off reads nothing and drops what was read, as everything of Ask's
 * goes; `settings`, for the row's own switch and a paused capture (`selectionReadable`).
 */
export function useSelection(aiEnabled: boolean, settings: Readonly<Record<string, unknown>> = {}): AskSelection | null {
  const readable = selectionReadable(aiEnabled, settings);
  const [selection, setSelection] = useState<AskSelection | null>(null);
  const aiRef = useRef(readable);
  aiRef.current = readable;
  /** Whether the panel is on screen, whether this opening has been read for, and which opening. */
  const show = useRef({ shown: false, read: false, seq: 0 });

  const read = useRef(() => {
    const state = show.current;
    state.read = true;
    const mine = state.seq;
    void askSelection({ fresh: true }).then(
      (answered) => {
        // A hide, or Ask off, since the ask began: the opening it was for is over.
        if (show.current.seq === mine && show.current.shown) setSelection(answered);
      },
      // No selection to offer is ordinary, and a read Rust refused is no selection either.
      () => {},
    );
  });

  useEffect(() => {
    let disposed = false;
    const offs: (() => void)[] = [];
    const track = (pending: Promise<() => void>) => {
      void pending.then((off) => (disposed ? off() : offs.push(off)));
    };
    track(
      onDibsEvent('surface:shown', (payload) => {
        if (payload.surface !== 'clipboard') return;
        // A new opening, whether or not a hide came first: what the last one read is not this one's.
        show.current = { shown: true, read: false, seq: show.current.seq + 1 };
        setSelection(null);
        if (aiRef.current) read.current();
      }),
    );
    track(
      onDibsEvent('surface:hidden', (payload) => {
        if (payload.surface !== 'clipboard') return;
        show.current = { shown: false, read: false, seq: show.current.seq + 1 };
        setSelection(null);
      }),
    );
    return () => {
      disposed = true;
      for (const off of offs) off();
    };
  }, []);

  useEffect(() => {
    const state = show.current;
    if (readable) {
      // Turned on mid-opening: this opening's read has not happened, so it happens now.
      if (state.shown && !state.read) read.current();
      return;
    }
    show.current = { ...state, read: false, seq: state.seq + 1 };
    setSelection(null);
  }, [readable]);

  return selection;
}
