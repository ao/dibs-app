/**
 * One clipboard row, one line tall.
 *
 * Not "44px" as this said: the height is `textMetrics(appearance.textSize).rowHeight` — 36px
 * at the shipped default — and a literal here is a second source of truth for a number that
 * `textMetrics` exists to own (§2, "one number, one home").
 *
 * Density is the feature (§15.4): the row is a single line, and every affordance
 * on it is either a glyph or a short badge, because a panel that shows twenty
 * clips beats one that shows six large tiles. The kind-specific renderers
 * (colour swatch, image thumbnail, file path) are the parity-matrix rows that
 * make a clip recognisable at a glance rather than readable only after squinting.
 *
 * Two of those affordances are the answer to "i can't favourite items, this is
 * very important":
 *
 * - **The ★ toggle** is the mouse half of `hotkey.pin`. It is the last thing on
 *   the row, so it is in the same place on every row, and it is only *visible*
 *   on the hovered or selected row unless the clip is already pinned — a star on
 *   all twenty rows at once is noise, and a star that only appears on hover is
 *   how every list of this shape works.
 * - **The name**, when the clip has one, is the row's headline and the raw text
 *   drops to a muted secondary. That is the whole point of naming: "Prod deploy
 *   token" instead of forty characters of base64. It is *not* `pinAlias` — see
 *   `clipLabel` in `format.ts` for why that field cannot carry a name.
 */
import type { MouseEvent } from 'react';
import type { Clip } from '@dibs/api';
import { ClipThumbnail } from './ClipThumbnail';
import { HighlightedText } from './HighlightedText';
import {
  appInitials,
  clipLabel,
  clipSecret,
  SECRET_MASK,
  filePaths,
  formatRelative,
  imageDimensions,
  kindGlyph,
  kindLabel,
  parseCssColor,
  splitPath,
} from './format';
import { clampForRow, splitSpans } from './rowText';
import type { Span } from './search';
import type { HighlightStyle } from './settings';
import { SourceHost } from './SourceHost';

export interface ClipRowProps {
  clip: Clip;
  spans: readonly Span[];
  /** Match spans within the clip's *name*, when the query matched that instead. */
  labelSpans: readonly Span[];
  styles: readonly HighlightStyle[];
  showSpecialSymbols: boolean;
  showApplicationIcons: boolean;
  /** 1-based ⌘-digit hint, or `null` when the row has no numeric shortcut. */
  numericHint: number | null;
  /** `⌥P`-style label for the pin control's tooltip. */
  pinAcceleratorLabel: string;
  /** `⌥N`-style label for the rename control's tooltip. */
  renameAcceleratorLabel: string;
  /**
   * This clip's 1-based place in the stack, or `null` when it is not marked —
   * `stackBadge` in `actions/stackView.ts`.
   */
  stackPosition: number | null;
  /** Pin or unpin this clip. The mouse half of `hotkey.pin`. */
  onTogglePin: () => void;
  /** Start naming this clip. The mouse half of `hotkey.rename`. */
  onRename: () => void;
}

export function ClipRow({
  clip,
  spans,
  labelSpans,
  styles,
  showSpecialSymbols,
  showApplicationIcons,
  numericHint,
  pinAcceleratorLabel,
  renameAcceleratorLabel,
  stackPosition,
  onTogglePin,
  onRename,
}: ClipRowProps) {
  return (
    <>
      {showApplicationIcons && (
        <span
          className="dibs-hub-app"
          title={clip.source.appName ?? clip.source.bundleId ?? 'Unknown app'}
          aria-hidden
        >
          {appInitials(clip.source)}
        </span>
      )}

      <Leading clip={clip} />

      <span className="dibs-row-text" dir="auto">
        <Body
          clip={clip}
          spans={spans}
          labelSpans={labelSpans}
          styles={styles}
          showSpecialSymbols={showSpecialSymbols}
        />
      </span>

      {/* The page it came from — nothing for a clip with none, or a hidden one (`recall.ts`). */}
      <SourceHost clip={clip} />

      <Trailing
        clip={clip}
        numericHint={numericHint}
        pinAcceleratorLabel={pinAcceleratorLabel}
        renameAcceleratorLabel={renameAcceleratorLabel}
        stackPosition={stackPosition}
        onTogglePin={onTogglePin}
        onRename={onRename}
      />
    </>
  );
}

