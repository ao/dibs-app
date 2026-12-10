/**
 * The Snippets chip's rows (design §4.2): the snippets `route.ts` found, then the offer to make one
 * — or, when nothing is found and no name can be made, the way out: search everything for what was
 * typed, `;` and all.
 */
import type { Section } from '../rows';
import { routeSnippets, type SnippetMatch } from './route';
import type { SnippetSummary } from './snippetsIpc';

/** What a snippet row is. */
export type SnippetRowData =
  | { readonly kind: 'snippet'; readonly match: SnippetMatch }
  /**
   * "New snippet…" (`name` empty) or "New snippet ;na". `firstOne` when there are no snippets at
   * all: someone who has never made one, an upgrader from 0.3.0 most likely, for whom a `;` typed
   * first used to be searched for — the row says what is new (final hunt 040, upgrade #18).
   */
  | { readonly kind: 'new'; readonly name: string; readonly firstOne?: boolean }
  /** "Nothing in Snippets for 'x' — search everything (⌘1)", which searches for `;x`. */
  | { readonly kind: 'none'; readonly text: string };

export interface SnippetRowItem {
  readonly type: 'snippet';
  readonly id: string;
  readonly snippet: SnippetRowData;
}

export function snippetRow(match: SnippetMatch): SnippetRowItem {
  return { type: 'snippet', id: `snippet:${match.summary.id}`, snippet: { kind: 'snippet', match } };
}

/** The chip's one section, for its text. */
export function snippetSections(snippets: readonly SnippetSummary[], text: string): readonly Section[] {
  const { matches, offer } = routeSnippets(snippets, text);
  const rows: SnippetRowItem[] = matches.map(snippetRow);
  if (offer !== null) {
    rows.push({ type: 'snippet', id: 'snippet:new', snippet: { kind: 'new', name: offer, ...(snippets.length === 0 ? { firstOne: true } : {}) } });
  }
  if (rows.length === 0) rows.push({ type: 'snippet', id: 'snippet:none', snippet: { kind: 'none', text } });
  return [{ id: 'snippets', title: '', rows }];
}
