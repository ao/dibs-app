/**
 * Presentation helpers for clip rows and the preview pane.
 *
 * Pure and separately tested, because "what does this clip look like" is the
 * part of the surface a screenshot cannot check: a colour swatch that silently
 * fails to parse, or a byte count off by a factor of 1024, both look plausible.
 */
import type { Clip, ClipKind } from '@dibs/api';

/**
 * Control characters get a visible glyph instead of collapsing into
 * indistinguishable whitespace — Maccy's "show special symbols" (§7.3).
 * Without this, a row holding a newline and a row holding a space look
 * identical, which matters when you are picking between near-duplicate clips.
 */
export const CONTROL_GLYPHS: Record<string, string> = {
  '\n': '⏎',
  '\r': '⏎',
  '\t': '⇥',
};

/** Matches every character `CONTROL_GLYPHS` can render. */
export const CONTROL_CHARS = /[\n\r\t]/;

/** A compact, distinctive mark per kind. Text falls through to no glyph. */
export function kindGlyph(kind: ClipKind): string {
  switch (kind) {
    case 'url':
      return '↗';
    case 'image':
      return '▣';
    case 'file':
      return '⁂';
    case 'color':
      return '◧';
    case 'json':
      return '{}';
    case 'code':
      return '‹›';
    case 'email':
      return '@';
    case 'git-sha':
      return '⑂';
    case 'base64':
      return '⋯';
    case 'number':
      return '#';
    case 'rtf':
      return 'ℝ';
    case 'html':
      return '</>';
    case 'text':
      return '¶';
  }
}

export function kindLabel(kind: ClipKind): string {
  switch (kind) {
    case 'git-sha':
      return 'Git SHA';
    case 'json':
      return 'JSON';
    case 'url':
      return 'URL';
    case 'rtf':
      return 'Rich text';
    case 'html':
      return 'HTML';
    case 'base64':
      return 'Base64';
    default:
      return kind.charAt(0).toUpperCase() + kind.slice(1);
  }
}

/**
 * CSS colour forms we are willing to hand to the style attribute.
 *
 * An allowlist rather than "let the browser decide": the string is clipboard
 * content, i.e. arbitrary attacker-influenced text, and a swatch is not worth
 * widening what reaches CSS. Anything unrecognised renders as a plain row.
 */
const CSS_COLOR = new RegExp(
  [
    '^#(?:[0-9a-f]{3,4}|[0-9a-f]{6}|[0-9a-f]{8})$',
    '^rgba?\\(\\s*[-0-9.%]+[\\s,]+[-0-9.%]+[\\s,]+[-0-9.%]+\\s*(?:[,/]\\s*[0-9.%]+\\s*)?\\)$',
    '^hsla?\\(\\s*[-0-9.a-z]+[\\s,]+[-0-9.%]+[\\s,]+[-0-9.%]+\\s*(?:[,/]\\s*[0-9.%]+\\s*)?\\)$',
  ].join('|'),
  'i',
);

/** The clip's colour as a CSS value, or `null` if it is not one we trust. */
export function parseCssColor(text: string): string | null {
  const trimmed = text.trim();
  if (trimmed.length > 64) return null;
  return CSS_COLOR.test(trimmed) ? trimmed : null;
}

/** `/a/b/c.txt` → `{ dir: '/a/b/', base: 'c.txt' }`. */
export function splitPath(path: string): { dir: string; base: string } {
  const trimmed = path.trim();
  const cut = trimmed.lastIndexOf('/');
  if (cut === -1) return { dir: '', base: trimmed };
  return { dir: trimmed.slice(0, cut + 1), base: trimmed.slice(cut + 1) };
}

/**
 * Total stored bytes across a clip's flavors.
 *
 * `ClipFlavor.byteSize` is `bigint` in the generated contract (Rust `u64`) but
 * arrives from JSON as a number, so it is coerced rather than assumed.
 */
export function clipByteSize(clip: Clip): number {
  return clip.flavors.reduce((sum, f) => sum + Number(f.byteSize), 0);
}

/**
 * Whether `previewText` is less than the clip — what "Ask AI about this" has to say when it
 * hands the preview over as the question's subject.
 *
 * Rust caps the preview at `PREVIEW_TEXT_MAX_BYTES` (4 KiB, `contracts.rs`), and the webview
 * has nothing longer: a 50 KB log reaches Ask as its first 4 KiB. The verb used to send that
 * marked whole. Compared in UTF-8 bytes against the plain-text flavour, because that is what
 * the cap counts and what `byteSize` stores — a character count would call a whole clip of
 * accented text cut short. With no plain-text flavour the preview is a description of the clip
 * rather than its text, so it is partial whenever the clip holds more than it.
 */
export function previewIsPartial(clip: Clip): boolean {
  const previewBytes = new TextEncoder().encode(clip.previewText).length;
  const plain = clip.flavors.find((f) => f.uti === 'public.utf8-plain-text');
  return (plain ? Number(plain.byteSize) : clipByteSize(clip)) > previewBytes;
}