/** The left-hand mark: lock, swatch, thumbnail, or kind glyph. */
function Leading({ clip }: { clip: Clip }) {
  // The lock comes first, ahead of every other mark, and that ordering is the point: a
  // colour swatch *is* the clip's content and a thumbnail is a picture of it, so a secret
  // that fell through to either of those branches would be masked in its text and painted
  // in its glyph. This is also the row's only always-visible sign that it is hidden.
  if (clipSecret(clip)) {
    return (
      <span className="dibs-row-kind dibs-hub-secret-glyph" title="Contents hidden" aria-hidden>
        🔒
      </span>
    );
  }

  if (clip.kind === 'color') {
    const color = parseCssColor(clip.previewText);
    if (color !== null) {
      return (
        // Inside `dibs-row-kind`, the one leading slot (`--dibs-icon`), so a colour clip
        // starts its title in the same column a text clip does. The swatch itself is
        // the one colour in the surface that is data rather than a token — it *is*
        // the clip's content. Validated against an allowlist in `parseCssColor`
        // before it reaches the style attribute.
        <span className="dibs-row-kind">
          <span
            className="dibs-hub-swatch"
            style={{ background: color }}
            role="img"
            aria-label={`Colour ${clip.previewText.trim()}`}
          />
        </span>
      );
    }
  }

  if (clip.kind === 'image') return <ClipThumbnail clip={clip} variant="row" />;

  return (
    <span className="dibs-row-kind" title={kindLabel(clip.kind)} aria-hidden>
      {kindGlyph(clip.kind)}
    </span>
  );
}

interface BodyProps {
  clip: Clip;
  spans: readonly Span[];
  labelSpans: readonly Span[];
  styles: readonly HighlightStyle[];
  showSpecialSymbols: boolean;
}

function Body({ clip, spans, labelSpans, styles, showSpecialSymbols }: BodyProps) {
  const label = clipLabel(clip);

  // A secret shows its name and a mask, and never `Content`.
  //
  // Rust has already replaced `previewText` with the name, so `Content` would render the
  // name a second time — but the reason this branch exists rather than relying on that is
  // that it must not be possible to *fix* the duplication by putting the text back. The
  // mask is the visible promise; the empty preview is what keeps the promise true.
  if (clipSecret(clip)) {
    return (
      <span className="dibs-hub-named" data-secret="true">
        <span className="dibs-hub-name">
          {label === null ? (
            // No name, so there is nothing to identify it by but its kind. Honest, and the
            // footer hint tells the user naming it first is better.
            <span className="dibs-hub-secret-unnamed">Hidden {kindLabel(clip.kind).toLowerCase()}</span>
          ) : (
            <HighlightedText
              text={label}
              spans={labelSpans}
              styles={styles}
              showSpecialSymbols={false}
            />
          )}
        </span>
        {/* `aria-label`, because a screen reader reading eight bullet characters aloud is
            worse than useless. The row still announces what it is. */}
        <span className="dibs-hub-name-sub dibs-hub-secret-mask" aria-label="contents hidden">
          {SECRET_MASK}
        </span>
      </span>
    );
  }

  if (label !== null) {
    return (
      <span className="dibs-hub-named">
        <span className="dibs-hub-name">
          <HighlightedText
            text={label}
            spans={labelSpans}
            styles={styles}
            showSpecialSymbols={false}
          />
        </span>
        {/* The raw content still has to be *there* — a name that hid the clip
            would make two differently-named copies of the same token
            indistinguishable, and you would have no way to check you named the
            right one. Muted and second, not gone. */}
        <span className="dibs-hub-name-sub">
          <Content
            clip={clip}
            spans={spans}
            styles={styles}
            showSpecialSymbols={showSpecialSymbols}
          />
        </span>
      </span>
    );
  }

  return <Content clip={clip} spans={spans} styles={styles} showSpecialSymbols={showSpecialSymbols} />;
}

interface ContentProps {
  clip: Clip;
  spans: readonly Span[];
  styles: readonly HighlightStyle[];
  showSpecialSymbols: boolean;
}

function Content({ clip, spans, styles, showSpecialSymbols }: ContentProps) {
  if (clip.kind === 'file') {
    const paths = filePaths(clip);
    const only = paths.length === 1 ? paths[0] : undefined;
    if (only !== undefined) {
      const { dir, base } = splitPath(only);
      const [dirSpans, baseSpans] = splitSpans(spans, dir.length);
      return (
        <span className="dibs-hub-file">
          <span className="dibs-hub-file-dir">
            <HighlightedText
              text={dir}
              spans={dirSpans}
              styles={styles}
              showSpecialSymbols={false}
            />
          </span>
          <span className="dibs-hub-file-base">
            <HighlightedText
              text={base}
              spans={baseSpans}
              styles={styles}
              showSpecialSymbols={false}
            />
          </span>
        </span>
      );
    }
    if (paths.length > 1) {
      return <>{`${paths.length} files`}</>;
    }
  }

  const clamped = clampForRow(clip.previewText, spans);
  return (
    <>
      {clamped.leadingEllipsis && (
        <span className="dibs-hub-sym" aria-hidden>
          …
        </span>
      )}
      <HighlightedText
        text={clamped.text}
        spans={clamped.spans}
        styles={styles}
        showSpecialSymbols={showSpecialSymbols}
      />
    </>
  );
}

