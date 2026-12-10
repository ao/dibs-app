/**
 * What hiding a clip takes out of a thread the panel holds open (the 0.5.0 bug hunt).
 *
 * Hiding scrubs Ask's kept archive in Rust (`store::conversations::redact_clip_on`), and `ask_send`
 * sends a follow-up what the archive now says (`ipc::commands::resendable`). The panel's own memory
 * of the thread was left as it was, so the clip's text stayed on screen under a hide — bug class 7,
 * "hidden never shows". The same rule here, so the open thread, the resumed one and what is sent
 * cannot disagree: a question citing the clip becomes {@link HIDDEN_QUESTION}, and every answer from
 * the first message citing it on becomes {@link HIDDEN_ANSWER}.
 */

import { CLIP_LINK } from './links';

/** `store::conversations::HIDDEN_QUESTION`, word for word (a Rust test reads this file). */
export const HIDDEN_QUESTION = 'This question used a clip you have since hidden, so Dibs no longer keeps its text.';
/** `store::conversations::HIDDEN_ANSWER`, word for word. */
export const HIDDEN_ANSWER = 'This answer used a clip you have since hidden, so Dibs no longer keeps its text.';

/** Whether `text` cites the clip `id` — that id exactly, as `store::conversations::cites` reads a link. */
export function citesClip(text: string, id: string): boolean {
  const link = `${CLIP_LINK}${id}`;
  for (let at = text.indexOf(link); at >= 0; at = text.indexOf(link, at + 1)) {
    const next = text[at + link.length];
    if (next === undefined || !/[A-Za-z0-9-]/.test(next)) return true;
  }
  return false;
}

/** The parts of a thread turn the rule reads and rewrites (`useAsk`'s `ThreadTurn`). */
export interface RedactableTurn {
  role: 'user' | 'assistant';
  content: string;
  sent?: string;
  /** A one-key verb's clip: its question is "Summary: <label>", which carries no link. */
  verbClipId?: string;
  context?: unknown;
  attachments?: unknown;
  tools?: readonly { items?: readonly { cite?: string | null }[] }[];
}

function turnCites(turn: RedactableTurn, id: string): boolean {
  if (turn.verbClipId === id) return true;
  if (citesClip(turn.sent ?? turn.content, id)) return true;
  // A look-up's card names the clips it handed the model: the answer was made from them.
  return (turn.tools ?? []).some((card) => (card.items ?? []).some((item) => item.cite != null && citesClip(item.cite, id)));
}

/**
 * `turns` with the hidden clip `id` taken out, or the same array when nothing cited it. A question
 * loses its attachments and context with its text; an answer loses its cards.
 */
export function redactTurns<T extends RedactableTurn>(turns: readonly T[], id: string): readonly T[] {
  let usedIt = false;
  let changed = false;
  const next = turns.map((turn) => {
    const citesIt = turnCites(turn, id);
    const taken = turn.role === 'user' ? citesIt : usedIt || citesIt;
    usedIt ||= citesIt;
    if (!taken) return turn;
    changed = true;
    return (
      turn.role === 'user'
        ? { ...turn, content: HIDDEN_QUESTION, sent: undefined, verbClipId: undefined, context: undefined, attachments: undefined }
        : { ...turn, content: HIDDEN_ANSWER, tools: undefined }
    ) as T;
  });
  return changed ? next : turns;
}
