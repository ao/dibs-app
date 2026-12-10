import { timeAgo } from './format';
import type { ResolvedModel, SetupNeed } from './models';
import type { ConversationSummary, SavedPrompt } from './types';

/** Enough to be useful, few enough to stay calm. */
const MAX_RECENTS = 5;
const MAX_PROMPTS = 4;

export interface EmptyStateProps {
  recents: ConversationSummary[];
  prompts: SavedPrompt[];
  resolved: ResolvedModel | null;
  loading: boolean;
  /** The step Ask needs before it can answer, or `null` (see `setupNeed`). */
  setup: SetupNeed | null;
  onAddKey: (providerId: string) => void;
  onResume: (id: string) => void;
  onUsePrompt: (prompt: SavedPrompt) => void;
  onOpenModels: () => void;
  onOpenHistory: () => void;
}

/**
 * ⌥Space with nothing typed — the most-seen screen in the product.
 *
 * It answers the three questions someone actually has at that moment: which
 * model am I about to talk to, what was I just doing, and what can I invoke by
 * keyword. Everything here is one click or one keystroke away from being useful;
 * nothing here is an advertisement for a feature.
 *
 * Rendered as plain buttons rather than the `List` primitive on purpose. `List`
 * binds ↵ at the document level, and ↵ in the empty state must send the question
 * being typed, not open whatever row happened to be selected.
 */
export function EmptyState({
  recents,
  prompts,
  resolved,
  loading,
  setup,
  onAddKey,
  onResume,
  onUsePrompt,
  onOpenModels,
  onOpenHistory,
}: EmptyStateProps) {
  const shownRecents = recents.slice(0, MAX_RECENTS);
  const shownPrompts = prompts.slice(0, MAX_PROMPTS);
  const bare = shownRecents.length === 0 && shownPrompts.length === 0;
  // While a setup step stands between Ask and its first answer, that step is the screen: a
  // pill reading "No model configured" and a hint to press ↵ would both be advice that cannot
  // work yet.
  const settingUp = setup !== null && !loading;

  return (
    <div className="ask-empty">
      {!settingUp && (
        <button type="button" className="ask-model-pill" onClick={onOpenModels}>
          {resolved ? (
            <>
              <span className="ask-model-pill-name">{resolved.model.label}</span>
              <span className="ask-model-pill-provider">{resolved.provider.name}</span>
              {resolved.model.local && (
                <span className="ask-badge-local" title="Served from this machine — nothing leaves it">
                  Local
                </span>
              )}
            </>
          ) : (
            <span className="ask-model-pill-name">{loading ? 'Loading models…' : 'No model configured'}</span>
          )}
          <kbd>⌘M</kbd>
        </button>
      )}

      {settingUp && setup !== null && (
        // The Ask tab is on screen for everyone, so this is the first thing many people see in
        // it: one sentence and the control that does the job.
        <section className="ask-setup" aria-label="Set up Ask">
          {setup.kind === 'key' ? (
            <>
              <p className="ask-setup-text">
                Add your {setup.providerName} API key to start. It is kept in your Keychain.
              </p>
              <button type="button" className="ask-setup-action" onClick={() => onAddKey(setup.providerId)}>
                Add {/^[aeiou]/i.test(setup.providerName) ? 'an' : 'a'} {setup.providerName} API key
              </button>
            </>
          ) : setup.kind === 'held' ? (
            // The provider chosen answers on this Mac and cannot yet, and Ask will not quietly send
            // to a cloud instead (`resolveChoice`). Said, with the one door that changes it — the
            // user choosing another provider — because a pill reading "No model configured" would
            // send them to add a key that, by design, changes nothing.
            <>
              <p className="ask-setup-text">
                {setup.reason ?? `${setup.providerName} has no model to answer with right now.`} Ask waits for it
                rather than send your question off this Mac — a key you add is used only if you choose
                that provider.
              </p>
              <button type="button" className="ask-setup-action" onClick={onOpenModels}>
                Choose another model <kbd>⌘M</kbd>
              </button>
            </>
          ) : (
            <>
              <p className="ask-setup-text">
                Choose a model to start — from a provider you have a key for, or one running on
                this Mac.
              </p>
              <button type="button" className="ask-setup-action" onClick={onOpenModels}>
                Choose a model <kbd>⌘M</kbd>
              </button>
            </>
          )}
        </section>
      )}

      {settingUp ? null : bare ? (
        <p className="ask-empty-hint">
          {loading ? 'Loading…' : 'Ask anything. Press ↵ to send, ⇧↵ for a new line.'}
        </p>
      ) : (
        <div className="ask-empty-columns">
          {shownRecents.length > 0 && (
            <section className="ask-empty-section">
              <h2 className="ask-empty-heading">
                <span>Recent</span>
                <button type="button" className="ask-empty-more" onClick={onOpenHistory}>
                  All <kbd>⌘Y</kbd>
                </button>
              </h2>
              <ul className="ask-empty-list">
                {shownRecents.map((row) => (
                  <li key={row.id}>
                    <button
                      type="button"
                      className="ask-empty-row"
                      onClick={() => onResume(row.id)}
                      title={row.preview || row.title}
                    >
                      <span className="ask-empty-row-text">{row.title || row.preview}</span>
                      <span className="ask-empty-row-aside">{timeAgo(row.updatedAt)}</span>
                    </button>
                  </li>
                ))}
              </ul>
            </section>
          )}

          {shownPrompts.length > 0 && (
            <section className="ask-empty-section">
              <h2 className="ask-empty-heading">
                <span>Saved prompts</span>
                <span className="ask-empty-more-note">type the keyword</span>
              </h2>
              <ul className="ask-empty-list">
                {shownPrompts.map((prompt) => (
                  <li key={prompt.id}>
                    <button
                      type="button"
                      className="ask-empty-row"
                      onClick={() => onUsePrompt(prompt)}
                      title={prompt.template}
                    >
                      <kbd className="ask-empty-keyword">{prompt.keyword}</kbd>
                      <span className="ask-empty-row-text">{prompt.title}</span>
                    </button>
                  </li>
                ))}
              </ul>
            </section>
          )}
        </div>
      )}
    </div>
  );
}
