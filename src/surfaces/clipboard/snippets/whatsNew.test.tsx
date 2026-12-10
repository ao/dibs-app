/**
 * What's new, said where an upgrader meets it (final hunt 040, upgrade #18): in 0.3.0 a `;` typed
 * first was searched for; in 0.4.0 it opens Snippets. Someone with no snippets yet has never chosen
 * that, so the chip's "New snippet" row says so, and how to search for `;` as typed — a leading
 * space, the `?` sheet's "Search as typed".
 */
import { render } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { snippetSections, type SnippetRowItem } from './sections';
import type { SnippetSummary } from './snippetsIpc';
import { SnippetRowBody } from './SnippetViews';

const sig = { id: 's1', name: 'sig', preview: 'Best', secret: false, inputs: [], blocked: false, usedAt: null, useCount: 0 } as SnippetSummary;

function newRow(snippets: readonly SnippetSummary[], text: string): SnippetRowItem {
  const row = snippetSections(snippets, text)[0]!.rows.find((r) => (r as SnippetRowItem).snippet.kind === 'new');
  if (row === undefined) throw new Error('no New snippet row');
  return row as SnippetRowItem;
}

describe('the `;` chip for someone with no snippets yet', () => {
  it('says `;` opens Snippets now, and that a leading space searches for it as typed — on `;` alone and on `;foo`', () => {
    for (const text of ['', 'foo']) {
      const { container, unmount } = render(<SnippetRowBody snippet={newRow([], text).snippet} />);
      expect(container.textContent).toContain('New in 0.4.0');
      expect(container.textContent).toContain('start with a space');
      unmount();
    }
  });

  it('says nothing of it once there is a snippet: the user has found the feature', () => {
    const { container } = render(<SnippetRowBody snippet={newRow([sig], '').snippet} />);
    expect(container.textContent).not.toContain('New in 0.4.0');
  });
});
