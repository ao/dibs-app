/**
 * Citations in an answer: the links the system prompt asks a model to write when it uses
 * something from the user's own library (`ai/system_prompt.rs`).
 *
 * - `[label](dibs://clip/<id>)` — a clip; opens it in Dibs.
 * - `[title](dibs://note/<id>)` — a Dibs note.
 * - `[[Note name#Heading]]` — an Obsidian vault note; the vault stream opens it.
 *
 * `dibs:` is not a scheme `open_url` will hand to the OS, and these never reach it: the
 * renderer turns them into citation chips that call the surface (`AnswerLinkHandlers.cite`).
 * An id that is not shaped like one Dibs writes is not a citation, so a model cannot smuggle
 * a path or a script through one — it renders as the blocked link any unknown scheme does.
 * Only the prefixes in `links.ts` are read: a link in 0.5.0's scheme inside a clip's copied text
 * stays text, because the clip is what the user copied (migration 13 rewrote the ones Dibs kept).
 */

import { CLIP_LINK, NOTE_LINK } from './links';

export type Citation =
  | { readonly kind: 'clip'; readonly id: string }
  | { readonly kind: 'note'; readonly id: string }
  | { readonly kind: 'vault'; readonly target: string };

/** A uuid, as Dibs writes clip and note ids, or the short ids the fixtures use. */
const ID = /^[A-Za-z0-9][A-Za-z0-9-]{0,63}$/;

const KINDS = [
  [CLIP_LINK, 'clip'],
  [NOTE_LINK, 'note'],
] as const;

/**
 * The citation `href` names, or `null` when it is not one. The prefix in any case, as a model may
 * write it; then the id, and at most one `/` after it.
 */
export function parseCitationHref(href: string): Citation | null {
  const link = href.trim();
  for (const [prefix, kind] of KINDS) {
    if (link.slice(0, prefix.length).toLowerCase() !== prefix) continue;
    const rest = link.slice(prefix.length);
    const id = rest.endsWith('/') ? rest.slice(0, -1) : rest;
    return ID.test(id) ? { kind, id } : null;
  }
  return null;
}

/** A vault link's target is a note name with an optional `#heading` or `|alias`; nothing else. */
const WIKILINK = /\[\[([^[\]\n]{1,200})\]\]/g;

/** One piece of text: plain, or a `[[wikilink]]`. */
export type TextPiece = string | { readonly target: string; readonly label: string };

/**
 * `text` with its `[[Note#Heading]]` links split out. The label is what Obsidian shows: the
 * alias after `|` when there is one, else the target.
 */
export function splitWikilinks(text: string): TextPiece[] {
  if (!text.includes('[[')) return [text];
  const out: TextPiece[] = [];
  let at = 0;
  for (const match of text.matchAll(WIKILINK)) {
    const index = match.index ?? 0;
    if (index > at) out.push(text.slice(at, index));
    const inner = (match[1] ?? '').trim();
    const [target = '', alias] = inner.split('|');
    if (target.trim() === '') {
      out.push(match[0]);
    } else {
      out.push({ target: target.trim(), label: (alias ?? target).trim() });
    }
    at = index + match[0].length;
  }
  if (at < text.length) out.push(text.slice(at));
  return out;
}

/** The cite string a tool card or a chip carries, read back as a citation. */
export function citationOfCite(cite: string): Citation | null {
  const wikilink = /^\[\[([^[\]\n]{1,200})\]\]$/.exec(cite.trim());
  if (wikilink) return { kind: 'vault', target: (wikilink[1] ?? '').split('|')[0]?.trim() ?? '' };
  return parseCitationHref(cite);
}
