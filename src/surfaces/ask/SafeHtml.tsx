import DOMPurify from 'dompurify';
import { createElement, useMemo, type ReactElement, type ReactNode } from 'react';

/**
 * Raw HTML embedded in a model's answer, rendered without ever handing a string
 * to the DOM parser twice.
 *
 * ## Why this is not `dangerouslySetInnerHTML`
 *
 * Markdown permits raw HTML, so `<script>` and `<img onerror=…>` can arrive
 * inside an answer. This webview can call `invoke()`, so script execution here
 * is an XSS-to-native-privilege path straight at the clipboard history and the
 * provider keys. DOMPurify closes that, and DOMPurify output *is* safe to inject
 * — but `RETURN_DOM_FRAGMENT` lets us go one better and walk the sanitised nodes
 * into React elements, so no `innerHTML` assignment exists in this surface at
 * all and there is nothing for a future edit to accidentally un-sanitise.
 *
 * ## Two gates, deliberately
 *
 * 1. DOMPurify strips scripts, event handlers, and every tag that can issue a
 *    network request or accept input.
 * 2. `ATTRIBUTES` re-derives the props independently: an attribute that is not
 *    in that map never reaches React, whatever DOMPurify decided to keep.
 *
 * Two gates because the failure mode is silent. A regression in the config would
 * be invisible in review, and the second gate turns it into a rendering
 * difference instead of a vulnerability.
 */

/**
 * Everything that can fetch, execute, style, or accept input is forbidden — not
 * merely escaped.
 *
 * `img` is on the list for privacy rather than XSS: an answer containing
 * `<img src="https://tracker/…">` would make an outbound request the moment it
 * rendered, which is precisely the implicit egress spec §8.4 forbids.
 */
const SANITIZE_CONFIG = {
  USE_PROFILES: { html: true },
  FORBID_TAGS: [
    'script',
    'style',
    'iframe',
    'frame',
    'object',
    'embed',
    'applet',
    'form',
    'input',
    'button',
    'select',
    'option',
    'textarea',
    'img',
    'picture',
    'source',
    'video',
    'audio',
    'track',
    'link',
    'meta',
    'base',
    'noscript',
    'template',
    'slot',
  ],
  FORBID_ATTR: [
    'style',
    // The answer's markup must not borrow the app's own classes — see `ATTRIBUTES`.
    'class',
    'src',
    'srcset',
    'href',
    'action',
    'formaction',
    'background',
    'poster',
    'ping',
    'target',
  ],
  ALLOW_DATA_ATTR: false,
  ALLOW_ARIA_ATTR: false,
  ALLOW_UNKNOWN_PROTOCOLS: false,
};

/**
 * DOM attribute → React prop. Anything absent here is dropped.
 *
 * **Not `class`.** It was here, and it let an answer dress its markup in the panel's own
 * stylesheet: `<div class="dibs-hub-settingspane">` is `position: absolute; inset: 0; z-index: 40` —
 * a convincing Settings pane, or a key prompt, drawn over the whole window by whatever a model
 * (or a page it was asked about) wrote. Nothing in `ask.css` styles a class an answer could
 * name, so dropping it costs no formatting.
 */
const ATTRIBUTES: Record<string, string> = {
  title: 'title',
  dir: 'dir',
  lang: 'lang',
  colspan: 'colSpan',
  rowspan: 'rowSpan',
  start: 'start',
};

const VOID_TAGS = new Set(['br', 'hr', 'wbr', 'col']);

/**
 * `createElement` typed for a runtime tag name. React's own overloads take a
 * literal union, and the tag here comes from a sanitised DOM node, so the cast
 * is confined to this one alias rather than sprinkled at each call.
 */
const createTag = createElement as (tag: string, props?: unknown, ...children: ReactNode[]) => ReactElement;

function nodesToReact(nodes: ArrayLike<ChildNode>, path: string): ReactNode[] {
  const out: ReactNode[] = [];
  Array.from(nodes).forEach((node, i) => {
    if (node.nodeType === Node.TEXT_NODE) {
      if (node.nodeValue) out.push(node.nodeValue);
      return;
    }
    // Comments, processing instructions and anything else carry no display
    // value and are dropped rather than stringified.
    if (node.nodeType !== Node.ELEMENT_NODE) return;

    const element = node as Element;
    const tag = element.tagName.toLowerCase();
    const key = `${path}.${i}`;
    const props: Record<string, unknown> = { key };
    for (const attr of Array.from(element.attributes)) {
      const prop = ATTRIBUTES[attr.name.toLowerCase()];
      if (prop) props[prop] = attr.value;
    }

    if (VOID_TAGS.has(tag)) {
      out.push(createTag(tag, props));
      return;
    }
    out.push(createTag(tag, props, ...nodesToReact(element.childNodes, key)));
  });
  return out;
}

/** Sanitise `html` and convert it to React nodes. Exported for its test. */
export function sanitizeToReact(html: string): ReactNode[] {
  const fragment = DOMPurify.sanitize(html, { ...SANITIZE_CONFIG, RETURN_DOM_FRAGMENT: true });
  return nodesToReact(fragment.childNodes, 'h');
}

/** Elements whose end reads as a line break when their text is taken out as plain text. */
const LINE_TAGS = new Set(['p', 'div', 'li', 'tr', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'blockquote', 'pre', 'table']);

function textOf(nodes: ArrayLike<ChildNode>): string {
  let out = '';
  for (const node of Array.from(nodes)) {
    if (node.nodeType === Node.TEXT_NODE) {
      out += node.nodeValue ?? '';
      continue;
    }
    // Comments and the rest are dropped here exactly as `nodesToReact` drops them.
    if (node.nodeType !== Node.ELEMENT_NODE) continue;
    const tag = (node as Element).tagName.toLowerCase();
    if (tag === 'br') {
      out += '\n';
      continue;
    }
    out += textOf(node.childNodes);
    if (LINE_TAGS.has(tag)) out += '\n';
  }
  return out;
}

/**
 * The text `SafeHtml` draws for `html`, as plain text: what survives the same sanitising, with
 * comments, forbidden tags and all markup gone. For pasting an answer as it was shown.
 */
export function sanitizedText(html: string): string {
  const fragment = DOMPurify.sanitize(html, { ...SANITIZE_CONFIG, RETURN_DOM_FRAGMENT: true });
  return textOf(fragment.childNodes);
}

export interface SafeHtmlProps {
  html: string;
  /** Block-level HTML gets a div; inline HTML inside a paragraph gets a span. */
  block?: boolean;
}

export function SafeHtml({ html, block = false }: SafeHtmlProps) {
  const children = useMemo(() => sanitizeToReact(html), [html]);
  if (children.length === 0) return null;
  return block ? (
    <div className="ask-md-html">{children}</div>
  ) : (
    <span className="ask-md-html">{children}</span>
  );
}
