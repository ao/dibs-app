import { describe, expect, it } from 'vitest';
import type { Clip } from '@dibs/api';
import {
  appInitials,
  clipByteSize,
  clipLabel,
  clipUncertain,
  knowPasswordManagers,
  countLabel,
  filePaths,
  formatBytes,
  formatRelative,
  imageDimensions,
  kindGlyph,
  kindLabel,
  listSetSize,
  parseCssColor,
  pluralize,
  splitPath,
  thumbnailSrc,
} from './format';
import { makeClip } from './testing';

describe('parseCssColor', () => {
  // Every form the fixture generator emits, because a colour swatch that
  // silently fails to parse looks exactly like a text clip.
  it('accepts the hex, rgb and hsl forms clips actually contain', () => {
    for (const value of ['#1E40AF', '#f43f5e', '#abc', '#aabbccdd', 'rgb(34 197 94)', 'rgba(1,2,3,0.5)', 'hsl(258 90% 66%)']) {
      expect(parseCssColor(value)).toBe(value);
    }
  });

  it('trims surrounding whitespace', () => {
    expect(parseCssColor('  #fff  ')).toBe('#fff');
  });

  // The string is clipboard content, so it is arbitrary attacker-influenced
  // text on its way to a style attribute. Allowlist, not denylist.
  it('rejects anything outside the allowlist', () => {
    for (const value of [
      'red; background-image: url(http://x)',
      'url(javascript:alert(1))',
      'var(--dibs-accent)',
      'not a colour',
      `#${'a'.repeat(200)}`,
      '',
    ]) {
      expect(parseCssColor(value)).toBeNull();
    }
  });
});

describe('formatBytes', () => {
  it('uses decimal units, as macOS does', () => {
    expect(formatBytes(0)).toBe('0 B');
    expect(formatBytes(999)).toBe('999 B');
    expect(formatBytes(1000)).toBe('1 KB');
    expect(formatBytes(8192)).toBe('8.2 KB');
    expect(formatBytes(2_147_483_648)).toBe('2.1 GB');
  });

  it('does not invent a number for nonsense input', () => {
    expect(formatBytes(Number.NaN)).toBe('—');
    expect(formatBytes(-1)).toBe('—');
  });
});

describe('clipByteSize', () => {
  it('sums every flavor, coercing the wire number to a number', () => {
    const clip = makeClip({
      flavors: [
        { uti: 'public.utf8-plain-text', byteSize: 10 as unknown as bigint, inline: true },
        { uti: 'public.html', byteSize: 32 as unknown as bigint, inline: true },
      ],
    });
    expect(clipByteSize(clip)).toBe(42);
  });
});

describe('splitPath', () => {
  it('separates the directory from the basename', () => {
    expect(splitPath('/Users/you/src/dibs/Cargo.toml')).toEqual({
      dir: '/Users/you/src/dibs/',
      base: 'Cargo.toml',
    });
  });

  it('handles a bare filename', () => {
    expect(splitPath('Cargo.toml')).toEqual({ dir: '', base: 'Cargo.toml' });
  });
});

describe('filePaths', () => {
  it('prefers meta.filePaths', () => {
    const clip = makeClip({ kind: 'file', previewText: 'ignored', meta: { filePaths: ['/a', '/b'] } });
    expect(filePaths(clip)).toEqual(['/a', '/b']);
  });

  it('falls back to the preview text, one path per line', () => {
    const clip = makeClip({ kind: 'file', previewText: '/a\n/b' });
    expect(filePaths(clip)).toEqual(['/a', '/b']);
  });
});

describe('appInitials', () => {
  it('uses two words when the app name has them', () => {
    expect(appInitials({ appName: 'Visual Studio Code', bundleId: null })).toBe('VS');
  });

  it('uses the first two letters of a single word', () => {
    expect(appInitials({ appName: 'Terminal', bundleId: null })).toBe('TE');
  });

  it('falls back to the bundle id, then to a placeholder', () => {
    expect(appInitials({ appName: null, bundleId: 'com.apple.Safari' })).toBe('SA');
    expect(appInitials({ appName: null, bundleId: null })).toBe('·');
  });
});