const UNITS = ['B', 'KB', 'MB', 'GB', 'TB'] as const;

/** Decimal units, matching how macOS reports file sizes. */
export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return '—';
  let value = bytes;
  let unit = 0;
  while (value >= 1000 && unit < UNITS.length - 1) {
    value /= 1000;
    unit += 1;
  }
  const rounded = unit === 0 ? Math.round(value) : Math.round(value * 10) / 10;
  return `${rounded} ${UNITS[unit]}`;
}

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

/**
 * Relative for anything recent, absolute once it stops being useful.
 *
 * A clipboard history is read by recency, so "3m ago" answers the question the
 * user actually has; a timestamp from last week does not.
 */
export function formatRelative(iso: string, now: number = Date.now()): string {
  const at = Date.parse(iso);
  if (Number.isNaN(at)) return '—';
  const delta = now - at;
  if (delta < MINUTE) return 'just now';
  if (delta < HOUR) return `${Math.floor(delta / MINUTE)}m ago`;
  if (delta < DAY) return `${Math.floor(delta / HOUR)}h ago`;
  if (delta < 7 * DAY) return `${Math.floor(delta / DAY)}d ago`;
  return new Date(at).toLocaleDateString(undefined, { month: 'short', day: 'numeric' });
}

/** Full precision, for the preview pane's metadata. */
export function formatAbsolute(iso: string): string {
  const at = Date.parse(iso);
  if (Number.isNaN(at)) return '—';
  return new Date(at).toLocaleString(undefined, {
    year: 'numeric',
    month: 'short',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
  });
}

/**
 * Up to two initials for the source-app chip.
 *
 * Real `NSImage` app icons need bytes the `ClipSource` contract does not carry
 * (`bundleId` and `appName` only), so `appearance.showApplicationIcons` renders
 * a monogram. It still answers the question the setting exists for — "which app
 * did this come from" — at a glance, and it swaps for a real icon the moment
 * the backend can supply one.
 */
export function appInitials(source: Clip['source']): string {
  const name = source.appName?.trim();
  if (name) {
    const words = name.split(/[\s.\-_]+/).filter((w) => w.length > 0);
    if (words.length >= 2) return (words[0]![0]! + words[1]![0]!).toUpperCase();
    if (words.length === 1) return words[0]!.slice(0, 2).toUpperCase();
  }
  const bundle = source.bundleId?.split('.').pop();
  return bundle ? bundle.slice(0, 2).toUpperCase() : '·';
}

/** `1512 × 982` when the clip carries dimensions, else `null`. */
export function imageDimensions(clip: Clip): string | null {
  const { width, height } = clip.meta as { width?: unknown; height?: unknown };
  if (typeof width !== 'number' || typeof height !== 'number') return null;
  return `${width} × ${height}`;
}

/**
 * `meta.thumbnail` when the store has one.
 *
 * A `data:image/` URL only. The value is a *store* field, but it lands in an
 * `<img src>`, so the prefix check is a guard rather than a formality: anything
 * else — `javascript:`, a remote `https://`, a bare path — is refused and the
 * row draws a placeholder instead. A clipboard manager whose thumbnails could
 * make network requests would leak which clips you looked at.
 */
export function thumbnailSrc(clip: Clip): string | null {
  const value = (clip.meta as { thumbnail?: unknown }).thumbnail;
  return typeof value === 'string' && value.startsWith('data:image/') ? value : null;
}

/**
 * The user's own name for this clip, or `null`.
 *
 * The point of the whole feature: a pinned API token has to read "Prod deploy
 * token", not 40 characters of base64. Stored in `meta.label` rather than in a
 * new `Clip` field because `Clip` is frozen (spec §5) and `meta` is the field
 * the contract explicitly designates as "deliberately loose"
 * (`contracts.rs`) — so naming needs no contract change and no migration.
 *
 * **Not** `pinAlias`. That is contractually a *single character* invoked with
 * ⌥<alias> (`contracts.rs`, spec §5), and `pinAliasLetter` matches exactly one
 * letter; a sentence in there would silently kill the ⌥-jump. The fallback
 * below exists only so a backend that does put a name there still renders
 * correctly instead of dropping it on the floor — anything longer than one
 * character cannot be an alias, so it can only have been meant as a name.
 */
export function clipLabel(clip: Clip): string | null {
  const value = (clip.meta as { label?: unknown }).label;
  if (typeof value === 'string' && value.trim() !== '') return value.trim();
  const alias = clip.pinAlias?.trim();
  return alias !== undefined && alias.length > 1 ? alias : null;
}

