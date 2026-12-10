/**
 * One row of the ⌘K list.
 *
 * Single line, like every other row in Dibs — density is the feature (§15.4).
 * What a row must make obvious, in order of importance:
 *
 * 1. **Which action it is**, with the part you typed marked.
 * 2. **Whether it is the one for this clip.** A `kind: 'clip'` action that names
 *    the clip's kind is the contextual answer; a global or query action is not.
 * 3. **What it will reach.** `needs` is rendered as `net:duckduckgo.com` rather
 *    than a padlock, because the host is the information — a clipboard manager
 *    that phones somewhere should say where before you press ↵, not after.
 */
import { Fragment } from 'react';
import { segmentize } from '../clipboard/rowText';
import { permissionLabel } from './format';
import type { RankedAction } from './ranking';

export interface ActionRowProps {
  readonly entry: RankedAction;
  /** `appearance.highlightMatches`. Off means no `<mark>` at all. */
  readonly highlight: boolean;
}

export function ActionRow({ entry, highlight }: ActionRowProps) {
  const { action, spans, reason } = entry;
  const segments = segmentize(action.title, highlight ? spans : []);

  return (
    <>
      <span className="dibs-row-kind" aria-hidden>
        {action.icon ?? '›'}
      </span>

      <span className="dibs-row-text">
        <span className="dibs-actions-title">
          {segments.map((segment, i) =>
            segment.matched ? (
              // <mark>, not a styled span: assistive technology announces it as
              // a highlight, which is what it is.
              <mark key={i} className="dibs-actions-hl">
                {segment.text}
              </mark>
            ) : (
              <Fragment key={i}>{segment.text}</Fragment>
            ),
          )}
        </span>
        {action.subtitle && <span className="dibs-actions-subtitle">{action.subtitle}</span>}
      </span>

      {/* Why the row is here, when it is not simply "you typed its name". */}
      {reason === 'noun' && (
        <span className="dibs-row-badge" title="Runs on the text you typed">
          on your text
        </span>
      )}
      {reason === 'keyword' && (
        <span className="dibs-row-badge" title="Matched a keyword rather than the title">
          keyword
        </span>
      )}

      {action.needs?.map((permission) => (
        <span
          key={permissionLabel(permission)}
          className="dibs-row-badge dibs-actions-needs"
          title={`Needs ${permissionLabel(permission)}`}
        >
          {permissionLabel(permission)}
        </span>
      ))}
    </>
  );
}
