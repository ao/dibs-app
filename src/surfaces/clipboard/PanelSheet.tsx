/**
 * A modal sheet over the clipboard panel — the chrome shared by About and the
 * Clear confirmation.
 *
 * ## Why a sheet inside the panel rather than a window
 *
 * The same reason the ⌘K panel is an overlay: a fourth window would need a
 * fourth `SurfaceId`, and `SurfaceId` is frozen (spec §5). It is also the right
 * shape regardless — the panel is a non-activating floating panel, and a separate
 * window for "are you sure?" would take activation away from the app the user is
 * pasting into.
 *
 * ## How it stays out of the panel's keymap
 *
 * Two halves, and both are needed:
 *
 * 1. **The host unsubscribes its document keymap while a sheet is open**, exactly
 *    as it does for the ⌘K overlay and the rename field. An `if` at the top of
 *    that handler would leave a live listener for anything added to the keymap
 *    later to trip over — and ⎋ in particular would dismiss the sheet *and* hide
 *    the window, so one press would make the whole app disappear.
 * 2. **This component stops propagation of every keystroke it sees.** The design
 *    system's `List` also listens on `document`, and React attaches its own
 *    listeners at the root container — below `document` — so stopping propagation
 *    here keeps a sheet's keys its own no matter what else is mounted. Same
 *    mechanism `RenameField` relies on.
 *
 * Focus is trapped rather than merely placed: ⇥ is the clipboard panel's
 * `hotkey.stack.mark`, so a sheet that let ⇥ walk focus out would leave a modal
 * on screen with focus behind it, in a panel whose keymap is suspended — i.e. a
 * window that has stopped responding to the keyboard for no visible reason.
 */
import {
  useCallback,
  useEffect,
  useId,
  useRef,
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
} from 'react';

export interface PanelSheetProps {
  /** The visible heading. */
  readonly title: string;
  /**
   * The accessible name, when it should differ from the heading — the About
   * sheet's heading is the wordmark, which on its own does not say what the
   * dialog is.
   */
  readonly label?: string;
  /** ⎋, the Cancel button, and a click on the scrim all land here. */
  readonly onDismiss: () => void;
  readonly children: ReactNode;
}

/** Anything focusable a sheet can contain. Buttons, in practice. */
const FOCUSABLE = 'button:not([disabled]), a[href], input, [tabindex]:not([tabindex="-1"])';

export function PanelSheet({ title, label, onDismiss, children }: PanelSheetProps) {
  const card = useRef<HTMLDivElement>(null);
  const headingId = useId();

  const controls = useCallback(
    (): HTMLElement[] => [...(card.current?.querySelectorAll<HTMLElement>(FOCUSABLE) ?? [])],
    [],
  );

  /**
   * Focus goes to the control marked `data-default`, else the first one.
   *
   * Deliberately not `autoFocus` on the button itself: the *safe* choice is the
   * default in the Clear confirmation, and it is not the first button in reading
   * order (Cancel is), so which control the sheet opens on has to be a decision
   * the sheet's author states rather than a side effect of markup order.
   */
  useEffect(() => {
    const all = controls();
    const preferred = all.find((el) => el.dataset.default !== undefined);
    (preferred ?? all[0])?.focus();
  }, [controls]);

  const onKeyDown = useCallback(
    (event: KeyboardEvent<HTMLDivElement>) => {
      // Nothing reaches the document while a sheet is up. See the header.
      event.stopPropagation();

      if (event.key === 'Escape') {
        event.preventDefault();
        onDismiss();
        return;
      }

      /**
       * A modified Space presses nothing.
       *
       * Space activates the focused button — that is the platform's behaviour and
       * this sheet wants it. But Space is also the key in `hotkey.togglePreview`,
       * which ships as ⌃Space, and the browser activates a focused button on Space
       * whether or not a modifier is held. So a user who reached for their preview
       * chord while the Clear confirmation was up would press whichever button had
       * focus — which is "Clear unpinned". Cancelling the keydown is what stops the
       * activation, since the click a button synthesises from Space comes on keyup.
       */
      if (event.key === ' ' && (event.metaKey || event.ctrlKey || event.altKey)) {
        event.preventDefault();
        return;
      }

      if (event.key === 'Tab') {
        const all = controls();
        if (all.length === 0) return;
        event.preventDefault();
        const at = all.indexOf(document.activeElement as HTMLElement);
        const step = event.shiftKey ? -1 : 1;
        // `at === -1` (focus somewhere else entirely) lands on the first control
        // going forward and the last going back, which is what ⇥ into a fresh
        // dialog should do.
        all[(at + step + all.length) % all.length]?.focus();
      }
    },
    [controls, onDismiss],
  );

  /**
   * A click on the scrim dismisses; a click inside the card does not.
   *
   * `stopPropagation` on both is not defensive: the rows underneath have
   * `onClick → paste`, and `.dibs-hub-vlist` tracks `mousemove` to drive the preview.
   * The scrim covers them, but a click that bubbled past it would still paste a
   * clip and hide the window.
   */
  const onScrimClick = useCallback(
    (event: MouseEvent<HTMLDivElement>) => {
      event.stopPropagation();
      if (event.target === event.currentTarget) onDismiss();
    },
    [onDismiss],
  );

  const swallow = useCallback((event: MouseEvent) => event.stopPropagation(), []);

  return (
    <div
      className="dibs-hub-sheet"
      onKeyDown={onKeyDown}
      onClick={onScrimClick}
      onMouseDown={swallow}
      onMouseMove={swallow}
    >
      <div
        className="dibs-hub-sheet-card"
        role="dialog"
        aria-modal="true"
        aria-label={label}
        aria-labelledby={label === undefined ? headingId : undefined}
        ref={card}
      >
        <h2 className="dibs-hub-sheet-title" id={headingId}>
          {title}
        </h2>
        {children}
      </div>
    </div>
  );
}
