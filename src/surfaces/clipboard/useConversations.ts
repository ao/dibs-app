/**
 * Saved AI conversations, as things in the one list.
 *
 * ## The problem this solves
 *
 * "so i have 'asked AI about something' and it has gone to the Ask panel, then i can get
 * back to the standard [Dibs] window by pressing cmd+1.. but how do i ever get back to
 * that specific Ask AI?"
 *
 * There *was* an answer — ⌘Y inside Ask opens a searchable archive — and it was the wrong
 * shape of answer: it lives in the surface you have just left, so finding your way back
 * requires already being back. Every other durable thing Dibs holds is reachable by
 * typing a word from it into the one field. A conversation was the exception.
 *
 * So a conversation becomes a **row**. Type a word from the question and the thread comes
 * back, ranked beside the clips and notes that mention the same word — which is the
 * "activated as you type" model applied to the one kind of thing that was outside it.
 *
 * ## Why this is a separate hook rather than a branch inside `useNotes`
 *
 * Different backend, different failure meaning. Notes are local rows and a failed query
 * is a broken database; conversations exist only if the user has ever configured a
 * provider, so *zero* is the ordinary answer and an error is very often "the AI half of
 * this app was never set up". A shared hook would have to carry both readings, and the
 * one that shipped would be the wrong one for the other caller.
 */
import { useCallback, useEffect, useRef, useState } from 'react';
import { onDibsEvent } from '../../ipc/events';
import { listConversations } from '../ask/askIpc';
import type { ConversationSummary } from '../ask/types';

/**
 * The same 60ms the clip and note searches use.
 *
 * Not the latch hook's 120ms: this one produces *rows*, and a row that arrives late
 * changes what `↵` does under a finger already moving. Being in step with the other list
 * queries is what keeps the sections from appearing one after another as you type.
 */
export const DEBOUNCE_MS = 60;

/**
 * How many to ask for.
 *
 * `MIXED_CAPS.chats` is 3, so asking for more would be fetching rows to throw away — but
 * a *little* more than the cap, because the list may drop a row whose conversation has
 * since been deleted, and coming back with two when three exist reads as a search bug.
 */
const LIMIT = 6;

export interface UseConversations {
  readonly chats: readonly ConversationSummary[];
  /**
   * Ask again for the same query: the archive changed under it. Hiding a clip rewrites the kept
   * turns that used it (`store::conversations::redact_clip_on`), and a row left showing the
   * opening that quoted it contradicts the hide's own toast (REREVIEW N3).
   */
  readonly refresh: () => void;
}

export function useConversations(query: string, enabled: boolean): UseConversations {
  const [chats, setChats] = useState<readonly ConversationSummary[]>([]);
  const [revision, setRevision] = useState(0);
  const refresh = useCallback(() => setRevision((n) => n + 1), []);

  /** The newest request. An out-of-order reply must not overwrite a newer answer. */
  const latest = useRef(0);

  useEffect(() => {
    const trimmed = query.trim();
    if (!enabled || trimmed === '') {
      // No conversations on an empty query, and this is a product decision rather than an
      // optimisation: the opening view is "the things you kept", and a conversation is
      // not something you pinned. Showing the most recent three there would push the
      // clipboard history — the reason the window exists — down by three rows on every
      // launch, to answer a question the user has not asked yet.
      latest.current += 1;
      setChats([]);
      return;
    }

    const timer = setTimeout(() => {
      const seq = ++latest.current;
      // Questions and titles only: this runs on every keystroke, and ⌘Y searches the answers.
      listConversations(trimmed, LIMIT, { questionsOnly: true })
        .then((found) => {
          if (seq !== latest.current) return;
          setChats(found);
        })
        .catch((err: unknown) => {
          // Debug, not a toast. A user who has never configured a provider has no
          // conversations and no `list_conversations` to call, and reporting that as a
          // failure every time they type would be Dibs complaining about a feature
          // they have not switched on. The clips and notes in the same list are
          // unaffected, which is what makes silence honest here.
          if (seq !== latest.current) return;
          setChats([]);
          console.debug('[clipboard] conversations unavailable', err);
        });
    }, DEBOUNCE_MS);

    return () => clearTimeout(timer);
  }, [enabled, query, revision]);

  // Erase everything erased every kept conversation (`conversations:erased`, the owner's decision
  // of 2026-11-05): a row still drawn is a thread that is gone, so the query is asked again. Not
  // on `history:cleared`, which a Clear sends too, and a Clear keeps them.
  useEffect(() => {
    let live = true;
    let off: (() => void) | null = null;
    void onDibsEvent('conversations:erased', refresh).then((unsubscribe) => {
      if (live) off = unsubscribe;
      else unsubscribe();
    });
    return () => {
      live = false;
      off?.();
    };
  }, [refresh]);

  return { chats, refresh };
}
