import type { CSSProperties, ReactNode } from 'react';

export interface DetailProps {
  title?: string;
  metadata?: { label: string; value: string }[];
  children: ReactNode;
}

// Maccy's most-cited usability complaint (spec §15.4) is that preview text
// "just disappears" — it cannot be selected or copied out of the preview
// pane. That is a correctness requirement here, not a style preference, so
// it is set explicitly rather than left to inherit from an ancestor that
// could someday turn it off.
const SELECTABLE: CSSProperties = { userSelect: 'text' };

/**
 * Right-hand or lower preview pane. Used by the clipboard preview and by
 * Ask's streaming response.
 *
 * Unlike a list row, nothing here is truncated with an ellipsis — that is a
 * list concern only (spec §15.5.7). This pane always renders the full
 * content and lets the user select and copy out of it.
 */
export function Detail({ title, metadata, children }: DetailProps) {
  return (
    <div className="dibs-detail">
      {title && <div className="dibs-detail-title">{title}</div>}
      <div className="dibs-detail-body" style={SELECTABLE}>{children}</div>
      {metadata && metadata.length > 0 && (
        <dl className="dibs-detail-meta">
          {metadata.map((m) => (
            <div key={m.label}>
              <dt>{m.label}</dt>
              <dd>{m.value}</dd>
            </div>
          ))}
        </dl>
      )}
    </div>
  );
}
