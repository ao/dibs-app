import { useRef } from 'react';
import { ErrorBoundary } from '../../ui/ErrorBoundary';
import { Markdown } from './Markdown';
import { ToolCards } from './ToolCards';
import type { Citation } from './citations';
import { formatCount } from './format';
import { useStickyScroll } from './useStickyScroll';
import type { AiProviderInfo, AskError } from './types';
import type { ThreadTurn } from './useAsk';

export interface ThreadProps {
  turns: ThreadTurn[];
  streaming: boolean;
  /** The catalogue, so a refused key can be named and its remedy worded for what is stored. */
  providers?: AiProviderInfo[];
  /** Open the key prompt for a provider — a refused key's "Replace key". */
  onKey?: (providerId: string) => void;
  /** Explicitly send the failed turn again. */
  onRetry?: (assistantTurnId: string) => void;
  /** The user's ✓ or ✗ on an ask-first tool call. */
  onDecide?: (approvalId: string, approved: boolean) => void;
  /** Open something a tool card found. */
  onCite?: (citation: Citation) => void;
}

/**
 * The conversation. Question, answer, follow-up, in order (spec §8.2).
 *
 * The scroll container lives here rather than around the whole surface so the
 * composer and the context chip stay fixed while tokens land — a composer that
 * drifts as an answer grows is the layout jump the brief calls out, and it is
 * also how you lose the thing you were half-way through typing.
 */
export function Thread({ turns, streaming, providers = [], onKey, onRetry, onDecide, onCite }: ThreadProps) {
  const scrollRef = useRef<HTMLDivElement>(null);
  // Length rather than the array: the identity changes on every delta anyway,
  // and length is what actually moved the scroll height.
  const grown = turns.reduce((n, t) => n + t.content.length, 0);
  const { pinned, jumpToLatest } = useStickyScroll(scrollRef, grown);

  const openTurn = streaming
    ? [...turns].reverse().find((t) => t.role === 'assistant' && !t.error && !t.cancelled)
    : undefined;
  const openTurnId = openTurn?.id;
  // Busy while an answer is being *written*, so a screen reader is not read every token —
  // and not while waiting for the first, or `aria-busy` would also hold back "Thinking…".
  const writing = openTurn !== undefined && openTurn.content !== '';

  return (
    <div className="ask-thread-wrap">
      <div
        ref={scrollRef}
        className="ask-thread"
        role="log"
        aria-label="Conversation"
        aria-busy={writing}
        tabIndex={0}
      >
        {turns.map((turn, index) =>
          turn.role === 'user' ? (
            <div key={turn.id} className="ask-turn ask-turn-user">
              <div className="ask-turn-question">{turn.content}</div>
              {turn.context && (
                <div className="ask-turn-context">
                  Sent with {formatCount(turn.context.chars)} characters
                  {turn.context.source ? ` from ${turn.context.source}` : ''}
                  {turn.context.truncated ? ' (truncated)' : ''}
                </div>
              )}
              {!turn.vaultOutcomes?.length && turn.vault?.map((reference) => (
                <div
                  key={`${reference.vaultId.root}:${reference.vaultId.device}:${reference.vaultId.inode}:${reference.path}:${reference.heading ?? ''}`}
                  className="ask-turn-context ask-turn-attachments"
                >
                  {reference.presentation === 'context' ? 'Sending with ' : 'Attaching '}
                  {reference.presentation === 'context'
                    ? `${formatCount(reference.maxChars)} characters from ${reference.label}`
                    : `${reference.label} (${formatCount(reference.maxChars)} characters)`}
                </div>
              ))}
              {turn.vaultOutcomes?.map((outcome) => {
                const reference = outcome.reference;
                const identity = `${reference.vaultId.root}:${reference.vaultId.device}:${reference.vaultId.inode}:${reference.path}:${reference.heading ?? ''}`;
                return (
                  <div key={`outcome:${identity}`} className="ask-turn-context ask-turn-attachments">
                    {outcome.sentChars !== undefined
                      ? `${reference.label}: sent (${formatCount(outcome.sentChars)} characters${outcome.truncated ? ', truncated' : ''})`
                      : `${reference.label}: not sent (${outcome.reason ?? 'the note could not be checked'})`}
                  </div>
                );
              })}
              {turn.attachments && turn.attachments.length > 0 && (
                <div className="ask-turn-context ask-turn-attachments">
                  Attached{' '}
                  {turn.attachments
                    .map((a) => `${a.label} (${formatCount(a.chars)} characters${a.truncated ? ', truncated' : ''})`)
                    .join(', ')}
                </div>
              )}
            </div>
          ) : (
            <div
              key={turn.id}
              className="ask-turn ask-turn-assistant"
              data-streaming={turn.id === openTurnId || undefined}
            >
              {turn.tools && turn.tools.length > 0 && (
                <ToolCards
                  cards={turn.tools}
                  providerName={providers.find((p) => p.id === turn.provider)?.name}
                  onDecide={onDecide}
                  onCite={onCite}
                />
              )}
              {turn.content ? (
                // One answer the renderer cannot draw shows as its own plain text, and the
                // thread around it — and the composer — carry on. Reset by each new token, so
                // a stream that tripped it half-way is formatted again once it can be.
                <ErrorBoundary
                  name="an answer"
                  resetKey={turn.content}
                  fallback={() => (
                    <div className="ask-md-fallback">
                      <pre>{turn.content}</pre>
                      <p className="ask-md-fallback-note">Shown as plain text: it could not be formatted.</p>
                    </div>
                  )}
                >
                  <Markdown source={turn.content} />
                </ErrorBoundary>
              ) : (
                // Words where there used to be a lone blinking caret. A model that takes
                // seconds over its first token — a large one, a cold local server — left an
                // empty bubble that read as nothing happening. The first delta replaces it,
                // and `aria-live` says it, since a caret said nothing to a screen reader.
                turn.id === openTurnId && (
                  <div className="ask-thinking" aria-live="polite">
                    {turn.tools?.some((c) => c.phase === 'waiting') ? 'Waiting for your OK…' : 'Thinking…'}
                  </div>
                )
              )}
              {turn.cancelled && <div className="ask-note">Stopped</div>}
              {turn.error && (
                <ErrorBlock
                  error={turn.error}
                  provider={providers.find((p) => p.id === turn.provider)}
                  onKey={onKey}
                  retryMayRepeatActions={turn.tools?.some(
                    (card) => card.policy === 'askFirst' && card.phase === 'done',
                  )}
                  onRetry={
                    onRetry === undefined || streaming || index !== turns.length - 1
                      ? undefined
                      : () => onRetry(turn.id)
                  }
                />
              )}
            </div>
          ),
        )}
      </div>

      {!pinned && (
        <button type="button" className="ask-jump" onClick={jumpToLatest}>
          Jump to latest ↓
        </button>
      )}
    </div>
  );
}