describe('imageDimensions and thumbnailSrc', () => {
  it('reads dimensions from meta', () => {
    expect(imageDimensions(makeClip({ kind: 'image', meta: { width: 1512, height: 982 } }))).toBe(
      '1512 × 982',
    );
  });

  it('returns null when meta has no dimensions', () => {
    expect(imageDimensions(makeClip({ kind: 'image' }))).toBeNull();
  });

  it('only accepts a data: image thumbnail', () => {
    expect(thumbnailSrc(makeClip({ meta: { thumbnail: 'data:image/png;base64,AAA' } }))).toBe(
      'data:image/png;base64,AAA',
    );
    expect(thumbnailSrc(makeClip({ meta: { thumbnail: 'http://evil/x.png' } }))).toBeNull();
    expect(thumbnailSrc(makeClip({}))).toBeNull();
  });
});

describe('formatRelative', () => {
  const now = Date.parse('2026-09-15T12:00:00.000Z');

  it('reads by recency, which is how a clipboard history is read', () => {
    expect(formatRelative('2026-09-15T11:59:30.000Z', now)).toBe('just now');
    expect(formatRelative('2026-09-15T11:40:00.000Z', now)).toBe('20m ago');
    expect(formatRelative('2026-09-15T09:00:00.000Z', now)).toBe('3h ago');
    expect(formatRelative('2026-09-13T12:00:00.000Z', now)).toBe('2d ago');
  });

  it('switches to a date once relative stops being useful', () => {
    expect(formatRelative('2026-08-01T12:00:00.000Z', now)).not.toContain('ago');
  });

  it('does not crash on a malformed timestamp', () => {
    expect(formatRelative('not a date', now)).toBe('—');
  });
});

describe('kind rendering', () => {
  it('gives every ClipKind a glyph and a label', () => {
    const kinds = [
      'text', 'url', 'json', 'code', 'color', 'email',
      'image', 'file', 'rtf', 'html', 'git-sha', 'base64', 'number',
    ] as const;
    for (const kind of kinds) {
      expect(kindGlyph(kind)).toBeTruthy();
      expect(kindLabel(kind)).toBeTruthy();
    }
    expect(kindLabel('git-sha')).toBe('Git SHA');
    expect(kindLabel('url')).toBe('URL');
  });
});

describe('pluralize', () => {
  it('agrees with its count and groups thousands', () => {
    expect(pluralize(1, 'item')).toBe('1 item');
    expect(pluralize(0, 'item')).toBe('0 items');
    expect(pluralize(1000, 'item')).toBe('1,000 items');
  });
});

describe('thumbnailSrc', () => {
  it('accepts a data URL', () => {
    const src = 'data:image/png;base64,iVBORw0KGgo=';
    expect(thumbnailSrc(makeClip({ meta: { thumbnail: src } }))).toBe(src);
  });

  it('is null when the store has not written one', () => {
    expect(thumbnailSrc(makeClip({ meta: {} }))).toBeNull();
    expect(thumbnailSrc(makeClip({ meta: { thumbnail: null } }))).toBeNull();
  });

  /**
   * The value reaches an `<img src>`, so the prefix check is a guard and not a
   * formality: a remote URL would let clip metadata make a network request, and a
   * `javascript:` one would be worse.
   */
  it('refuses anything that is not a data image URL', () => {
    for (const bad of [
      'https://example.invalid/leak.png',
      '/var/folders/x/thumb.png',
      'javascript:alert(1)',
      'data:text/html,<script>',
    ]) {
      expect(thumbnailSrc(makeClip({ meta: { thumbnail: bad } }))).toBeNull();
    }
  });
});

