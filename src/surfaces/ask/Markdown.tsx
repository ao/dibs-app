import { lexer, type Token, type Tokens } from 'marked';
import {
  createContext,
  Fragment,
  memo,
  useContext,
  useMemo,
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
} from 'react';
import { CodeBlock } from './CodeBlock';
import { ErrorBoundary } from '../../ui/ErrorBoundary';
import { SafeHtml } from './SafeHtml';
import { decodeEntities, safeHref } from './markdownSafety';
import { openExternal } from './askIpc';
import { parseCitationHref, splitWikilinks, type Citation } from './citations';

/**
 * Markdown rendering for streamed answers.
 *
 * Built on marked's **lexer** rather than its parser: the parser produces an
 * HTML string, and a string is the wrong intermediate here for two reasons. It
 * would have to be injected as HTML (see `SafeHtml.tsx` for why that is the path
 * this surface refuses to take), and it would leave no seam to swap a fenced
 * block for a real `<CodeBlock>` component with its own copy button — the
 * alternative being to post-process the DOM, which is worse in every way.
 *
 * Walking the token tree into React elements gives both, and makes the one place
 * raw HTML *can* appear — an `html` token — explicit and singular.
 *
 * Re-lexed on every delta while streaming. That is affordable because the lexer
 * is linear over a few kilobytes and `memo` keeps finished messages from
 * re-parsing at all; a partial parse is also what makes a half-written code fence
 * render as code instead of as prose that suddenly becomes code.
 */

export interface MarkdownProps {
  source: string;
}

/**
 * What the surface does with a link in an answer beyond opening it.
 *
 * A link the OS refused — `open_url`'s scheme allowlist, or Launch Services failing — did
 * nothing on screen at all, and the URL could not be taken anywhere else: the element has no
 * `href` (see `OsLink`), so there is no Copy Link in a menu either. Now a refusal comes here
 * with its reason, for the surface to say, and ⌘C on a focused link copies it — the keyboard
 * route to the "Copy link" the surface offers. Without a provider a refusal is only logged.
 */
export interface AnswerLinkHandlers {
  readonly refused: (url: string, reason: string) => void;
  readonly copy: (url: string) => void;
  /**
   * Show `url` whole and call `open` only if the user chooses to — never a one-click open. A
   * model's link can carry what it saw to the site it names (`LinkConfirm`). Without it a link
   * is drawn and opens nothing.
   */
  readonly confirm?: (url: string, open: () => void) => void;
  /**
   * A citation was chosen — a clip, a Dibs note or a vault note the answer used
   * (`citations.ts`). Without it a citation is drawn but does nothing.
   */
  readonly cite?: (citation: Citation) => void;
}

export const AnswerLinks = createContext<AnswerLinkHandlers | null>(null);

export const Markdown = memo(function Markdown({ source }: MarkdownProps) {
  const tokens = useMemo(() => lexer(source), [source]);
  return <div className="ask-md">{renderBlocks(tokens, 'b')}</div>;
});

function renderBlocks(tokens: Token[], path: string): ReactNode[] {
  return tokens.map((token, i) => renderBlock(token, `${path}.${i}`));
}

