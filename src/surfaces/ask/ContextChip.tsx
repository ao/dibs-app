import { useState } from 'react';
import { describeContext, type ContextPayload } from './context';

export interface ContextChipProps {
  payload: ContextPayload;
  /** Which app the text came from, when the backend could tell us. */
  source: string | null;
  onDetach: () => void;
}

/**
 * The attached-selection chip (spec §8.2, §8.4).
 *
 * This is the whole privacy contract made visible: text from another app is
 * about to be handed to a third party, so it is shown, counted, and removable
 * with one key before that happens. It renders unconditionally whenever a
 * selection is attached — there is no compact mode and no auto-hide, because
 * every such affordance is a way for context to travel unnoticed.
 *
 * The count is the *sent* count, and expanding shows the *sent* text, so a
 * truncated attachment cannot look complete.
 */
export function ContextChip({ payload, source, onDetach }: ContextChipProps) {
  const [expanded, setExpanded] = useState(false);
  const summary = describeContext(payload);

  return (
    <div className="ask-context" data-truncated={payload.truncated || undefined}>
      <button
        type="button"
        className="ask-chip"
        aria-expanded={expanded}
        onClick={() => setExpanded((v) => !v)}
        title="Show exactly what will be sent"
      >
        <span className="ask-chip-icon" aria-hidden>
          ⌗
        </span>
        <span className="ask-chip-source">{source ?? 'Selected text'}</span>
        <span className="ask-chip-count">{summary}</span>
        {payload.truncated && <span className="ask-chip-warn">truncated</span>}
      </button>
      <button
        type="button"
        className="ask-chip-detach"
        onClick={onDetach}
        aria-label="Detach context"
        title="Detach context (⌘⇧↵)"
      >
        ✕
      </button>
      {expanded && (
        <pre className="ask-chip-preview" aria-label="Context that will be sent">
          {payload.text}
        </pre>
      )}
    </div>
  );
}
