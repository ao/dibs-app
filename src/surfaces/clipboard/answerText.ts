/**
 * An answer as plain text, the way the card drew it — what ↵ pastes and ⌘C copies.
 *
 * ## Why not the model's source
 *
 * The card renders Markdown (`ask/Markdown`), and the source holds things the user never saw: an
 * HTML comment, tags `SafeHtml` drops, a reference-link definition at the bottom. Pasting the
 * source would put text into the user's document that was never on screen, which is the one
 * thing a paste-what-you-read key must not do. So the same tokens are walked again, with the same
 * rules, into text instead of elements.
 *
 * ## Links: `text (url)`
 *
 * The card shows a link's text and keeps its target in the tooltip. Pasting only the text would
 * silently drop where it points — "the docs" with nowhere to go — so a link is pasted as
 * `text (url)`, or as the URL alone when that is its text. A link the card refused to make (an
 * unsafe or relative target) is pasted as its text, which is all the card showed. An image is
 * drawn as a labelled link, never loaded, and is pasted the same way: `label (url)`.
 */
import { lexer, type Token, type Tokens } from 'marked';
import { decodeEntities, safeHref } from '../ask/markdownSafety';
import { sanitizedText } from '../ask/SafeHtml';

export function pasteableAnswer(source: string): string {
  return blocks(lexer(source))
    .join('\n\n')
    .replace(/[ \t]+\n/g, '\n')
    .replace(/\n{3,}/g, '\n\n')
    .trim();
}

function blocks(tokens: Token[]): string[] {
  return tokens.map(block).filter((text) => text.trim() !== '');
}

function block(token: Token): string {
  switch (token.type) {
    // A task item's box: the card draws its own glyph for it (`■` / `□`, below), not the token.
    case 'checkbox':
    case 'space':
    // A reference definition is drawn as nothing, so it is pasted as nothing.
    case 'def':
      return '';
    case 'heading':
      return inline((token as Tokens.Heading).tokens);
    case 'paragraph':
      return inline((token as Tokens.Paragraph).tokens);
    case 'text': {
      const text = token as Tokens.Text;
      return text.tokens ? inline(text.tokens) : decodeEntities(text.text);
    }
    case 'code':
      return (token as Tokens.Code).text;
    case 'blockquote':
      return blocks((token as Tokens.Blockquote).tokens).join('\n\n');
    case 'list':
      return list(token as Tokens.List);
    case 'hr':
      return '---';
    case 'table': {
      const table = token as Tokens.Table;
      const row = (cells: Tokens.TableCell[]) => cells.map((cell) => inline(cell.tokens)).join('\t');
      return [row(table.header), ...table.rows.map(row)].join('\n');
    }
    case 'html':
      return sanitizedText((token as Tokens.HTML).text).trim();
    default:
      // What the card shows for a token it does not know: its source.
      return token.raw;
  }
}

function list(token: Tokens.List): string {
  const first = typeof token.start === 'number' ? token.start : 1;
  return token.items
    .map((item, i) => {
      const marker = token.ordered ? `${first + i}. ` : '- ';
      // The card's own task glyphs, so the paste says what the card said.
      const task = item.task ? (item.checked ? '■ ' : '□ ') : '';
      const body = blocks(item.tokens).join('\n');
      return marker + task + body.replace(/\n/g, '\n  ');
    })
    .join('\n');
}

function inline(tokens: Token[] | undefined): string {
  if (!tokens) return '';
  return tokens
    .map((token) => {
      switch (token.type) {
        case 'text': {
          const text = token as Tokens.Text;
          return text.tokens ? inline(text.tokens) : decodeEntities(text.text);
        }
        case 'escape':
          return decodeEntities((token as Tokens.Escape).text);
        case 'strong':
        case 'em':
        case 'del':
          return inline((token as Tokens.Strong).tokens);
        case 'codespan':
          return decodeEntities((token as Tokens.Codespan).text);
        case 'br':
          return '\n';
        case 'link': {
          const link = token as Tokens.Link;
          const text = inline(link.tokens);
          const href = safeHref(link.href);
          if (href === null || text === '') return text || (href ?? '');
          return text === href || text === link.href ? text : `${text} (${href})`;
        }
        case 'image': {
          const image = token as Tokens.Image;
          const label = image.text || image.title || 'image';
          const href = safeHref(image.href);
          return href === null ? label : `${label} (${href})`;
        }
        case 'html':
          return sanitizedText((token as Tokens.HTML).text);
        // A loose task item's box, inside its first paragraph: the list's own glyph says it.
        case 'checkbox':
          return '';
        default:
          return token.raw;
      }
    })
    .join('');
}