interface TrailingProps {
  clip: Clip;
  numericHint: number | null;
  pinAcceleratorLabel: string;
  renameAcceleratorLabel: string;
  stackPosition: number | null;
  onTogglePin: () => void;
  onRename: () => void;
}

function Trailing({
  clip,
  numericHint,
  pinAcceleratorLabel,
  renameAcceleratorLabel,
  stackPosition,
  onTogglePin,
  onRename,
}: TrailingProps) {
  const dimensions = imageDimensions(clip);

  return (
    <>
      {dimensions !== null && <span className="dibs-hub-meta">{dimensions}</span>}

      {/* First of the badges, and the only one that is *state* rather than a
          hint: the number is the order ⌘⇧V will paste in, so it has to be
          readable without hovering and announced rather than `aria-hidden`. */}
      {stackPosition !== null && (
        <span
          className="dibs-row-badge dibs-hub-stack"
          title={`Marked — position ${stackPosition} in the stack`}
          aria-label={`Marked — position ${stackPosition} in the stack`}
        >
          {stackPosition}
        </span>
      )}

      {clip.copyCount > 1 && (
        <span className="dibs-hub-meta" title={`Copied ${clip.copyCount} times`}>
          ×{clip.copyCount}
        </span>
      )}

      <span className="dibs-hub-meta dibs-hub-when">{formatRelative(clip.lastCopiedAt)}</span>

      {/* A shortcut *hint*, not pin state — the ★ below carries the state. Only
          drawn when an alias exists, because "⚲" next to a filled star said the
          same thing twice. */}
      {clip.pinAlias !== null && clip.pinAlias.length === 1 && (
        <span
          className="dibs-row-badge dibs-hub-pin"
          title={`Pinned — ⌥${clip.pinAlias.toUpperCase()}`}
        >
          ⌥{clip.pinAlias.toUpperCase()}
        </span>
      )}

      <RowButton
        className="dibs-hub-rowbtn dibs-hub-name-btn"
        label={`${clipLabel(clip) === null ? 'Name' : 'Rename'} this clip (${renameAcceleratorLabel})`}
        onActivate={onRename}
      >
        ✎
      </RowButton>

      <RowButton
        className="dibs-hub-rowbtn dibs-hub-fav"
        label={`${clip.pinned ? 'Unpin' : 'Pin'} this clip (${pinAcceleratorLabel})`}
        pressed={clip.pinned}
        onActivate={onTogglePin}
      >
        {clip.pinned ? '★' : '☆'}
      </RowButton>

      {numericHint !== null && (
        <span className="dibs-row-badge dibs-hub-numeric" aria-hidden>
          ⌘{numericHint}
        </span>
      )}
    </>
  );
}

interface RowButtonProps {
  className: string;
  label: string;
  pressed?: boolean;
  onActivate: () => void;
  children: string;
}

/**
 * A per-row control.
 *
 * `tabIndex={-1}` on purpose. This panel is keyboard-driven through one document
 * keymap so that the search field never loses focus (§15.3); putting twenty
 * rows × two buttons into the tab order would break that outright, and both
 * controls already have a chord (`hotkey.pin`, `hotkey.rename`). It keeps a real
 * accessible name so screen-reader users navigating by element still find it.
 *
 * The click handlers stop propagation because the row around them pastes on
 * click: without it, pinning a clip would paste it and hide the window.
 */
function RowButton({ className, label, pressed, onActivate, children }: RowButtonProps) {
  return (
    <button
      type="button"
      className={className}
      tabIndex={-1}
      title={label}
      aria-label={label}
      aria-pressed={pressed}
      onMouseDown={(event: MouseEvent) => event.stopPropagation()}
      onClick={(event: MouseEvent) => {
        event.stopPropagation();
        event.preventDefault();
        // The second click of a double-click is not a second press: on the ★ it was a second
        // toggle, so a double-click pinned and unpinned (final hunt 040 #3).
        if (event.detail > 1) return;
        onActivate();
      }}
    >
      {children}
    </button>
  );
}