function renderBlock(token: Token, key: string): ReactNode {
  switch (token.type) {
    case 'space':
    case 'def':
      return null;

    case 'heading':
      return renderHeading(token as Tokens.Heading, key);

    case 'paragraph':
      return (
        <p key={key} className="ask-md-p">
          {renderInline((token as Tokens.Paragraph).tokens, key)}
        </p>
      );

    case 'text': {
      const text = token as Tokens.Text;
      return (
        <p key={key} className="ask-md-p">
          {text.tokens ? renderInline(text.tokens, key) : decodeEntities(text.text)}
        </p>
      );
    }

    case 'code': {
      const code = token as Tokens.Code;
      return <CodeBlock key={key} code={code.text} {...(code.lang ? { lang: code.lang } : {})} />;
    }

    case 'blockquote':
      return (
        <blockquote key={key} className="ask-md-quote">
          {renderBlocks((token as Tokens.Blockquote).tokens, key)}
        </blockquote>
      );

    case 'list':
      return renderList(token as Tokens.List, key);

    case 'hr':
      return <hr key={key} className="ask-md-hr" />;

    case 'table':
      return renderTable(token as Tokens.Table, key);

    case 'html':
      return <SafeHtml key={key} html={(token as Tokens.HTML).text} block />;

    // A task item's box. marked 18 hands it over as a token of its own — first in a tight
    // item's tokens, first in a loose item's paragraph — and `renderList` already draws the
    // item's ■/□, so the token draws nothing. Left to the default it showed its source, `[x] `,
    // beside the glyph.
    case 'checkbox':
      return null;

    default:
      // An extension token, or a marked version that grew a type. Showing the
      // source beats dropping content the model meant the user to read.
      return (
        <p key={key} className="ask-md-p">
          {token.raw}
        </p>
      );
  }
}

function renderHeading(token: Tokens.Heading, key: string): ReactNode {
  const children = renderInline(token.tokens, key);
  const cls = 'ask-md-h';
  switch (Math.min(Math.max(token.depth, 1), 6)) {
    case 1:
      return <h1 key={key} className={cls}>{children}</h1>;
    case 2:
      return <h2 key={key} className={cls}>{children}</h2>;
    case 3:
      return <h3 key={key} className={cls}>{children}</h3>;
    case 4:
      return <h4 key={key} className={cls}>{children}</h4>;
    case 5:
      return <h5 key={key} className={cls}>{children}</h5>;
    default:
      return <h6 key={key} className={cls}>{children}</h6>;
  }
}

function renderList(token: Tokens.List, key: string): ReactNode {
  const items = token.items.map((item, i) => {
    const itemKey = `${key}.${i}`;
    return (
      <li key={itemKey} className="ask-md-li">
        {item.task && (
          <span className="ask-md-task" role="img" aria-label={item.checked ? 'done' : 'not done'}>
            {item.checked ? '■' : '□'}
          </span>
        )}
        {token.loose ? renderBlocks(item.tokens, itemKey) : renderTight(item.tokens, itemKey)}
      </li>
    );
  });

  // `start` is `''` for unordered lists and for ordered lists beginning at 1.
  return token.ordered ? (
    <ol key={key} className="ask-md-ol" {...(typeof token.start === 'number' ? { start: token.start } : {})}>
      {items}
    </ol>
  ) : (
    <ul key={key} className="ask-md-ul">
      {items}
    </ul>
  );
}

/**
 * A tight list item's content, without the `<p>` a block render would add.
 *
 * Tight and loose lists are a real typographic distinction in markdown, and
 * wrapping every tight item in a paragraph is what makes rendered chat answers
 * look airy and wrong.
 */
function renderTight(tokens: Token[], path: string): ReactNode[] {
  return tokens.map((token, i) => {
    const key = `${path}.t${i}`;
    if (token.type === 'text') {
      const text = token as Tokens.Text;
      return (
        <Fragment key={key}>
          {text.tokens ? renderInline(text.tokens, key) : decodeEntities(text.text)}
        </Fragment>
      );
    }
    return renderBlock(token, key);
  });
}

function renderTable(token: Tokens.Table, key: string): ReactNode {
  return (
    <table key={key} className="ask-md-table">
      <thead>
        <tr>
          {token.header.map((cell, i) => (
            <th key={`${key}.h${i}`} style={cell.align ? { textAlign: cell.align } : undefined}>
              {renderInline(cell.tokens, `${key}.h${i}`)}
            </th>
          ))}
        </tr>
      </thead>
      <tbody>
        {token.rows.map((row, r) => (
          <tr key={`${key}.r${r}`}>
            {row.map((cell, c) => (
              <td key={`${key}.r${r}.${c}`} style={cell.align ? { textAlign: cell.align } : undefined}>
                {renderInline(cell.tokens, `${key}.r${r}.${c}`)}
              </td>
            ))}
          </tr>
        ))}
      </tbody>
    </table>
  );
}