/**
 * A provider failure, shown as the provider described it (spec §10).
 *
 * The status and the message are both rendered verbatim, because "failed" is not
 * actionable and the three failures that actually happen — no key, rate limit,
 * wrong model id — each need a different response from the user. The hint is
 * added *beside* the real message, never instead of it.
 */
export function ErrorBlock({
  error,
  provider,
  onKey,
  retryMayRepeatActions = false,
  onRetry,
}: {
  error: AskError;
  /** The provider this turn was asked of, when the catalogue knows it. */
  provider?: AiProviderInfo | undefined;
  onKey?: ((providerId: string) => void) | undefined;
  /** True when the failed attempt completed an approved write before it failed. */
  retryMayRepeatActions?: boolean | undefined;
  /** The user's explicit second attempt. Absent for a historical error that cannot be replayed. */
  onRetry?: (() => void) | undefined;
}) {
  const hint = errorHint(error);
  return (
    <div className="ask-error" role="alert">
      <div className="ask-error-head">
        <span className="ask-error-status">{error.status === null ? 'Request failed' : `HTTP ${error.status}`}</span>
      </div>
      <div className="ask-error-message">{error.message}</div>
      {hint?.kind === 'text' && <div className="ask-error-hint">{hint.text}</div>}
      {hint?.kind === 'key' && <KeyRemedy provider={provider} onKey={onKey} />}
      {onRetry !== undefined && retryMayRepeatActions && (
        <div className="ask-error-hint">Retry may run completed actions again.</div>
      )}
      {onRetry !== undefined && (
        <button type="button" className="ask-error-action" onClick={onRetry}>
          Retry
        </button>
      )}
    </div>
  );
}

