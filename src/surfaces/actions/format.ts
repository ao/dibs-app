/**
 * Small presentational helpers for the ⌘K panel.
 *
 * Both of these are here rather than inline because both have a wrong answer
 * that looks right: a preview that keeps its newlines silently doubles a row's
 * height, and a permission rendered with `String(...)` becomes `[object Object]`
 * on exactly the permissions that matter most.
 */
import type { CSSProperties } from 'react';
import type { Permission } from './types';

/** How much of a clip the noun chip is willing to show. */
export const NOUN_PREVIEW_MAX = 120;

/**
 * Collapse a clip's text to a single line.
 *
 * Whitespace runs — including newlines and tabs — collapse to one space, so a
 * 400-line JSON blob and a one-word clip occupy the same one row. Truncation
 * appends an ellipsis so a clipped preview is visibly clipped; §15.5.7 forbids
 * ellipsising in the *detail* pane, which is a different surface and a different
 * promise.
 */
export function oneLine(text: string, max = NOUN_PREVIEW_MAX): string {
  const flat = text.replace(/\s+/g, ' ').trim();
  return flat.length <= max ? flat : `${flat.slice(0, max - 1)}…`;
}

/**
 * A `Permission` as a short label for the row.
 *
 * The generated type is a union of bare strings and single-key objects
 * (`'shell'`, `{ net: 'api.anthropic.com' }`), because that is how serde
 * represents a Rust enum with payloads. Showing the host or the path is the
 * point: "net" tells the user nothing, "net:api.anthropic.com" tells them
 * exactly what is about to be contacted.
 */
export function permissionLabel(permission: Permission): string {
  if (typeof permission === 'string') {
    switch (permission) {
      case 'clipboardRead':
        return 'clipboard read';
      case 'clipboardWrite':
        return 'clipboard write';
      default:
        return permission;
    }
  }
  if ('net' in permission) return `net:${permission.net}`;
  return `fs:${permission.fs}`;
}

/**
 * `appearance.highlightColor` as an inline custom property.
 *
 * A user preference is the one colour value that legitimately comes from data,
 * and it is validated before reaching the style attribute — an arbitrary string
 * in a CSS property is an injection surface, and an invalid one would silently
 * disable the highlight. Anything unrecognised falls back to `--dibs-accent`, so
 * the mark stays legible in both themes rather than being pinned to one.
 *
 * The property is `--dibs-actions-hl-color`, this surface's own: reusing the clipboard
 * panel's would make its stylesheet a dependency of this one.
 */
export function highlightColorVar(preference: string): CSSProperties {
  const trimmed = preference.trim();
  const valid = /^#(?:[0-9a-f]{3,4}|[0-9a-f]{6}|[0-9a-f]{8})$/i.test(trimmed);
  return { '--dibs-actions-hl-color': valid ? trimmed : 'var(--dibs-accent)' } as CSSProperties;
}
