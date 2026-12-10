import { useCallback, useEffect, useRef, useState } from 'react';
import type { ToolCard } from '@dibs/api';
import { onDibsEvent } from '../../ipc/events';
import { HIDDEN_ANSWER, redactTurns } from './redact';
import { askCancel, askSend, askToolDecision, askVerb, errorMessage } from './askIpc';
import { composeAttachmentsForSend, type Attachment, type VaultRef } from './attachments';
import { composeUserContent } from './context';
import { unfoldUserContent } from './unfold';
import type {
  AskError,
  AskVerb,
  AskVerbResult,
  AskVerbSource,
  AskWireMessage,
  Conversation,
  ModelChoice,
  VaultOutcome,
} from './types';

export type AskPhase = 'idle' | 'streaming';

/**
 * How long a streaming turn may go without a single event before it is given up on.
 *
 * Three times Rust's own bound on a silent stream (`READ_TIMEOUT`, 60 s, `ai/transport.rs`),
 * which ends a provider that stops talking with an `ai:error`. So this never cuts a live answer
 * short — Rust would have ended it first — and fires only when the end itself was lost: a
 * panicked task, an event this webview never received. Without it the turn said "Thinking…" and
 * refused every follow-up for good.
 *
 * "A single event" includes the `ai:delta` with no text that Rust sends, at most once a second,
 * while the provider is talking without text — a reasoning model's thinking — or the ask is being
 * sent again (`StreamEvent::Alive`, `ai/provider.rs`). Only text re-armed this once, and a model
 * that thought for three minutes had its live answer cancelled under it.
 */
export const STALLED_AFTER_MS = 180_000;

/** The sentence a stalled turn ends with — said, because a turn that just stops is §1.1's bug. */
export const STALLED_MESSAGE = 'No word from the provider in three minutes, so Dibs stopped waiting.';

/** How much context rode along with a turn, kept so the thread stays auditable. */
export interface TurnContext {
  chars: number;
  source: string | null;
  truncated: boolean;
}

export interface ThreadTurn {
  id: string;
  role: 'user' | 'assistant';
  /** What is shown. For a user turn, the question without the attachment. */
  content: string;
  /**
   * What was actually sent for this turn, when it differed from `content` —
   * i.e. a question with an attachment folded into it.
   *
   * Kept because `ask_send` reads no history: every follow-up re-sends the ordinary text
   * attachments in the thread. Vault notes are the exception: they are sent only with their own
   * question, and a resumed turn carries a gate outcome rather than a reference to reread.
   */
  sent?: string;
  /** Typed vault identities for this live user turn. They are sent only with this question. */
  vault?: VaultRef[];
  /** Their Unicode-scalar insertion offsets in `sent`/`content`, preserved for a same-turn retry. */
  vaultOffsets?: number[];
  /** The persisted provider-gate result for a resumed user turn; never provider input. */
  vaultOutcomes?: VaultOutcome[];
  /** Set on the assistant turn the user aborted with Esc. */
  cancelled?: boolean;
  /** Set on the assistant turn the provider failed. Rendered verbatim. */
  error?: AskError;
  /**
   * The exact model this assistant turn used. A retry must ask the same model even if Settings
   * changed after the failure; otherwise a button labelled Retry quietly changes the request.
   */
  model?: string;
  /** Set on a user turn that carried attached context. */
  context?: TurnContext;
  /**
   * Which provider an assistant turn was asked of. Kept so a key the provider refused can be
   * replaced *for that provider* from the error itself, rather than for whichever one the
   * panel has moved on to since.
   */
  provider?: string;
  /**
   * An assistant turn's tool calls, latest card per call, in the order they began (`ai:tool`):
   * what the model looked up or asked to do, and what it got back.
   */
  tools?: ToolCard[];
  /** A user turn's @-chips, as they were sent. */
  attachments?: { label: string; chars: number; truncated: boolean }[];
  /**
   * A one-key verb's clip, on its user turn: the question reads "Summary: <label>", with no link to
   * it, so a hide could not find it on screen otherwise (`redactTurns`).
   */
  verbClipId?: string;
  /**
   * An assistant turn's wire name — the `turnId` its `ai:*` events carry, and what `paste_text`
   * names to paste its answer: Rust pastes only text drawn from a finished turn it streamed
   * (`ai::answered`).
   */
  wireTurnId?: string;
}

