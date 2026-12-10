/**
 * Clip text with its match spans marked and its control characters visible.
 *
 * Both halves are settings-driven, not styled inline: `appearance.highlightMatches`
 * / `appearance.highlightStyle` / `appearance.highlightColor` decide the marking
 * (parity: bold / italic / underline / colour), and every colour resolves to a
 * `tokens.css` custom property unless the user has explicitly chosen one.
 */
import { Fragment, type CSSProperties } from 'react';
import { CONTROL_CHARS, CONTROL_GLYPHS } from './format';
import { segmentize } from './rowText';
import type { Span } from './search';
import type { HighlightStyle } from './settings';

export interface HighlightedTextProps {
  text: string;
  spans: readonly Span[];
  /** Empty disables marking entirely (`appearance.highlightMatches` off). */
  styles: readonly HighlightStyle[];
  /** `appearance.showSpecialSymbols` — render ⏎ and ⇥ instead of collapsing. */
  showSpecialSymbols: boolean;
}

function markClassName(styles: readonly HighlightStyle[]): string {
  return ['dibs-hub-hl', ...styles.map((s) => `dibs-hub-hl-${s}`)].join(' ');
}

/**
 * A control character becomes a glyph in its own muted span, so a clip holding
 * a newline is visibly different from one holding a space.
 */
function withSymbols(text: string, show: boolean, keyPrefix: string) {
  if (!show || !CONTROL_CHARS.test(text)) {
    // Collapsing runs of whitespace keeps a multi-line clip on exactly one row
    // when symbols are switched off.
    return show ? text : text.replace(/\s+/g, ' ');
  }

  const parts = text.split(/([\n\r\t])/);
  return parts.map((part, i) => {
    const glyph = CONTROL_GLYPHS[part];
    if (glyph === undefined) return part === '' ? null : <Fragment key={`${keyPrefix}t${i}`}>{part}</Fragment>;
    return (
      <span key={`${keyPrefix}s${i}`} className="dibs-hub-sym" aria-hidden>
        {glyph}
      </span>
    );
  });
}

export function HighlightedText({ text, spans, styles, showSpecialSymbols }: HighlightedTextProps) {
  const segments = segmentize(text, styles.length === 0 ? [] : spans);
  const cls = markClassName(styles);

  return (
    <>
      {segments.map((segment, i) =>
        segment.matched ? (
          // <mark> rather than <span>: assistive technology announces it as a
          // highlight, which is exactly what it is.
          <mark key={i} className={cls}>
            {withSymbols(segment.text, showSpecialSymbols, `m${i}`)}
          </mark>
        ) : (
          <Fragment key={i}>{withSymbols(segment.text, showSpecialSymbols, `p${i}`)}</Fragment>
        ),
      )}
    </>
  );
}

/**
 * The highlight colour, as an inline custom property on an ancestor.
 *
 * `appearance.highlightColor` is a user preference, so it is the one colour
 * value that legitimately comes from data. When it is unset the property falls
 * back to `--dibs-accent`, which means the highlight stays legible in both
 * themes instead of being pinned to one theme's hex.
 */
export function highlightColorStyle(preference: string): CSSProperties {
  const trimmed = preference.trim();
  const valid = /^#(?:[0-9a-f]{3,4}|[0-9a-f]{6}|[0-9a-f]{8})$/i.test(trimmed);
  return { '--dibs-hub-hl-color': valid ? trimmed : 'var(--dibs-accent)' } as CSSProperties;
}
