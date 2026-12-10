/**
 * ⌘↵ in the `!` scope: a question to the user's own model, answered in the shell's pane.
 *
 * A second `useAsk` — the Ask tab's own hook — so turn matching, the stall watchdog and cancel
 * are Ask's. What is the shell's is the question (`shellAsk.ts`), the context (Rust's
 * `shell_ask_context`: secrets out, the last 4 KB), and what happens to a command in the answer:
 * it is offered as a "Use" row, and using it fills the field — it never runs (`useShell`).
 *
 * **Only the provider the user saved for Ask** (`ai.defaultProvider`, and `ai.defaultModel` when
 * set). Ask's tab falls back to any provider with a key; a command line does not — a failing
 * command's output must not go somewhere the user did not choose. With none chosen, nothing is
 * sent and the pane says where to choose one.
 */
import { useCallback, useEffect, useRef, useState } from 'react';
import { onDibsEvent } from '../../../ipc/events';
import { loadProviderCatalogue } from '../../ask/providerCatalogue';
import { savedChoice as sharedSavedChoice, type AskDoor, type SavedChoice } from '../../ask/savedChoice';
import type { AiProviderInfo } from '../../ask/types';
import { useAsk } from '../../ask/useAsk';
import { extractCommand, type ShellAskRequest } from './shellAsk';

export interface ShellAskState {
  readonly request: ShellAskRequest;
  /** Who answers, once known: "Claude Opus · Anthropic". */
  readonly via: string | null;
  /** Nothing was sent, and why. */
  readonly blocked: string | null;
  readonly answer: string;
  readonly streaming: boolean;
  readonly error: string | null;
  /** The command in the answer, offered as the "Use" row. */
  readonly command: string | null;
}

export interface UseShellAsk {
  readonly state: ShellAskState | null;
  readonly ask: (request: ShellAskRequest) => void;
  /** Stop a streaming answer and take the card away. */
  readonly dismiss: () => void;
}

/** Where the `!` scope sends a user to fix what Ask is missing: the Ask tab, ⌘5. */
const SHELL_DOOR: AskDoor = {
  joiner: ' — ',
  choose: 'choose one in the Ask tab (⌘5).',
  addKey: 'add one in the Ask tab (⌘5).',
  chooseModel: 'choose a model in the Ask tab (⌘5).',
};

/** The provider and model saved for Ask — and nothing else — or why there is none (`ask/savedChoice`). */
export function savedChoice(providers: readonly AiProviderInfo[], settings: Readonly<Record<string, unknown>>): SavedChoice {
  return sharedSavedChoice(providers, settings, SHELL_DOOR);
}

export function useShellAsk(aiEnabled: boolean, settings: Readonly<Record<string, unknown>>): UseShellAsk {
  const { turns, phase, send, cancel, reset } = useAsk();
  const [card, setCard] = useState<{ seq: number; request: ShellAskRequest; via: string | null; blocked: string | null } | null>(null);
  const seq = useRef(0);
  const settingsRef = useRef(settings);
  settingsRef.current = settings;

  const dismiss = useCallback(() => {
    seq.current += 1;
    cancel();
    reset();
    setCard(null);
  }, [cancel, reset]);

  const ask = useCallback(
    (request: ShellAskRequest) => {
      seq.current += 1;
      const mine = seq.current;
      cancel();
      reset();
      if (!aiEnabled) {
        setCard({ seq: mine, request, via: null, blocked: 'Ask AI is off. Turn it on in Settings › Ask to ask about a command.' });
        return;
      }
      setCard({ seq: mine, request, via: null, blocked: null });
      void (async () => {
        try {
          const providers = await loadProviderCatalogue();
          if (seq.current !== mine) return;
          const saved = savedChoice(providers, settingsRef.current);
          if ('blocked' in saved) {
            setCard((c) => (c && c.seq === mine ? { ...c, blocked: saved.blocked } : c));
            return;
          }
          setCard((c) => (c && c.seq === mine ? { ...c, via: saved.via } : c));
          await send(request.prompt, {
            provider: saved.choice.provider,
            model: saved.choice.model,
            context: request.context,
            contextSource: request.context === null ? null : 'Shell',
            contextTruncated: false,
          });
        } catch (err) {
          if (seq.current !== mine) return;
          const message = err instanceof Error ? err.message : String(err);
          setCard((c) => (c && c.seq === mine ? { ...c, blocked: `Could not ask: ${message}` } : c));
        }
      })();
    },
    [aiEnabled, cancel, reset, send],
  );

  // Ask switched off mid-answer: stop, and say nothing more.
  useEffect(() => {
    if (!aiEnabled && card !== null && card.blocked === null) dismiss();
  }, [aiEnabled, card, dismiss]);

  // Erase everything erased Ask's kept conversations, this card's among them, and the shell history
  // its question was about (the owner's decision, 2026-11-05): the card goes. A Clear keeps them,
  // and sends only `history:cleared`.
  useEffect(() => {
    let live = true;
    let off: (() => void) | null = null;
    void onDibsEvent('conversations:erased', () => dismiss()).then((unsubscribe) => {
      if (live) off = unsubscribe;
      else unsubscribe();
    });
    return () => {
      live = false;
      off?.();
    };
  }, [dismiss]);

  const last = [...turns].reverse().find((t) => t.role === 'assistant');
  const answer = last?.content ?? '';
  const state: ShellAskState | null =
    card === null
      ? null
      : {
          request: card.request,
          via: card.via,
          blocked: card.blocked,
          answer,
          streaming: phase === 'streaming',
          error: last?.error ? last.error.message : null,
          command: phase === 'streaming' ? null : extractCommand(answer),
        };
  return { state, ask, dismiss };
}