function renderInline(tokens: Token[] | undefined, path: string): ReactNode[] {
  if (!tokens) return [];
  return tokens.map((token, i) => {
    const key = `${path}.i${i}`;
    switch (token.type) {
      case 'text': {
        const text = token as Tokens.Text;
        return text.tokens ? (
          <Fragment key={key}>{renderInline(text.tokens, key)}</Fragment>
        ) : (
          <Fragment key={key}>{renderText(decodeEntities(text.text), key)}</Fragment>
        );
      }

      case 'escape':
        return <Fragment key={key}>{decodeEntities((token as Tokens.Escape).text)}</Fragment>;

      case 'strong':
        return <strong key={key}>{renderInline((token as Tokens.Strong).tokens, key)}</strong>;

      case 'em':
        return <em key={key}>{renderInline((token as Tokens.Em).tokens, key)}</em>;

      case 'del':
        return <del key={key}>{renderInline((token as Tokens.Del).tokens, key)}</del>;

      case 'codespan':
        return (
          <code key={key} className="ask-md-codespan">
            {decodeEntities((token as Tokens.Codespan).text)}
          </code>
        );

      case 'br':
        return <br key={key} />;

      case 'link':
        return renderLink(token as Tokens.Link, key);

      case 'image':
        return renderImage(token as Tokens.Image, key);

      /**
       * Inline raw HTML. marked emits the opening and closing tags as separate
       * tokens with the text between them as a third, so a sanitised `<b>` keeps
       * its tag but not its children — the emphasis is lost while the words
       * survive. Left as-is deliberately: pairing the tokens up would mean
       * re-assembling and re-parsing a string of model-authored HTML, which is
       * the one thing this renderer exists to avoid, in exchange for bolding in
       * the rare answer that writes `<b>` instead of `**`.
       */
      case 'html':
        // Model-written markup is the most likely thing in an answer to trip the renderer;
        // if it does, its text is shown as text and the rest of the answer is still drawn.
        return (
          <ErrorBoundary
            key={key}
            name="an answer's HTML"
            fallback={() => <code className="ask-md-codespan">{(token as Tokens.HTML).text}</code>}
          >
            <SafeHtml html={(token as Tokens.HTML).text} />
          </ErrorBoundary>
        );

      // A loose task item's box, inside its first paragraph (see `renderBlock`'s case).
      case 'checkbox':
        return null;

      default:
        return <Fragment key={key}>{token.raw}</Fragment>;
    }
  });
}

/**
 * A link only the OS can follow: a link to assistive technology and to the keyboard, and
 * **no `href`**.
 *
 * The panel must never navigate — it is one long-lived webview, and a model's URL loaded into it
 * replaces the whole app until a restart (see `openExternal`). A click was always intercepted,
 * but the element carried the `href` anyway, so WebKit's context menu offered Open Link, and a
 * middle click or a drag could follow it too — and nothing in Rust refuses a navigation. With no
 * `href` there is no link for any of them to follow; the URL stays visible in the title.
 */
function OsLink({
  href,
  className,
  title,
  children,
}: {
  readonly href: string;
  readonly className: string;
  readonly title: string;
  readonly children: ReactNode;
}) {
  const links = useContext(AnswerLinks);
  const open = () => {
    const go = () => {
      void openExternal(href).then((reason) => {
        if (typeof reason !== 'string') return;
        if (links) links.refused(href, reason);
        else console.debug('open_url refused', reason);
      });
    };
    if (links?.confirm) links.confirm(href, go);
    else console.debug('link not opened: nothing here to confirm it');
  };
  return (
    <a
      className={className}
      title={title}
      role="link"
      tabIndex={0}
      onClick={(e: MouseEvent) => {
        e.preventDefault();
        open();
      }}
      onKeyDown={(e: KeyboardEvent) => {
        if (e.key === 'Enter') {
          e.preventDefault();
          open();
          return;
        }
        // ⌘C copies the link, not the answer — unless text is selected, which is the user
        // copying that (the same rule as Ask's own ⌘C).
        const copyChord = (e.metaKey || e.ctrlKey) && !e.shiftKey && e.key.toLowerCase() === 'c';
        if (!links || !copyChord) return;
        if ((window.getSelection()?.toString() ?? '').trim() !== '') return;
        e.preventDefault();
        links.copy(href);
      }}
    >
      {children}
    </a>
  );
}

