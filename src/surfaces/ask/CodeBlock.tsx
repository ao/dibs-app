import { Fragment, useMemo, useState } from 'react';
import { canHighlight, highlight } from './highlight';
import { copyToClipboard, errorMessage } from './askIpc';

export interface CodeBlockProps {
  code: string;
  lang?: string;
}

/**
 * A fenced code block from a model answer, with its own copy button.
 *
 * Per-block copy rather than one copy for the whole answer, because the answer
 * is prose *about* the code and pasting the prose into a terminal is never what
 * was wanted.
 */
export function CodeBlock({ code, lang }: CodeBlockProps) {
  const spans = useMemo(() => highlight(code, lang), [code, lang]);
  const [state, setState] = useState<{ label: string; detail?: string }>({ label: 'Copy' });

  async function onCopy(): Promise<void> {
    try {
      await copyToClipboard(code);
      setState({ label: 'Copied' });
    } catch (err) {
      // The real reason, never a generic failure (spec §10).
      setState({ label: 'Copy failed', detail: errorMessage(err) });
    }
    window.setTimeout(() => setState({ label: 'Copy' }), 1_600);
  }

  const tag = lang?.trim().split(/[\s:,]/)[0] ?? '';

  return (
    <figure className="ask-code">
      <figcaption className="ask-code-bar">
        <span className="ask-code-lang" data-known={canHighlight(lang)}>
          {tag || 'text'}
        </span>
        <button
          type="button"
          className="ask-code-copy"
          onClick={() => void onCopy()}
          title={state.detail ?? `Copy this ${tag || 'code'} block`}
        >
          {state.label}
        </button>
      </figcaption>
      <pre className="ask-code-pre">
        <code>
          {spans.map((span, i) =>
            span.kind === 'plain' ? (
              <Fragment key={i}>{span.text}</Fragment>
            ) : (
              <span key={i} className={`ask-tok ask-tok-${span.kind}`}>
                {span.text}
              </span>
            ),
          )}
        </code>
      </pre>
    </figure>
  );
}