export interface SendOptions extends ModelChoice {
  context: string | null;
  contextSource?: string | null;
  contextTruncated?: boolean;
  /** The clip `context` is, when the host handed one over: cited, so an answer kept inherits it. */
  contextClipId?: string | null;
  /** A field-card vault context, as identity only. */
  contextVault?: VaultRef | null;
  /** The @-chips, already fitted to `ai.contextCharLimit` (`fitAttachments`). */
  attachments?: Attachment[];
  /**
   * A one-key verb instead of a question (⌘⇧R / ⌘⇧S / ⌘⇧T): the turn goes to `ask_verb`, which
   * reads its source itself and builds the prompt, rather than to `ask_send` with a thread. The
   * same turn, the same `ai:*` events, the same watchdog and cancel — which is why it is an option
   * here rather than a second hook. `prompt` is then only what the user turn shows ("Summarise:
   * …"); `context` and `attachments` are not read. An empty `provider` or `model` sends `null`,
   * which leaves the choice to Rust — a translation that may happen on this Mac with no model.
   *
   * `onResult` hears `ask_verb`'s answer: what Rust titled it and who answers, or a refusal with
   * a door (`started: false`), for which nothing streams and the turn leaves the thread.
   */
  verb?: {
    readonly verb: AskVerb;
    readonly source: AskVerbSource;
    readonly target?: string | null;
    /** The yes to a model making a translation this Mac cannot (`AskVerbArgs.viaModel`). */
    readonly viaModel?: boolean;
    readonly onResult?: (result: AskVerbResult) => void;
  };
}

/**
 * A thread passed from one `useAsk` to another — the field's inline card to the Ask tab (⌘J) —
 * with its turn still streaming if it is.
 *
 * Handed over whole rather than re-sent or re-read: `ask_send` sends what it is handed, and a
 * turn is kept for ⌘Y only once it ends (`ai::kept`), so the thread in the card — its streaming
 * turn above all — *is* the conversation. `open` names the streaming turn twice, as the thread knows it and as its events
 * do (`turnId`), so the instance that adopts it goes on taking the same answer.
 */
export interface ThreadHandoff {
  conversationId: string | null;
  turns: ThreadTurn[];
  open: { turnId: string; wireTurnId: string } | null;
}

export interface UseAsk {
  turns: ThreadTurn[];
  phase: AskPhase;
  conversationId: string | null;
  /**
   * Whether this instance's `ai:*` subscriptions have landed. They resolve asynchronously, and an
   * event that arrives first is not heard — so a streaming turn is adopted only once this is
   * true (`adopt`).
   */
  listening: boolean;
  /** Most recent assistant text with content in it — what ⌘C and ⌘⇧C act on. */
  lastAnswer: string | null;
  /** The Rust turn id that produced `lastAnswer`, so a copy retains its clip provenance. */
  lastAnswerTurnId: string | null;
  /**
   * Ask a question. Resolves `null` once the request is in flight, or with the
   * pre-flight failure it just rendered on the thread.
   *
   * The error is returned as well as rendered so the caller can offer a remedy
   * beside it — spec §10's inline key prompt — without this hook having to know
   * what the remedies are. `ask_send` rejects only before anything streams, and
   * emits no event when it does, so a returned error can never be a duplicate of
   * an `ai:error` that is also on its way.
   */
  send: (prompt: string, options: SendOptions) => Promise<AskError | null>;
  /**
   * Send the last failed turn again with the same wire question, provider and model. Returns
   * whether a retry started; an older failure cannot fork a conversation that already moved on.
   */
  retry: (assistantTurnId: string) => boolean;
  /** True when there was a stream to abort. */
  cancel: () => boolean;
  /**
   * The user's ✓ or ✗ on an ask-first tool call. The card moves at once — to running, or to
   * declined — and Rust's own card follows.
   */
  decide: (approvalId: string, approved: boolean) => void;
  reset: () => void;
  resume: (conversation: Conversation) => void;
  /**
   * Give the thread away: stop listening to its turn **without** stopping it at Rust, and start
   * empty. The caller hands the result to another instance's `adopt` in the same task, so no
   * event can fall between the two.
   */
  release: () => ThreadHandoff;
  /** Take a released thread, streaming turn and all. Replaces this one, as `resume` does. */
  adopt: (handoff: ThreadHandoff) => void;
}