/** Text, with any `[[Note#Heading]]` vault link in it drawn as a citation. */
function renderText(text: string, key: string): ReactNode {
  const pieces = splitWikilinks(text);
  if (pieces.length === 1 && typeof pieces[0] === 'string') return pieces[0];
  return pieces.map((piece, i) =>
    typeof piece === 'string' ? (
      <Fragment key={`${key}.t${i}`}>{piece}</Fragment>
    ) : (
      <CitationLink key={`${key}.t${i}`} citation={{ kind: 'vault', target: piece.target }} title={`[[${piece.target}]]`}>
        {piece.label}
      </CitationLink>
    ),
  );
}

/**
 * Something from the user's own library that the answer used — a clip, a note — drawn as a chip
 * and opened in Dibs rather than by the OS. Keyboard-reachable like `OsLink`, and with no
 * `href` for the same reason.
 */
function CitationLink({
  citation,
  title,
  children,
}: {
  readonly citation: Citation;
  readonly title: string;
  readonly children: ReactNode;
}) {
  const links = useContext(AnswerLinks);
  const open = () => links?.cite?.(citation);
  return (
    <a
      className="ask-md-cite"
      data-cite={citation.kind}
      title={title}
      role="link"
      tabIndex={0}
      onClick={(e: MouseEvent) => {
        e.preventDefault();
        open();
      }}
      onKeyDown={(e: KeyboardEvent) => {
        if (e.key === 'Enter') {
          e.preventDefault();
          open();
        }
      }}
    >
      {children}
    </a>
  );
}

function renderLink(token: Tokens.Link, key: string): ReactNode {
  const citation = parseCitationHref(token.href);
  if (citation) {
    const what = citation.kind === 'clip' ? 'Open this clip in Dibs' : 'Open this note in Dibs';
    return (
      <CitationLink key={key} citation={citation} title={what}>
        {renderInline(token.tokens, key)}
      </CitationLink>
    );
  }
  const href = safeHref(token.href);
  const children = renderInline(token.tokens, key);
  if (!href) {
    // Not a link, but still the text the model wrote — with the rejected target
    // visible, so a `javascript:` payload is exposed rather than silently eaten.
    return (
      <span key={key} className="ask-md-link-blocked" title={`Link not opened: ${token.href}`}>
        {children}
      </span>
    );
  }
  return (
    <OsLink key={key} className="ask-md-link" title={href} href={href}>
      {children}
    </OsLink>
  );
}

/**
 * An image reference in an answer, rendered as a labelled link rather than an
 * `<img>`.
 *
 * A model can put any URL in an image, and an `<img src>` fetches it on render.
 * That is an outbound request nobody asked for, from a surface whose whole point
 * is that context is explicit (spec §8.4) — and it would fire even for an
 * answer the user immediately dismissed. So the URL is shown and left for the
 * user to open.
 */
function renderImage(token: Tokens.Image, key: string): ReactNode {
  const href = safeHref(token.href);
  const label = token.text || token.title || 'image';
  if (!href) {
    return (
      <span key={key} className="ask-md-image">
        {`□ ${label}`}
      </span>
    );
  }
  return (
    <OsLink key={key} className="ask-md-image" title={`Image, not loaded: ${href}`} href={href}>
      {`□ ${label}`}
    </OsLink>
  );
}