/**
 * Whether the user has marked this clip a secret.
 *
 * "there is still no feature to be able to set a named text clip to a secret or change it
 * back from a secret."
 *
 * Read from `meta` beside `label`, and for the same reason: `Clip` is a frozen §5 contract
 * and `meta` is the field it designates as loose. `store::clips::is_secret` is the Rust
 * half of this pair and the two must agree on the key.
 *
 * **The masking this drives is the second line of defence, not the first.** Rust already
 * replaced the row's `previewText` with the clip's *name* when it was marked, so the
 * secret is not in the text the renderer receives, not in what search filters on, and not
 * in the match spans the highlighter paints. This flag is what stops the UI drawing the
 * *name* twice and lets it say "hidden" instead — a renderer-only mask over a preview that
 * still held the token would have leaked through the highlighter.
 */
export function clipSecret(clip: Clip): boolean {
  return (clip.meta as { secret?: unknown }).secret === true;
}

/** A bundle id as capture matches one: trimmed, ASCII-case-insensitive. */
function bundleKey(id: string): string {
  return id.trim().toLowerCase();
}

/** The password managers' bundle ids, as `privacy_facts` names them (`passwordManagers.ts`). */
let passwordManagers: ReadonlySet<string> = new Set();

/** Tell the hub which apps are password managers: `privacy_facts`'s, read once by the hub. */
export function knowPasswordManagers(bundleIds: readonly string[]): void {
  passwordManagers = new Set(bundleIds.map(bundleKey).filter((id) => id !== ''));
}

/**
 * Whether Rust refuses to send `clip` to a model — `capture::secrecy::clip_is_uncertain`'s rule,
 * from what the row carries: copied from a password manager, marked concealed by its app
 * (`markedConcealed`), or made from such a clip (`derivedFromApps`, `derivedFromUncertain`). The
 * hub draws no Ask control on one (AGENTS.md §1.1), as it draws none on a hidden clip.
 */
export function clipUncertain(clip: Clip, managers: ReadonlySet<string> = passwordManagers): boolean {
  const meta = clip.meta as { markedConcealed?: unknown; derivedFromUncertain?: unknown; derivedFromApps?: unknown };
  if (meta.markedConcealed === true || meta.derivedFromUncertain === true) return true;
  const app = clip.source.bundleId;
  if (app !== null && managers.has(bundleKey(app))) return true;
  const from = Array.isArray(meta.derivedFromApps) ? meta.derivedFromApps : [];
  return from.some((id) => typeof id === 'string' && managers.has(bundleKey(id)));
}

/** Rust's refusal of one (`ipc::commands::UNCERTAIN_TO_AI`), word for word — true of a clip made from one too. */
export const UNCERTAIN_TO_AI =
  'This clip came from a password manager or was marked private by its app, or was made from such a clip, so it is never sent to an AI provider.';

/**
 * What a secret row shows where its contents would go.
 *
 * A fixed width rather than one bullet per character: the length of a password is
 * information, and a row of eighteen dots next to a row of six tells a shoulder-surfer
 * which one is worth watching you type.
 */
export const SECRET_MASK = '••••••••';

/** File paths for a `file` clip, from `meta.filePaths` or the preview text. */
export function filePaths(clip: Clip): string[] {
  const value = (clip.meta as { filePaths?: unknown }).filePaths;
  if (Array.isArray(value)) {
    const paths = value.filter((p): p is string => typeof p === 'string');
    if (paths.length > 0) return paths;
  }
  const text = clip.previewText.trim();
  return text === '' ? [] : text.split('\n');
}

export function pluralize(count: number, singular: string, plural = `${singular}s`): string {
  return `${count.toLocaleString()} ${count === 1 ? singular : plural}`;
}

/**
 * The footer's count: "N items", or "N items of M" when a search let through part
 * of the history.
 *
 * `shown` is what the panel holds, `total` the history's census (`useClips`'
 * `historyCount`), and `truncated` that the rows shown filled the page they were
 * asked for. The panel holds a page now (`useClips.PAGE`), so:
 *
 * - **No query: the history's count, not the page's.** The list pages in as it is
 *   scrolled; "200 items" over a history of 213,402 would say the history is the
 *   page.
 * - **A query that filled its page: "200+ items".** The store may hold more
 *   matches and counting them is the work paging exists to avoid, so the count is
 *   a floor and says so rather than passing a page off as the answer.
 */
export function countLabel(
  shown: number,
  total: number,
  filtered: boolean,
  truncated: boolean,
): string {
  if (!filtered) return pluralize(Math.max(shown, total), 'item');
  const count = truncated ? `${shown.toLocaleString()}+ items` : pluralize(shown, 'item');
  return shown < total ? `${count} of ${total.toLocaleString()}` : count;
}

/**
 * `aria-setsize` for the history: how many rows the whole set has, which a paged
 * list knows only sometimes.
 *
 * Unfiltered, the census; a page that filled while searching, `-1`, ARIA's "the
 * total is unknown" — the same fact `countLabel`'s "+" states in pixels. Otherwise
 * the rows loaded, which are then all there is.
 */
export function listSetSize(
  loaded: number,
  total: number,
  filtered: boolean,
  truncated: boolean,
): number {
  if (!truncated) return loaded;
  if (!filtered) return Math.max(loaded, total);
  return -1;
}