let sequence = 0;
function nextId(prefix: string): string {
  sequence += 1;
  return `${prefix}${sequence}`;
}

/**
 * A new conversation id, minted here.
 *
 * `ask_send` takes the id and returns nothing, so this side names the
 * conversation and the `ai:*` events come back tagged with that name. Which also
 * removes a whole class of bug: the id is known before the first token can
 * possibly arrive, so no delta ever needs to be buffered against an unknown
 * conversation.
 */
export function newConversationId(): string {
  return `conv-${uniqueSuffix()}`;
}

/** A turn's wire name, minted for the same reason as the conversation's — see `send`. */
function newTurnId(): string {
  return `turn-${uniqueSuffix()}`;
}

function uniqueSuffix(): string {
  const uuid = globalThis.crypto?.randomUUID?.();
  return uuid ?? `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

/**
 * The thread as the provider must see it.
 *
 * Assembled here because `ask_send` sends exactly what it is handed and reads no
 * history from the store: whatever this function omits, the model will not know.
 *
 * - A user turn contributes `sent` when it had an ordinary attachment, `content` otherwise.
 * - An assistant turn contributes whatever text arrived, including a partial cancelled answer;
 *   an empty turn contributes nothing.
 * - Historical turns never contribute `vault`: an explicit note is sent only with the question
 *   that attached it. A same-turn retry supplies that question's refs as `nextVault` again.
 */
export function composeMessages(
  history: ThreadTurn[],
  next: string,
  nextVault: VaultRef[] = [],
  nextVaultOffsets: number[] = [],
): AskWireMessage[] {
  const messages: AskWireMessage[] = [];
  for (const turn of history) {
    const content = turn.role === 'user' ? turn.sent ?? turn.content : turn.content;
    if (!content.trim()) continue;
    messages.push({
      role: turn.role,
      content,
    });
  }
  messages.push({
    role: 'user',
    content: next,
    ...(nextVault.length > 0 ? { vault: nextVault } : {}),
    ...(nextVaultOffsets.length > 0 ? { vaultOffsets: nextVaultOffsets } : {}),
  });
  return messages;
}

/**
 * The Ask conversation: one in-flight request at a time, tokens arriving over
 * `ai:delta`, and a thread that grows with follow-ups (spec §8.2).
 *
 * ## Why the refs
 *
 * The three event subscriptions are made once, on mount — resubscribing per
 * render would drop deltas in the gap. Their handlers therefore cannot close
 * over render-time state, so the values they need (current phase, current
 * conversation, which turn is being written into, and the thread itself) are
 * refs. Every ref here is shadowed by state that drives rendering; the ref is the
 * handler's view of it, updated in the same call that updates the state.
 *
 * ## How a cancellation is told apart from a failure
 *
 * They arrive as different events, and neither is inferred from a message. A
 * cancelled turn ends with `ai:done` carrying whatever partial text arrived —
 * because the user asked for it, and an error banner is for things that went
 * wrong. `cancel()` marks the turn `cancelled` locally the moment the key is
 * pressed (the Thread renders "Stopped"), and clears the open turn so the
 * `ai:done` that follows lands on nothing. Only `ai:error` and a rejected
 * `ask_send` ever set `error`.
 *
 * ## Why every event is matched on its turn, not only its conversation
 *
 * "Lands on nothing" held only until the next question. A follow-up shares the
 * conversation id, and the stopped turn's `ai:done` can arrive after it has been
 * sent — matched on the conversation alone, it closed the *new* turn, and every
 * word of that answer after it was dropped; a stopped turn's last deltas could
 * land in it too. So each send names its turn (`turnId`, minted here), Rust
 * echoes it on every event of that turn, and only the open turn's events count.
 */
export function useAsk(): UseAsk {
  const [turns, setTurns] = useState<ThreadTurn[]>([]);
  const [phase, setPhase] = useState<AskPhase>('idle');
  const [conversationId, setConversationId] = useState<string | null>(null);
  const [listening, setListening] = useState(false);

  const phaseRef = useRef<AskPhase>('idle');
  const conversationIdRef = useRef<string | null>(null);
  /** The assistant turn currently being written into, if any. */
  const openTurnRef = useRef<string | null>(null);
  /** That turn's wire name, which its events carry back as `turnId`. */
  const openWireTurnRef = useRef<string | null>(null);
  /** The event handlers' and `send`'s view of the thread. */
  const turnsRef = useRef<ThreadTurn[]>([]);

  const setPhaseBoth = useCallback((next: AskPhase) => {
    phaseRef.current = next;
    setPhase(next);
  }, []);

  /**
   * Update the thread. The updater is applied to the ref exactly once and the
   * result handed to React as a value — passing the updater to `setTurns` would
   * run it twice under StrictMode and append every turn twice.
   */
  const commitTurns = useCallback((update: (prev: ThreadTurn[]) => ThreadTurn[]) => {
    const next = update(turnsRef.current);
    turnsRef.current = next;
    setTurns(next);
  }, []);

  /** The stall watchdog (`STALLED_AFTER_MS`): armed by a send and by each delta — an empty one too — disarmed by an end. */
  const stallTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const disarmStall = useCallback(() => {
    if (stallTimer.current !== null) clearTimeout(stallTimer.current);
    stallTimer.current = null;
  }, []);
  const armStall = useCallback(() => {
    disarmStall();
    stallTimer.current = setTimeout(() => {
      stallTimer.current = null;
      const target = openTurnRef.current;
      if (target === null) return;
      openTurnRef.current = null;
      setPhaseBoth('idle');
      const error: AskError = { status: null, message: STALLED_MESSAGE };
      commitTurns((prev) => prev.map((t) => (t.id === target ? { ...t, error, tools: settleCards(t.tools) } : t)));
      void askCancel(conversationIdRef.current).catch(() => {});
    }, STALLED_AFTER_MS);
  }, [commitTurns, disarmStall, setPhaseBoth]);
  useEffect(() => disarmStall, [disarmStall]);

  const appendToOpenTurn = useCallback(
    (delta: string) => {
      const target = openTurnRef.current;
      if (!target) return;
      commitTurns((prev) => prev.map((t) => (t.id === target ? { ...t, content: t.content + delta } : t)));
    },
    [commitTurns],
  );

  useEffect(() => {
    let disposed = false;
    const unsubscribes: (() => void)[] = [];
    const subscribing: Promise<unknown>[] = [];
    const track = (pending: Promise<() => void>): void => {
      subscribing.push(pending);
      void pending.then((off) => (disposed ? off() : unsubscribes.push(off)));
    };

    /**
     * True when an event belongs to the turn currently open — its conversation *and* its turn.
     *
     * An event with no `turnId` at all is a Rust older than the tag, and is matched on the
     * conversation as it always was: refusing it made such a binary's every answer stream
     * forever. A `turnId` that is present and different is another turn's, and never counts.
     */
    const isForOpenTurn = (event: { conversationId: string; turnId?: string }): boolean =>
      openTurnRef.current !== null &&
      conversationIdRef.current === event.conversationId &&
      (event.turnId === undefined || event.turnId === openWireTurnRef.current);

    track(
      onDibsEvent('ai:delta', (event) => {
        if (phaseRef.current !== 'streaming' || !isForOpenTurn(event)) return;
        armStall();
        // No text is Rust saying the turn is alive (`STALLED_AFTER_MS`): nothing to draw, so no
        // new thread for React to render once a second while a model thinks.
        if (event.delta !== '') appendToOpenTurn(event.delta);
      }),
    );

    track(
      onDibsEvent('ai:done', (event) => {
        if (!isForOpenTurn(event)) return;
        disarmStall();
        openTurnRef.current = null;
        setPhaseBoth('idle');
      }),
    );

    track(
      onDibsEvent('ai:error', (event) => {
        if (!isForOpenTurn(event)) return;
        disarmStall();
        const { message, status } = event;
        const target = openTurnRef.current;
        openTurnRef.current = null;
        setPhaseBoth('idle');
        commitTurns((prev) =>
          prev.map((t) => (t.id === target ? { ...t, error: { status, message }, tools: settleCards(t.tools) } : t)),
        );
      }),
    );

    track(
      onDibsEvent('ai:tool', (event) => {
        if (phaseRef.current !== 'streaming' || !isForOpenTurn(event)) return;
        // A card is the turn talking: an approval being read is not a stalled stream.
        armStall();
        const target = openTurnRef.current;
        commitTurns((prev) =>
          prev.map((t) => (t.id === target ? { ...t, tools: upsertCard(t.tools, event.card) } : t)),
        );
      }),
    );

    track(
      onDibsEvent('ai:vault', (event) => {
        if (conversationIdRef.current !== event.conversationId) return;
        commitTurns((prev) => {
          // Unlike deltas, a gate outcome is still useful after cancel cleared the open turn: it
          // settles the question's attaching promise. The wire turn id finds that finished slot
          // without letting a late event land on a newer follow-up in the same conversation.
          const assistant = event.turnId === undefined
            ? prev.findIndex((turn) => turn.id === openTurnRef.current)
            : prev.findIndex((turn) => turn.role === 'assistant' && turn.wireTurnId === event.turnId);
          if (assistant <= 0 || prev[assistant - 1]?.role !== 'user') return prev;
          return prev.map((turn, index) =>
            index === assistant - 1 ? { ...turn, vaultOutcomes: event.outcomes } : turn,
          );
        });
      }),
    );

    // A clip hidden while its thread is open (the bug hunt): Rust scrubs the kept archive and never
    // sends it again (`resendable`); the thread on screen loses it too, by the same rule, and an
    // answer streaming from it is stopped — `keep_turn` keeps such an answer without its text.
    track(
      onDibsEvent('clip:updated', (clip) => {
        if ((clip.meta as { secret?: unknown } | null | undefined)?.secret !== true) return;
        const before = turnsRef.current;
        const after = redactTurns(before, clip.id);
        if (after === before) return;
        const open = openTurnRef.current;
        if (open !== null && after.find((t) => t.id === open)?.content === HIDDEN_ANSWER) {
          disarmStall();
          openTurnRef.current = null;
          setPhaseBoth('idle');
          void askCancel(conversationIdRef.current).catch(() => {});
        }
        commitTurns(() => [...after]);
      }),
    );

    // Erase everything (the owner's decision, 2026-11-05): Rust has stopped every turn and erased
    // every kept conversation, this thread's too (`erase_history`). The thread held here goes with
    // it — nothing of it is drawn, copied or resent — and the next question is a new conversation.
    // Not on `history:cleared`, which a Clear sends too, and a Clear keeps them.
    track(
      onDibsEvent('conversations:erased', () => {
        disarmStall();
        openTurnRef.current = null;
        openWireTurnRef.current = null;
        conversationIdRef.current = null;
        setConversationId(null);
        setPhaseBoth('idle');
        commitTurns(() => []);
      }),
    );

    void Promise.all(subscribing).then(
      () => {
        if (!disposed) setListening(true);
      },
      () => {},
    );

    return () => {
      disposed = true;
      setListening(false);
      for (const off of unsubscribes) off();
    };
  }, [appendToOpenTurn, armStall, commitTurns, disarmStall, setPhaseBoth]);

  const send = useCallback(
    async (prompt: string, options: SendOptions): Promise<AskError | null> => {
      const text = prompt.trim();
      if (!text || phaseRef.current === 'streaming') return null;

      const verb = options.verb;
      const attachments = verb ? [] : options.attachments ?? [];
      const baseContent = verb
        ? text
        : composeUserContent(text, options.context, options.contextSource ?? null, options.contextClipId ?? null);
      const composed = verb
        ? { content: text, vault: [] as VaultRef[], vaultOffsets: [] as number[] }
        : composeAttachmentsForSend(baseContent, attachments);
      const wireContent = composed.content;
      const vault = verb
        ? []
        : [
            ...(options.contextVault ? [options.contextVault] : []),
            ...composed.vault,
          ];
      const vaultOffsets = verb
        ? []
        : [
            ...(options.contextVault ? [Array.from(text).length] : []),
            ...composed.vaultOffsets,
          ];
      const messages = composeMessages(turnsRef.current, wireContent, vault, vaultOffsets);

      const assistantTurnId = nextId('a');
      const userTurn: ThreadTurn = {
        id: nextId('u'),
        role: 'user',
        content: text,
        ...(wireContent === text ? {} : { sent: wireContent }),
        ...(vault.length > 0 ? { vault, vaultOffsets } : {}),
        ...(verb?.source.kind === 'clip' ? { verbClipId: verb.source.id } : {}),
        ...(options.context && !verb && !options.contextVault
          ? {
              context: {
                chars: options.context.length,
                source: options.contextSource ?? null,
                truncated: options.contextTruncated ?? false,
              },
            }
          : {}),
        ...(attachments.length > 0
          ? {
              attachments: attachments.flatMap((attachment) => {
                const items = attachment.items.filter((item) => item.contentKind !== 'vault');
                if (items.length === 0) return [];
                return [{
                  label: attachment.label,
                  chars: items.reduce((count, item) => count + item.chars, 0),
                  truncated: items.some((item) => item.truncated),
                }];
              }),
            }
          : {}),
      };

      // The id is settled before the request goes out, so an event that arrives
      // during the round trip already matches.
      const target = conversationIdRef.current ?? newConversationId();
      const wireTurn = newTurnId();
      conversationIdRef.current = target;
      setConversationId(target);
      openTurnRef.current = assistantTurnId;
      openWireTurnRef.current = wireTurn;
      setPhaseBoth('streaming');
      armStall();
      commitTurns((prev) => [
        ...prev,
        userTurn,
        {
          id: assistantTurnId,
          role: 'assistant',
          content: '',
          provider: options.provider,
          model: options.model,
          wireTurnId: wireTurn,
        },
      ]);

      try {
        if (verb) {
          const result = await askVerb({
            conversationId: target,
            turnId: wireTurn,
            verb: verb.verb,
            source: verb.source,
            provider: options.provider === '' ? null : options.provider,
            model: options.model === '' ? null : options.model,
            target: verb.target ?? null,
            ...(verb.viaModel === true ? { viaModel: true } : {}),
          });
          if (openTurnRef.current !== assistantTurnId) {
            // The turn is no longer the one being written into. Either it was dismissed — reset or
            // cancelled — while the round trip was in flight, and its `ask_cancel` reached Rust
            // before the verb's turn began there, finding nothing (the bug hunt's #7): so it is
            // stopped now, or it streams to nobody. Or it already finished — a short answer can
            // stream and end inside the round trip — and its caller still wants Rust's title and
            // how much was worked on (#14).
            const turn = turnsRef.current.find((t) => t.id === assistantTurnId);
            const dismissed = turn === undefined || turn.cancelled === true;
            if (dismissed) {
              // Not when a newer turn is open in the same conversation: its `begin` already
              // stopped this one at Rust, and a cancel by conversation would stop it too.
              const newer = conversationIdRef.current === target && openTurnRef.current !== null;
              if (result.started && !newer) void askCancel(target).catch(() => {});
              return null;
            }
            if (turn.error === undefined) verb.onResult?.(result);
            return null;
          }
          if (!result.started) {
            // A refusal with a door streams nothing, so the turn never began: it leaves the
            // thread, and the caller draws the message and the door instead.
            disarmStall();
            openTurnRef.current = null;
            setPhaseBoth('idle');
            commitTurns((prev) => prev.filter((t) => t.id !== assistantTurnId && t.id !== userTurn.id));
          }
          verb.onResult?.(result);
          return null;
        }
        await askSend({
          conversationId: target,
          messages,
          provider: options.provider,
          model: options.model,
          turnId: wireTurn,
        });
        return null;
      } catch (err) {
        // Cancelled or reset while the round trip was in flight; the turn this
        // rejection belongs to is no longer on screen.
        if (openTurnRef.current !== assistantTurnId) return null;
        disarmStall();
        const error: AskError = { status: null, message: errorMessage(err) };
        openTurnRef.current = null;
        setPhaseBoth('idle');
        commitTurns((prev) => prev.map((t) => (t.id === assistantTurnId ? { ...t, error } : t)));
        return error;
      }
    },
    [armStall, commitTurns, disarmStall, setPhaseBoth],
  );

  /**
   * Retry the last failed turn without asking the user to reconstruct a composer that `dispatch`
   * already emptied.
   *
   * The same assistant slot is reopened rather than appending the user question again. That keeps
   * the visible thread honest and, more importantly, builds the wire request from the history
   * *before* the failed assistant: a partial answer from a broken stream is not silently promoted
   * to conversation history on the retry. Only the last turn can be retried. An older error under
   * later messages would be a branch, not a retry, and needs a product decision of its own.
   */
  const retry = useCallback(
    (assistantTurnId: string): boolean => {
      if (phaseRef.current === 'streaming') return false;
      const current = turnsRef.current;
      const at = current.findIndex((turn) => turn.id === assistantTurnId);
      const assistant = current[at];
      const user = current[at - 1];
      const target = conversationIdRef.current;
      if (
        at !== current.length - 1 ||
        assistant?.role !== 'assistant' ||
        assistant.error === undefined ||
        user?.role !== 'user' ||
        target === null ||
        !assistant.provider ||
        !assistant.model
      ) {
        return false;
      }

      const messages = composeMessages(
        current.slice(0, at - 1),
        user.sent ?? user.content,
        user.vault ?? [],
        user.vaultOffsets ?? [],
      );
      const wireTurn = newTurnId();
      openTurnRef.current = assistantTurnId;
      openWireTurnRef.current = wireTurn;
      setPhaseBoth('streaming');
      armStall();
      commitTurns((prev) =>
        prev.map((turn) =>
          turn.id === assistantTurnId
            // Tool cards describe one provider attempt. Keeping completed cards on the reopened
            // slot made old side effects look like the retry's work, and could hide that the model
            // asked to run them again. The error block warns before approved writes are retried.
            ? { ...turn, content: '', error: undefined, tools: undefined, wireTurnId: wireTurn }
            : turn,
        ),
      );

      void askSend({
        conversationId: target,
        messages,
        provider: assistant.provider,
        model: assistant.model,
        turnId: wireTurn,
      }).catch((err: unknown) => {
        if (openTurnRef.current !== assistantTurnId) return;
        disarmStall();
        openTurnRef.current = null;
        setPhaseBoth('idle');
        const error: AskError = { status: null, message: errorMessage(err) };
        commitTurns((prev) =>
          prev.map((turn) =>
            turn.id === assistantTurnId ? { ...turn, error } : turn,
          ),
        );
      });
      return true;
    },
    [armStall, commitTurns, disarmStall, setPhaseBoth],
  );

  const cancel = useCallback((): boolean => {
    if (phaseRef.current !== 'streaming') return false;
    disarmStall();
    const target = openTurnRef.current;
    // Cleared before awaiting anything, so neither a delta that lands in the same
    // tick as the keypress nor the `ai:done` the backend sends for a cancelled
    // turn can reach a turn the user has already stopped.
    openTurnRef.current = null;
    setPhaseBoth('idle');
    commitTurns((prev) =>
      prev.map((t) => (t.id === target ? { ...t, cancelled: true, tools: settleCards(t.tools) } : t)),
    );
    void askCancel(conversationIdRef.current).catch((err) => {
      // The stream is already stopped locally; the abort is best-effort.
      console.debug('ask_cancel failed', errorMessage(err));
    });
    return true;
  }, [commitTurns, disarmStall, setPhaseBoth]);

  const decide = useCallback(
    (approvalId: string, approved: boolean) => {
      // At once, so a second press cannot answer twice and the buttons go away under the click.
      commitTurns((prev) =>
        prev.map((t) =>
          t.tools?.some((card) => card.approvalId === approvalId)
            ? {
                ...t,
                tools: t.tools.map((card) =>
                  card.approvalId === approvalId
                    ? {
                        ...card,
                        approvalId: undefined,
                        phase: approved ? 'running' : 'declined',
                        outcome: approved ? undefined : 'You declined; nothing was done.',
                      }
                    : card,
                ),
              }
            : t,
        ),
      );
      void askToolDecision(approvalId, approved);
    },
    [commitTurns],
  );

  const reset = useCallback(() => {
    disarmStall();
    if (phaseRef.current === 'streaming') void askCancel(conversationIdRef.current).catch(() => {});
    openTurnRef.current = null;
    conversationIdRef.current = null;
    setConversationId(null);
    setPhaseBoth('idle');
    commitTurns(() => []);
  }, [commitTurns, disarmStall, setPhaseBoth]);

  const resume = useCallback(
    (conversation: Conversation) => {
      // A turn still streaming belongs to the thread being replaced. It was dropped without a
      // word to Rust, so the answer went on streaming — at the user's expense, at the provider —
      // into a turn nobody could see any more.
      if (phaseRef.current === 'streaming') {
        void askCancel(conversationIdRef.current).catch((err) => {
          console.debug('ask_cancel failed', errorMessage(err));
        });
      }
      disarmStall();
      openTurnRef.current = null;
      conversationIdRef.current = conversation.id;
      setConversationId(conversation.id);
      setPhaseBoth('idle');
      // A question keeps ordinary attachments folded into its sent text. Vault notes are outcomes
      // only: resuming shows what the gate did and never reconstructs a reference for a follow-up.
      commitTurns(() =>
        conversation.messages.map((m): ThreadTurn => {
          if (m.role !== 'user') return { id: m.id, role: m.role, content: m.content };
          const unfolded = unfoldUserContent(m.content);
          return {
            id: m.id,
            role: 'user',
            content: unfolded.question,
            ...(unfolded.question === m.content ? {} : { sent: m.content }),
            ...(m.vaultOutcomes && m.vaultOutcomes.length > 0 ? { vaultOutcomes: m.vaultOutcomes } : {}),
            ...(unfolded.context ? { context: unfolded.context } : {}),
            ...(unfolded.attachments.length > 0 ? { attachments: unfolded.attachments } : {}),
          };
        }),
      );
    },
    [commitTurns, disarmStall, setPhaseBoth],
  );

  const release = useCallback((): ThreadHandoff => {
    const open =
      openTurnRef.current !== null && openWireTurnRef.current !== null
        ? { turnId: openTurnRef.current, wireTurnId: openWireTurnRef.current }
        : null;
    const handoff: ThreadHandoff = {
      conversationId: conversationIdRef.current,
      turns: turnsRef.current,
      open,
    };
    // Everything `reset` does but the cancel: the turn is someone else's now, and stopping it
    // at Rust is the one thing this must not do.
    disarmStall();
    openTurnRef.current = null;
    openWireTurnRef.current = null;
    conversationIdRef.current = null;
    setConversationId(null);
    setPhaseBoth('idle');
    commitTurns(() => []);
    return handoff;
  }, [commitTurns, disarmStall, setPhaseBoth]);

  const adopt = useCallback(
    (handoff: ThreadHandoff) => {
      // A turn of this thread still streaming is dropped for the adopted one, so it is stopped
      // at Rust — the rule `resume` follows, for the same reason.
      if (phaseRef.current === 'streaming') {
        void askCancel(conversationIdRef.current).catch((err) => {
          console.debug('ask_cancel failed', errorMessage(err));
        });
      }
      disarmStall();
      conversationIdRef.current = handoff.conversationId;
      setConversationId(handoff.conversationId);
      openTurnRef.current = handoff.open?.turnId ?? null;
      openWireTurnRef.current = handoff.open?.wireTurnId ?? null;
      commitTurns(() => handoff.turns);
      if (handoff.open === null) {
        setPhaseBoth('idle');
        return;
      }
      setPhaseBoth('streaming');
      // The watchdog restarts here rather than carrying the other instance's clock over: the
      // next event, a word or a heartbeat, re-arms it as usual.
      armStall();
    },
    [armStall, commitTurns, disarmStall, setPhaseBoth],
  );

  const lastAnswerTurn =
    [...turns].reverse().find((t) => t.role === 'assistant' && t.content.trim().length > 0) ?? null;
  const lastAnswer = lastAnswerTurn?.content ?? null;
  const lastAnswerTurnId = lastAnswerTurn?.wireTurnId ?? null;

  return {
    turns,
    phase,
    conversationId,
    listening,
    lastAnswer,
    lastAnswerTurnId,
    send,
    retry,
    cancel,
    decide,
    reset,
    resume,
    release,
    adopt,
  };
}

/** `cards` with `card` in its place — the latest word on that call — or added at the end. */
export function upsertCard(cards: ToolCard[] | undefined, card: ToolCard): ToolCard[] {
  const list = cards ?? [];
  const at = list.findIndex((c) => c.callId === card.callId);
  if (at === -1) return [...list, card];
  return list.map((c, i) => (i === at ? card : c));
}

/**
 * A turn's cards once it has ended without them. A call still waiting for the user will never
 * be answered, so it says it was not run rather than offering buttons that do nothing. One
 * that was running may have finished — a note write is not undone by a stop — so it says
 * exactly that much and no more.
 */
export function settleCards(cards: ToolCard[] | undefined): ToolCard[] | undefined {
  if (!cards?.some((c) => c.phase === 'waiting' || c.phase === 'running')) return cards;
  return cards.map((c): ToolCard => {
    if (c.phase === 'waiting') {
      return { ...c, phase: 'declined', approvalId: undefined, outcome: 'Not run: the answer was stopped.' };
    }
    if (c.phase === 'running') {
      return { ...c, phase: 'failed', outcome: 'Stopped while it ran; it may or may not have finished.' };
    }
    return c;
  });
}