/**
 * The key remedy, as a button where it can be one.
 *
 * It used to read "Add or update this provider's API key in Settings", and there was no such
 * control in Settings — the hint named a fix the user could not find. Now it opens the key
 * prompt for the provider this turn was asked of, in place. Only when that provider is not in
 * the catalogue does it fall back to words, and the words name a place that exists.
 */
function KeyRemedy({
  provider,
  onKey,
}: {
  provider: AiProviderInfo | undefined;
  onKey: ((providerId: string) => void) | undefined;
}) {
  if (provider === undefined || onKey === undefined) {
    return <div className="ask-error-hint">Replace this provider’s API key in Settings › Ask, then send again.</div>;
  }
  const verb = provider.keyStored ? 'Replace key' : 'Add key';
  return (
    <div className="ask-error-hint ask-error-remedy">
      <span>
        {provider.keyStored
          ? `Replace the ${provider.name} API key, then send again.`
          : `Add a ${provider.name} API key, then send again.`}
      </span>
      <button
        type="button"
        className="ask-error-action"
        aria-label={`${verb} for ${provider.name}`}
        onClick={() => onKey(provider.id)}
      >
        {verb}
      </button>
    </div>
  );
}

/** A next step: the key remedy, which `ErrorBlock` draws as a button, or a sentence. */
export type ErrorHint = { readonly kind: 'key' } | { readonly kind: 'text'; readonly text: string };

const text = (sentence: string): ErrorHint => ({ kind: 'text', text: sentence });

/**
 * A next step where there is an unambiguous one. Never a replacement message.
 *
 * ## The status is checked before the words, and that ordering is the fix
 *
 * A user reported an HTTP 503 whose body read *"This **model** is currently
 * experiencing high demand. Spikes in demand are usually temporary. Please try again
 * later."* — and Dibs's hint underneath it said *"That model may no longer be offered
 * — pick another with ⌘M."*
 *
 * The `/model/` heuristic matched the word in a message that was about *load*, so the
 * app told the user to change something that was not wrong, and buried the one word
 * that mattered: **later**. Every message from every provider mentions the model,
 * because that is what the request was about, so matching on the word alone was never
 * going to be safe.
 *
 * Now: a 5xx is answered before any text is read, and the `/model/` fallback only
 * applies when there is no status at all to go on. Being wrong about a remedy is worse
 * than offering none — it sends someone to fix a thing that was fine.
 */
export function errorHint(error: AskError): ErrorHint | null {
  const message = error.message.toLowerCase();

  if (error.status === 401 || error.status === 403) {
    return { kind: 'key' };
  }
  if (error.status === 429) {
    return text('Rate limited. Wait a moment, or switch model with ⌘M.');
  }
  // 503 is the one the user hit, and 500/502/504 mean the same thing to a reader:
  // nothing you can change will help, and it is very likely fixed by waiting. Dibs
  // has already retried once (`provider::is_retryable`), so this is the second refusal
  // — worth saying, or "try again" reads as advice the app did not take itself.
  if (error.status !== null && error.status >= 500) {
    return text(
      error.status === 503
        ? 'The provider is overloaded, not misconfigured — nothing here is wrong. Dibs already retried once; give it a minute, or switch model with ⌘M.'
        : 'The provider had a server-side failure. Dibs already retried once; try again shortly, or switch model with ⌘M.',
    );
  }
  if (error.status === 404) {
    return text('That model may no longer be offered — pick another with ⌘M.');
  }
  if (/api key|unauthor|credential|authentication/.test(message)) {
    return { kind: 'key' };
  }
  if (/rate limit|quota|too many requests/.test(message)) {
    return text('Rate limited. Wait a moment, or switch model with ⌘M.');
  }
  if (error.status === null) {
    // Ordered before the `/model/` guess on purpose: "never reached the provider" is a
    // fact, and a model id cannot be the explanation for a request that was not sent.
    return text('The request never reached the provider. Check the network, or pick a local model with ⌘M.');
  }
  // Only with a status that is none of the above — a 4xx we have no specific reading
  // of — is the word "model" worth acting on.
  if (/unknown model|model not found|no such model|invalid model/.test(message)) {
    return text('That model may no longer be offered — pick another with ⌘M.');
  }
  return null;
}
