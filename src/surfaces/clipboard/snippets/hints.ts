/**
 * What the footer says ↵, → and ⌥⌫ do on a snippet row — the keys `snippets/snippetChords.ts`
 * gives it, and ↵'s `useSnippets.activate`. A snippet has no verbs to →, which edits it instead.
 *
 * While the field holds `;name text` the row names neither → nor ⌥⌫: there they are the field's —
 * the caret right, the word before it (`snippetChords.ts`'s `typingAfterTheName`) — and a footer
 * saying "→ edit" and "⌥⌫ delete" over them named keys that did neither (final hunt 040 #11).
 */
import type { RowKeyHints } from '../boards/hints';
import type { SnippetRowItem } from './sections';

export function snippetRowHints(row: SnippetRowItem): RowKeyHints {
  const data = row.snippet;
  switch (data.kind) {
    case 'snippet': {
      const typing = data.match.input !== null;
      return {
        enter: data.match.summary.blocked ? 'fix it' : 'paste',
        right: typing ? null : 'edit',
        remove: typing ? null : 'delete',
      };
    }
    case 'new':
      return { enter: 'make it', right: null, remove: null };
    case 'none':
      return { enter: 'search everything', right: null, remove: null };
  }
}
