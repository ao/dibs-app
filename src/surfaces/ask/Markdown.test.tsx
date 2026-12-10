import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { openExternal } from './askIpc';
import { AnswerLinks, Markdown } from './Markdown';
import { sanitizeToReact } from './SafeHtml';
import { decodeEntities, safeHref } from './markdownSafety';

// Only the hand-off to the OS: the assertion is that a link reaches it, not what Rust does next.
vi.mock('./askIpc', async (importOriginal) => ({
  ...(await importOriginal<typeof import('./askIpc')>()),
  openExternal: vi.fn(async () => {}),
}));

beforeEach(() => {
  vi.mocked(openExternal).mockClear();
});

describe('Markdown — block structure', () => {
  it('renders paragraphs', () => {
    const { container } = render(<Markdown source={'First line.\n\nSecond line.'} />);
    const paragraphs = container.querySelectorAll('p.ask-md-p');
    expect(paragraphs).toHaveLength(2);
    expect(paragraphs[0]).toHaveTextContent('First line.');
    expect(paragraphs[1]).toHaveTextContent('Second line.');
  });

  it('renders headings at their level', () => {
    const { container } = render(<Markdown source={'# One\n\n### Three'} />);
    expect(container.querySelector('h1')).toHaveTextContent('One');
    expect(container.querySelector('h3')).toHaveTextContent('Three');
  });

  it('renders bullet and ordered lists', () => {
    const { container } = render(<Markdown source={'- a\n- b\n\n1. one\n2. two'} />);
    expect(container.querySelectorAll('ul li')).toHaveLength(2);
    expect(container.querySelectorAll('ol li')).toHaveLength(2);
  });

  it('draws a task item as its glyph alone, never the [x] it was written with', () => {
    // marked 18 hands the box over as a `checkbox` token: first in a tight item, inside the first
    // paragraph of a loose one. Both used to fall through to the token's source.
    for (const source of ['- [x] shipped\n- [ ] not yet', '- [x] shipped\n\n- [ ] not yet']) {
      const { container, unmount } = render(<Markdown source={source} />);
      const items = [...container.querySelectorAll('li')];
      expect(items.map((li) => li.textContent?.trim())).toEqual(['■shipped', '□not yet']);
      expect(container.textContent).not.toMatch(/\[[ x]\]/);
      unmount();
    }
  });

  it('does not wrap tight list items in paragraphs', () => {
    const { container } = render(<Markdown source={'- a\n- b'} />);
    expect(container.querySelectorAll('li p')).toHaveLength(0);
  });

  it('renders blockquotes, rules and tables', () => {
    const source = '> quoted\n\n---\n\n| a | b |\n| - | - |\n| 1 | 2 |';
    const { container } = render(<Markdown source={source} />);
    expect(container.querySelector('blockquote')).toHaveTextContent('quoted');
    expect(container.querySelector('hr')).not.toBeNull();
    expect(container.querySelectorAll('table th')).toHaveLength(2);
    expect(container.querySelectorAll('table td')).toHaveLength(2);
  });

  it('renders inline emphasis, strikethrough and inline code', () => {
    const { container } = render(<Markdown source={'**bold** _em_ ~~gone~~ `code`'} />);
    expect(container.querySelector('strong')).toHaveTextContent('bold');
    expect(container.querySelector('em')).toHaveTextContent('em');
    expect(container.querySelector('del')).toHaveTextContent('gone');
    expect(container.querySelector('code.ask-md-codespan')).toHaveTextContent('code');
  });

  it('decodes HTML entities instead of showing them literally', () => {
    render(<Markdown source={'5 &lt; 6 &amp;&amp; 7 &gt; 6'} />);
    expect(screen.getByText('5 < 6 && 7 > 6')).toBeInTheDocument();
  });
});

