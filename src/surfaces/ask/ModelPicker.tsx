import { useMemo, useState } from 'react';
import { PickerOverlay } from './PickerOverlay';
import { costNote, pickerEntries, type PickerEntry } from './models';
import type { AiProviderInfo, ModelChoice } from './types';
import './tools.css';

export interface ModelPickerProps {
  providers: AiProviderInfo[];
  current: ModelChoice | null;
  onPick: (choice: ModelChoice) => void;
  /** Open the inline key prompt for a provider: to add its key, or to replace the stored one. */
  onKey: (providerId: string) => void;
  /** Re-ask every provider for its models, bypassing the cache. */
  onRefresh: () => void;
  refreshing: boolean;
}

/** Headers label the models under them; only a model is a choice (`List`'s `isHeader`). */
const isProviderHeader = (entry: PickerEntry): boolean => entry.kind === 'provider';

/**
 * ⌘M — provider and model in one list (spec §8.2).
 *
 * One flat list rather than two dependent selects: picking "Anthropic" and then
 * "Sonnet" is two decisions to express one intent, and it makes the fast path
 * (type three letters of the model name, ↵) impossible.
 *
 * Locally-served models are badged. That badge is the feature, not decoration —
 * it is the only place in the product where "this prompt does not leave the
 * machine" is legible, and it is the difference between pasting a paragraph of
 * someone else's contract in and thinking twice.
 *
 * ## Every provider has a header, and the header says how it stands
 *
 * "i can't toggle to other providers and see what is configured or not." A model list comes
 * from the provider itself, so a provider with no key contributes no rows — it used to appear
 * only as a line above the list, while a configured one appeared as bare rows with nothing to
 * say a key was saved, and nothing to replace one with. Now each provider heads its own group
 * with its status (`providerStatus`) and its key verb (`keyAction`): Add key where one is
 * missing, Replace key where one is stored. The headers are not choices — ↑ ↓ step over them
 * and ↵ never lands on one — and their buttons are reached with ⇥.
 *
 * Refresh is here rather than automatic on open because the catalogue is cached
 * (see `providerCatalogue.ts`) and "I just started Ollama" needs an answer sooner
 * than the TTL.
 */
export function ModelPicker({ providers, current, onPick, onKey, onRefresh, refreshing }: ModelPickerProps) {
  const [query, setQuery] = useState('');
  const entries = useMemo(() => pickerEntries(providers, query), [providers, query]);
  const modelCount = entries.filter((entry) => entry.kind === 'model').length;

  const localCount = useMemo(
    () => providers.reduce((n, p) => n + p.models.filter((m) => m.local).length, 0),
    [providers],
  );

  return (
    <PickerOverlay<PickerEntry>
      label="Choose a provider and model"
      placeholder="Filter models…"
      query={query}
      onQueryChange={setQuery}
      items={entries}
      isHeader={isProviderHeader}
      getKey={(entry) =>
        entry.kind === 'provider' ? `provider:${entry.provider.id}` : `${entry.row.providerId}/${entry.row.model.id}`
      }
      onActivate={(entry) => {
        if (entry.kind === 'model') onPick({ provider: entry.row.providerId, model: entry.row.model.id });
      }}
      emptyMessage={
        providers.length === 0
          ? 'No providers available. Add an API key, or start a local server for on-device models.'
          : 'No model matches that.'
      }
      footer={
        <>
          {modelCount} model{modelCount === 1 ? '' : 's'}
          {localCount > 0 && ` · ${localCount} on this machine`}
          {' · '}
          <kbd>↵</kbd> use
          {' · '}
          <button type="button" className="ask-overlay-refresh" onClick={onRefresh} disabled={refreshing}>
            {refreshing ? 'Refreshing…' : 'Refresh'}
          </button>
        </>
      }
      renderItem={(entry) => {
        if (entry.kind === 'provider') {
          const { provider, status, keyAction } = entry;
          const verb = keyAction === 'add' ? 'Add key' : 'Replace key';
          return (
            <div className="ask-provider-head" data-tone={status.tone}>
              <span className="ask-provider-name">{provider.name}</span>
              <span className="ask-provider-status">{status.text}</span>
              {keyAction !== null && (
                <button
                  type="button"
                  className="ask-provider-action"
                  // Every header has a button that reads "Add key" or "Replace key", so the
                  // provider goes into the name: four identical "Replace key"s in a rotor are
                  // four buttons nobody can tell apart.
                  aria-label={`${verb} for ${provider.name}`}
                  onClick={() => onKey(provider.id)}
                >
                  {verb}
                </button>
              )}
            </div>
          );
        }
        const { row } = entry;
        const isCurrent = current?.provider === row.providerId && current?.model === row.model.id;
        const owner = providers.find((p) => p.id === row.providerId);
        const note = owner ? costNote(owner, row.model) : null;
        return (
          <>
            <span className="dibs-row-kind" aria-hidden>
              {isCurrent ? '●' : ''}
            </span>
            <span className="dibs-row-text">
              <span className="ask-model-name">{row.model.label}</span>
              {note !== null && <span className="ask-model-note"> — {note}</span>}
            </span>
            {row.model.local && (
              <span className="dibs-row-badge ask-badge-local" title="Served from this machine — nothing leaves it">
                Local
              </span>
            )}
          </>
        );
      }}
    />
  );
}
