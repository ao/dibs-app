/**
 * How a snippet row looks: `;name`, then its first line — none for a hidden one, whose text never
 * reaches the webview (census row S1) — and, for `;name text`, what fills its question.
 */
import type { SnippetRowData } from './sections';
import './snippets.css';

export function SnippetRowBody({ snippet }: { readonly snippet: SnippetRowData }) {
  switch (snippet.kind) {
    case 'snippet': {
      const { summary, input } = snippet.match;
      return (
        <div className="dibs-hub-commandrow dibs-hub-snippetrow" data-secret={summary.secret || undefined}>
          <span className="dibs-row-kind" aria-hidden>
            ;
          </span>
          <span className="dibs-hub-commandtitle">
            <bdi>{summary.name}</bdi>
          </span>
          {summary.secret ? (
            <span className="dibs-hub-snippetpreview" aria-label="hidden">
              🔒 hidden
            </span>
          ) : input !== null && input !== '' && summary.inputs.length > 0 ? (
            <span className="dibs-hub-snippetpreview">
              <bdi>{summary.inputs[0]!.label}</bdi>:{' '}
              <q>
                <bdi>{input}</bdi>
              </q>
            </span>
          ) : input !== null && input !== '' ? (
            <span className="dibs-hub-snippetpreview">takes no input — ↵ pastes it as is</span>
          ) : (
            <span className="dibs-hub-snippetpreview">{summary.preview}</span>
          )}
        </div>
      );
    }
    case 'new':
      return (
        <div className="dibs-hub-commandrow dibs-hub-snippetrow" data-kind="new">
          <span className="dibs-row-kind" aria-hidden>
            +
          </span>
          <span className="dibs-hub-commandtitle">{snippet.name === '' ? 'New snippet…' : <>New snippet <q>;{snippet.name}</q></>}</span>
          {snippet.firstOne === true && (
            // What's new for an upgrader, where they meet it: 0.3.0 searched for a `;` typed first.
            // A leading space is the `?` sheet's "Search as typed", and it makes no chip.
            <span className="dibs-hub-snippetpreview">New in 0.4.0: ; opens your snippets — to search for ; as typed, start with a space</span>
          )}
        </div>
      );
    case 'none':
      return (
        <div className="dibs-hub-commandrow dibs-hub-snippetrow" data-kind="none">
          <span className="dibs-row-kind" aria-hidden>
            ;
          </span>
          <span className="dibs-hub-commandtitle">
            Nothing in Snippets for <q>{snippet.text}</q> — search everything for <q>;{snippet.text}</q>
          </span>
        </div>
      );
  }
}
