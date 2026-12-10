/**
 * The footer names only keys the row answers to (AGENTS.md §1.1: "a hint that names a chord the
 * selected row cannot use is worse than no hint").
 */
import { describe, expect, it } from 'vitest';
import type { SnippetSummary } from './snippetsIpc';
import { snippetRowHints } from './hints';
import { snippetRow } from './sections';

const greet = { id: 's1', name: 'greet', inputs: [{ label: 'Name' }], blocked: false, secret: false } as unknown as SnippetSummary;

describe('the snippet row’s footer hints', () => {
  it('name → edit and ⌥⌫ delete on a snippet the field only names', () => {
    expect(snippetRowHints(snippetRow({ summary: greet, input: null, exact: true }))).toEqual({
      enter: 'paste',
      right: 'edit',
      remove: 'delete',
    });
  });

  it('name neither while the field holds `;name text`, where → moves the caret and ⌥⌫ deletes a word (final #11)', () => {
    // `snippetChords.ts` gives → and ⌥⌫ to the field while the text after the name is typed; the
    // footer went on saying "→ edit" and "⌥⌫ delete" over keys that did neither.
    for (const input of ['Sam', '']) {
      const hints = snippetRowHints(snippetRow({ summary: greet, input, exact: true }));
      expect(hints.enter).toBe('paste');
      expect(hints.right).toBeNull();
      expect(hints.remove).toBeNull();
    }
  });
});
