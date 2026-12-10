/**
 * The two places a model's answer can turn into something other than text.
 *
 * Model output is untrusted input. It is rendered inside a webview that holds
 * an `invoke()` handle to the Rust core, so a prompt-injected answer that
 * executes script does not just deface a page — it reaches the process that owns
 * the clipboard history and the Keychain-backed provider keys. That makes this
 * file a security boundary, not a formatting detail.
 *
 * Everything here is pure so it can be tested directly, without a DOM.
 */

/**
 * Schemes a link in an answer may use.
 *
 * `javascript:` and `data:` are the obvious exclusions. `file:` is excluded too:
 * a model that emits `file:///Users/you/.ssh/id_rsa` should not get a
 * one-click affordance for it.
 */
const SAFE_SCHEMES = new Set(['http:', 'https:', 'mailto:']);

/**
 * Normalise a link target, or return null when it must not be a link.
 *
 * Relative and fragment URLs return null as well as unsafe schemes: this panel
 * is one long-lived webview created at startup (spec §8.1), so any in-document
 * navigation would replace the surface with a 404 and cost a restart.
 */
export function safeHref(href: string): string | null {
  const trimmed = href.trim();
  if (!trimmed || trimmed.startsWith('#')) return null;
  try {
    const url = new URL(trimmed);
    return SAFE_SCHEMES.has(url.protocol) ? url.href : null;
  } catch {
    // Relative, or not a URL at all.
    return null;
  }
}

const NAMED_ENTITIES: Record<string, string> = {
  amp: '&',
  lt: '<',
  gt: '>',
  quot: '"',
  apos: "'",
  nbsp: ' ',
  hellip: '…',
  mdash: '—',
  ndash: '–',
  copy: '©',
  reg: '®',
  trade: '™',
};

function fromCodePoint(value: number): string | null {
  if (!Number.isFinite(value) || value <= 0 || value > 0x10ffff) return null;
  // Lone surrogates are not text; leaving the entity visible is the honest
  // outcome for a model that emitted one.
  if (value >= 0xd800 && value <= 0xdfff) return null;
  try {
    return String.fromCodePoint(value);
  } catch {
    return null;
  }
}

/**
 * Turn HTML entities into the characters they name.
 *
 * Needed because marked's lexer hands back `text` with entities intact — its own
 * renderer writes them straight into an HTML string, where the browser decodes
 * them. We render React text nodes instead, so `&amp;` would otherwise be
 * *displayed* as `&amp;`.
 *
 * Decoding to a text node is safe by construction: the result is never parsed as
 * HTML, so `&lt;script&gt;` becomes the five visible characters `<scri…` and not
 * an element. This is the one direction that unescaping is safe in, and it is
 * why the function lives next to `safeHref` with this comment attached.
 */
export function decodeEntities(text: string): string {
  if (!text.includes('&')) return text;
  return text.replace(/&(#[xX][0-9a-fA-F]+|#[0-9]+|[a-zA-Z][a-zA-Z0-9]*);/g, (match, body: string) => {
    if (body.startsWith('#x') || body.startsWith('#X')) {
      return fromCodePoint(Number.parseInt(body.slice(2), 16)) ?? match;
    }
    if (body.startsWith('#')) {
      return fromCodePoint(Number.parseInt(body.slice(1), 10)) ?? match;
    }
    return NAMED_ENTITIES[body.toLowerCase()] ?? match;
  });
}
