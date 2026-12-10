/**
 * All · Clips · Launcher · Notes │ Ask, and the chord for each.
 *
 * ## Filters, and then a pane
 *
 * The first four were tabs named after four nouns, which is what made the window read as
 * four apps sharing a frame. They are **scopes over one list**: `All` is the surface and the
 * other three narrow it. See `modes.ts` for why that distinction is the whole redesign, and
 * `rows.ts` for the list they filter.
 *
 * Ask is the fifth tab, at ⌘5, after a divider. It is not a filter over the list — it is a
 * conversation — and the divider is how the strip says so without hiding it: "cmd+5 should
 * be where we put the AI pane, as right now it seems very disconnected from the rest of
 * Dibs." It used to have no tab, and while it was open this row was replaced by a
 * breadcrumb, which is exactly the disconnection: the rest of Dibs disappeared.
 *
 * The `tablist` semantics stay, because "one of these is showing" is still exactly what they
 * mean and `aria-selected` is how a screen reader is told which. The divider is decoration
 * (`aria-hidden`), so the list a screen reader hears is the five tabs and nothing else.
 *
 * ## Always drawn, and never behind a preference
 *
 * This row is the only thing on screen that says the tabs exist. The lesson is a scar:
 * every hint about pinning used to be hidden below 520px — i.e. at the width the app
 * actually ships — which is a large part of why the user reported being unable to favourite
 * anything. A tab the user cannot see is a tab they do not have, so this row is not gated on
 * `appearance.showTitle` or `appearance.showFooter` — and Ask's tab is not gated on Ask AI
 * being on, because "otherwise users don't know it's an option". With it off, the tab opens
 * the card that turns it on (`AskOff`).
 *
 * ## Buttons, not a menu
 *
 * The chord is printed on the tab, so the keyboard route teaches itself. `tabIndex={-1}` on
 * every tab keeps ⇥ out of it: ⇥ is `hotkey.stack.mark` and ⇧⇥ is the way into the footer
 * bar, so a strip that joined the focus order would break both.
 */
import { Fragment } from 'react';
import { TABS, TAB_HINTS, TAB_LABELS, tabChordLabel, type Mode } from './modes';

/** The one panel the tabs control. Its contents change; its identity does not. */
export const MODE_PANEL_ID = 'dibs-hub-mode-panel';

export interface ModeTabsProps {
  /** The tab showing. */
  readonly mode: Mode;
  readonly onSelect: (mode: Mode) => void;
  /** Refocus whatever the tab's keyboard belongs to, after a click. */
  readonly onAfterSelect?: () => void;
}

export function ModeTabs({ mode, onSelect, onAfterSelect }: ModeTabsProps) {
  return (
    // `data-tauri-drag-region="deep"`: the strip moves the window from anywhere that is not a
    // tab — its gaps and the divider. The tabs stay buttons because Tauri's drag script stops
    // at a button (and at `role="tab"`). The panel had no way to be moved at all until a tester
    // asked for one (2026-10-22); `ClipboardSurface`'s field row says why deep, not bare.
    <div className="dibs-hub-modes" role="tablist" aria-label="Dibs tabs" data-tauri-drag-region="deep">
      {TABS.map((candidate) => {
        const current = candidate === mode;
        return (
          <Fragment key={candidate}>
            {/* Between the filters and the pane — see the header. */}
            {candidate === 'ask' && <span className="dibs-hub-modesep" aria-hidden />}
            <button
              type="button"
              role="tab"
              className="dibs-hub-mode"
              aria-selected={current}
              aria-controls={MODE_PANEL_ID}
              data-current={current || undefined}
              // Not in the ⇥ order — see the header.
              tabIndex={-1}
              title={`${TAB_HINTS[candidate]} (${tabChordLabel(candidate)})`}
              onClick={() => {
                onSelect(candidate);
                // A click leaves DOM focus on the button. The panel is a keyboard surface
                // whose field only autofocuses on mount, so without this a mouse user would
                // be left with a tab that cannot be typed into.
                onAfterSelect?.();
              }}
            >
              <span className="dibs-hub-modelabel">{TAB_LABELS[candidate]}</span>
              <kbd className="dibs-hub-modechord">{tabChordLabel(candidate)}</kbd>
            </button>
          </Fragment>
        );
      })}
    </div>
  );
}