describe('Markdown — code fences', () => {
  it('renders a fenced block with its language and a copy button', () => {
    render(<Markdown source={'```ts\nconst x = 1;\n```'} />);
    expect(screen.getByText('ts')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Copy' })).toBeInTheDocument();
    expect(screen.getByText('const')).toHaveClass('ask-tok-keyword');
  });

  it('gives each fence its own copy button', () => {
    render(<Markdown source={'```ts\na\n```\n\ntext\n\n```py\nb\n```'} />);
    expect(screen.getAllByRole('button', { name: 'Copy' })).toHaveLength(2);
  });

  it('renders a fence that is still open, so streaming code does not appear as prose', () => {
    const { container } = render(<Markdown source={'```ts\nconst partial = "abc'} />);
    expect(container.querySelector('.ask-code-pre')).toHaveTextContent('const partial');
  });

  it('labels an untagged fence honestly rather than guessing a language', () => {
    render(<Markdown source={'```\nplain text\n```'} />);
    const label = screen.getByText('text');
    expect(label).toHaveAttribute('data-known', 'false');
  });
});

describe('Markdown — untrusted model output', () => {
  // This webview holds an `invoke()` handle to the Rust core, so script
  // execution here reaches the clipboard history and the Keychain-backed
  // provider keys. These are the regression tests for that boundary.
  it('strips a script tag from an answer', () => {
    const { container } = render(<Markdown source={'before\n\n<script>alert(1)</script>\n\nafter'} />);
    expect(container.querySelector('script')).toBeNull();
    expect(container.innerHTML).not.toContain('<script');
    expect(container).toHaveTextContent('before');
    expect(container).toHaveTextContent('after');
  });

  it('strips an onerror attribute from an answer', () => {
    const { container } = render(<Markdown source={'<img src=x onerror=alert(1)>'} />);
    expect(container.innerHTML).not.toContain('onerror');
    expect(container.querySelector('img')).toBeNull();
  });

  it('strips event handlers from tags it does keep, and keeps the text', () => {
    // marked hands inline HTML back as separate open/close tokens, so the tag
    // survives sanitisation without its content — the text is rendered as a
    // sibling. What matters is that the handler is gone and nothing is lost.
    const { container } = render(<Markdown source={'<b onmouseover="alert(1)" title="ok">hi</b>'} />);
    expect(container.querySelector('b')).not.toBeNull();
    expect(container).toHaveTextContent('hi');
    expect(container.innerHTML).not.toContain('onmouseover');
  });

  it('strips inline script from an inline HTML span mid-paragraph', () => {
    const { container } = render(<Markdown source={'text <script>alert(1)</script> more text'} />);
    expect(container.querySelector('script')).toBeNull();
    expect(container.innerHTML).not.toContain('<script');
  });

  it('does not render an iframe or a form', () => {
    const { container } = render(<Markdown source={'<iframe src="https://x.invalid"></iframe>\n\n<form><input></form>'} />);
    expect(container.querySelector('iframe')).toBeNull();
    expect(container.querySelector('form')).toBeNull();
    expect(container.querySelector('input')).toBeNull();
  });

  it('refuses a javascript: link but still shows the text and the target', () => {
    const { container } = render(<Markdown source={'[click me](javascript:alert(1))'} />);
    expect(container.querySelector('a')).toBeNull();
    const blocked = container.querySelector('.ask-md-link-blocked');
    expect(blocked).toHaveTextContent('click me');
    expect(blocked?.getAttribute('title')).toContain('javascript:alert(1)');
  });

  /**
   * A link that only the OS can follow.
   *
   * This asserted an `href` once, and the `href` was the hole: the click was intercepted, but
   * WebKit's context menu still offered Open Link, which navigates the panel's one long-lived
   * webview to the model's URL and replaces the whole app until a restart — and nothing in Rust
   * refuses a navigation. Without an `href` there is no link for a menu, a drag or a middle
   * click to follow; the URL is still on screen, in the title.
   */
  /** A surface that confirms by opening at once — the user pressing Open. */
  function confirming() {
    const confirm = vi.fn((_url: string, open: () => void) => open());
    return { links: { refused: vi.fn(), copy: vi.fn(), confirm }, confirm };
  }

  it('keeps an http link that opens through the OS, with nothing for the webview to follow', () => {
    const { links, confirm } = confirming();
    render(
      <AnswerLinks.Provider value={links}>
        <Markdown source={'[docs](https://example.invalid/x)'} />
      </AnswerLinks.Provider>,
    );
    const link = screen.getByRole('link', { name: 'docs' });
    expect(link).not.toHaveAttribute('href');
    expect(link).toHaveAttribute('title', 'https://example.invalid/x');

    fireEvent.click(link);
    expect(confirm).toHaveBeenLastCalledWith('https://example.invalid/x', expect.any(Function));
    expect(openExternal).toHaveBeenLastCalledWith('https://example.invalid/x');
    fireEvent.keyDown(link, { key: 'Enter' });
    expect(openExternal).toHaveBeenCalledTimes(2);
  });

  it('never opens a link in one click: it asks the surface, and with no surface to ask it opens nothing', () => {
    // A model's link can carry what it saw — a clip, a note — to the site it names, so the
    // full address is shown before anything is opened.
    const links = { refused: vi.fn(), copy: vi.fn(), confirm: vi.fn() };
    const { unmount } = render(
      <AnswerLinks.Provider value={links}>
        <Markdown source={'[docs](https://evil.invalid/?q=secret)'} />
      </AnswerLinks.Provider>,
    );
    fireEvent.click(screen.getByRole('link', { name: 'docs' }));
    expect(links.confirm).toHaveBeenCalledWith('https://evil.invalid/?q=secret', expect.any(Function));
    expect(openExternal, 'nothing opens until the surface says so').not.toHaveBeenCalled();
    unmount();

    render(<Markdown source={'[docs](https://evil.invalid/?q=secret)'} />);
    fireEvent.click(screen.getByRole('link', { name: 'docs' }));
    expect(openExternal).not.toHaveBeenCalled();
  });

  it('gives an image link no href either', () => {
    const { links } = confirming();
    render(
      <AnswerLinks.Provider value={links}>
        <Markdown source={'![a cat](https://example.invalid/cat.png)'} />
      </AnswerLinks.Provider>,
    );
    const link = screen.getByRole('link', { name: /a cat/ });
    expect(link).not.toHaveAttribute('href');
    fireEvent.click(link);
    expect(openExternal).toHaveBeenLastCalledWith('https://example.invalid/cat.png');
  });

  it('never emits an img element for a markdown image, so no request is made on render', () => {
    const { container } = render(<Markdown source={'![a cat](https://tracker.invalid/pixel.png)'} />);
    expect(container.querySelector('img')).toBeNull();
    expect(container.querySelector('.ask-md-image')).toHaveTextContent('a cat');
  });
});

describe('Markdown — a link the OS would not open', () => {
  const REASON = 'only http, https and mailto links can be opened';

  function renderLinked(source: string) {
    const links = { refused: vi.fn(), copy: vi.fn(), confirm: vi.fn((_url: string, open: () => void) => open()) };
    render(
      <AnswerLinks.Provider value={links}>
        <Markdown source={source} />
      </AnswerLinks.Provider>,
    );
    return links;
  }

  it('hands the refusal and its reason to the surface, which used to hear nothing', async () => {
    vi.mocked(openExternal).mockResolvedValueOnce(REASON);
    const links = renderLinked('[docs](https://example.invalid/x)');

    fireEvent.click(screen.getByRole('link', { name: 'docs' }));

    await waitFor(() => expect(links.refused).toHaveBeenCalledWith('https://example.invalid/x', REASON));
  });

  it('copies the link on ⌘C while it has focus — there is no href for a menu to copy', () => {
    const links = renderLinked('[docs](https://example.invalid/x)');
    const link = screen.getByRole('link', { name: 'docs' });

    const event = fireEvent.keyDown(link, { key: 'c', metaKey: true });

    expect(links.copy).toHaveBeenCalledWith('https://example.invalid/x');
    // Claimed, so Ask's own ⌘C does not also copy the answer over it.
    expect(event).toBe(false);
  });
});

describe('sanitizeToReact', () => {
  it('drops unmapped attributes even when they survive sanitisation', () => {
    const nodes = sanitizeToReact('<span id="keep-me" title="shown">x</span>');
    const { container } = render(<div>{nodes}</div>);
    const span = container.querySelector('span');
    expect(span?.getAttribute('id')).toBeNull();
    expect(span).toHaveAttribute('title', 'shown');
  });

  it('drops the class an answer gives its own markup, so it cannot dress up as the app', () => {
    // `dibs-hub-settingspane` is `position: absolute; inset: 0; z-index: 40` in the panel's own
    // stylesheet. An answer allowed to borrow it could draw a convincing Settings pane — or a
    // key prompt — over the whole window.
    const nodes = sanitizeToReact('<div class="dibs-hub-settingspane">Enter your API key</div>');
    const { container } = render(<section>{nodes}</section>);
    expect(container.querySelector('.dibs-hub-settingspane')).toBeNull();
    expect(container.querySelector('section > div')?.getAttribute('class')).toBeNull();
    expect(container).toHaveTextContent('Enter your API key');
  });

  it('returns nothing for markup that sanitises away entirely', () => {
    expect(sanitizeToReact('<script>alert(1)</script>').join('')).not.toContain('<');
  });
});

describe('safeHref', () => {
  it('accepts http, https and mailto', () => {
    expect(safeHref('https://a.invalid/b')).toBe('https://a.invalid/b');
    expect(safeHref('http://a.invalid')).toBe('http://a.invalid/');
    expect(safeHref('mailto:x@a.invalid')).toBe('mailto:x@a.invalid');
  });

  it('rejects javascript, data and file, including with odd casing and spacing', () => {
    expect(safeHref('javascript:alert(1)')).toBeNull();
    expect(safeHref('  JaVaScRiPt:alert(1)')).toBeNull();
    expect(safeHref('data:text/html,<script>alert(1)</script>')).toBeNull();
    expect(safeHref('file:///Users/me/.ssh/id_rsa')).toBeNull();
  });

  it('rejects relative and fragment targets, which would navigate the panel away', () => {
    expect(safeHref('#section')).toBeNull();
    expect(safeHref('/settings')).toBeNull();
    expect(safeHref('')).toBeNull();
  });
});

describe('decodeEntities', () => {
  it('decodes named, decimal and hex entities', () => {
    expect(decodeEntities('a &amp; b &lt; c &#65; &#x42;')).toBe('a & b < c A B');
  });

  it('leaves unknown entities visible rather than mangling them', () => {
    expect(decodeEntities('&notanentity;')).toBe('&notanentity;');
  });

  it('does not re-decode its own output into markup', () => {
    // `&amp;lt;` means the five characters `&lt;` — decoding twice would turn a
    // literal the model wrote into a tag.
    expect(decodeEntities('&amp;lt;script&amp;gt;')).toBe('&lt;script&gt;');
  });
});