describe('clipLabel', () => {
  it('reads the name out of meta.label', () => {
    expect(clipLabel(makeClip({ meta: { label: 'Prod deploy token' } }))).toBe('Prod deploy token');
  });

  it('treats a blank name as no name', () => {
    expect(clipLabel(makeClip({ meta: { label: '   ' } }))).toBeNull();
    expect(clipLabel(makeClip({ meta: {} }))).toBeNull();
  });

  it('trims, because the row shows it as a headline', () => {
    expect(clipLabel(makeClip({ meta: { label: '  Staging key ' } }))).toBe('Staging key');
  });

  /**
   * `pinAlias` is contractually a *single character* invoked with ⌥<alias>
   * (`contracts.rs`), and `pinAliasLetter` matches exactly one letter — so a
   * single character there is a chord, never a name. Anything longer can only
   * have been meant as a name, and rendering it beats dropping the user's words.
   */
  it('does not mistake a single-character pinAlias for a name', () => {
    expect(clipLabel(makeClip({ pinAlias: 'a' }))).toBeNull();
  });

  it('falls back to a multi-character pinAlias, which cannot be a chord', () => {
    expect(clipLabel(makeClip({ pinAlias: 'Staging key' }))).toBe('Staging key');
  });

  it('prefers meta.label when both are set', () => {
    expect(clipLabel(makeClip({ pinAlias: 'Old name', meta: { label: 'New name' } }))).toBe(
      'New name',
    );
  });
});

describe('countLabel', () => {
  it('reads the history for no query, however much of it is loaded', () => {
    expect(countLabel(200, 213402, false, true)).toBe('213,402 items');
    expect(countLabel(999, 999, false, false)).toBe('999 items');
    // An unknown census (0) must not hide the rows on screen.
    expect(countLabel(12, 0, false, false)).toBe('12 items');
  });

  it('reads a floor for a search that filled its page, and an exact count otherwise', () => {
    expect(countLabel(200, 213402, true, true)).toBe('200+ items of 213,402');
    expect(countLabel(1, 999, true, false)).toBe('1 item of 999');
    expect(countLabel(20, 999, true, false)).toBe('20 items of 999');
    expect(countLabel(3, 3, true, false)).toBe('3 items');
  });
});

describe('listSetSize', () => {
  it('is the census unfiltered, unknown for a truncated search, the rows otherwise', () => {
    expect(listSetSize(200, 999, false, true)).toBe(999);
    expect(listSetSize(200, 999, true, true)).toBe(-1);
    expect(listSetSize(20, 999, true, false)).toBe(20);
    expect(listSetSize(999, 999, false, false)).toBe(999);
  });
});

describe('clipUncertain', () => {
  // Re-review (AGENTS §1.1): the hub draws no Ask control on a clip Rust refuses to send. Rust's rule
  // is `capture::secrecy::clip_is_uncertain`; this is its half, from what the row carries and the
  // password managers `privacy_facts` names.
  const MANAGERS = new Set(['com.apple.passwords', 'com.1password.1password']);
  const row = (bundleId: string | null, meta: Record<string, unknown> = {}) =>
    ({ source: { bundleId, appName: null }, meta }) as unknown as Clip;

  it('is a password manager’s clip, a marked one, or one made from either', () => {
    expect(clipUncertain(row(' COM.APPLE.PASSWORDS '), MANAGERS)).toBe(true);
    expect(clipUncertain(row('org.mozilla.firefox', { markedConcealed: true }), MANAGERS)).toBe(true);
    expect(clipUncertain(row(null, { derivedFromApps: ['com.1password.1password'] }), MANAGERS)).toBe(true);
    expect(clipUncertain(row(null, { derivedFromUncertain: true }), MANAGERS)).toBe(true);
  });

  it('is not an ordinary clip, nor one with no app', () => {
    expect(clipUncertain(row('org.mozilla.firefox'), MANAGERS)).toBe(false);
    expect(clipUncertain(row(null), MANAGERS)).toBe(false);
    expect(clipUncertain(row('com.apple.Passwords'), new Set())).toBe(false);
  });

  it('reads the managers it was told of', () => {
    knowPasswordManagers(['com.Bitwarden.Desktop']);
    expect(clipUncertain(row('com.bitwarden.desktop'))).toBe(true);
    knowPasswordManagers([]);
    expect(clipUncertain(row('com.bitwarden.desktop'))).toBe(false);
  });
});
