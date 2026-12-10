/**
 * The footer action bar — Preferences, About, Clear, Quit.
 *
 * "there should be some menu items at the bottom of the main pane... like how we
 * have with Maccy". Maccy puts these at the foot of its `NSMenu`; Dibs has no
 * menu to put them in, and until now the only route to any of them was a menu bar
 * item that can be invisible under the notch, hidden behind a menu-bar manager, or
 * switched off in `general.showInStatusBar`.
 *
 * ## The labels are literal, on purpose
 *
 * A Maccy migrant has to recognise every control here on sight, so nothing in this
 * bar is renamed for the sake of theme. The character lives one click away, in
 * `AboutPanel` — a brand surface has room for it and a control does not.
 *
 * ## How it avoids the panel's keymap
 *
 * The panel's whole design is that the search field keeps DOM focus and one
 * document-level keymap owns the chords (§15.3). That keymap claims ↵ and ⎋, so a
 * focused button here would be activated by neither: ↵ would paste a clip
 * instead. Hence:
 *
 * - **Every keystroke this bar sees stops propagating.** React attaches its
 *   listeners at the root container, below `document`, so a `stopPropagation`
 *   here means the host keymap never sees the key at all — the mechanism
 *   `RenameField` already relies on. While a button has focus, ↵ and Space
 *   activate it, ← and → move along the bar, and ⎋ hands focus back to the
 *   search field.
 * - **⇥ is handled here too, rather than left to the browser.** In the panel at
 *   large ⇥ is `hotkey.stack.mark`; inside this bar it walks the buttons and wraps.
 *   Either way it never moves focus somewhere invisible.
 * - **Typing goes back to where typing belongs.** A printable key while the bar
 *   has focus returns focus to the search field and is *not* cancelled, so the
 *   character lands in the field. Otherwise the bar would be a place where the
 *   keyboard silently stops working.
 *
 * The bar is reached from the keyboard with ⇧⇥ (the host claims it: see
 * `ClipboardSurface`'s keymap) and from the mouse by clicking. ⌘, and ⌘Q reach
 * Preferences and Quit directly without coming through here at all, which is why
 * those two are the ones with accelerators shown.
 *
 * ## The build stamp, and why it is here rather than only in About
 *
 * *"i dont see the new version running"* is a question asked at a glance, and an
 * answer behind a button is not an answer to it. So the bar carries the build
 * identity — `build 00042 · 9f3c1ab · uncommitted` — where it is visible without
 * opening anything, and About carries the same line plus the build time for a bug
 * report. One string, composed once in `ipc::commands::build_label`; this bar does
 * not format a version and must not start.
 *
 * **It is a `<span>`, not a fifth control, and that is load-bearing twice.** `step()`
 * navigates with `querySelectorAll('button')`, so a non-button is invisible to the
 * arrow keys and ⇥ by construction rather than by an exclusion somebody has to
 * maintain — and `ClipboardSurface`'s *"exactly four controls"* assertion stays a
 * statement about controls.
 *
 * **It shrinks; the buttons do not.** `.dibs-hub-fabtn` is `flex: 0 0 auto`, the stamp is
 * `flex: 0 1 auto` with `min-width: 0` and an ellipsis, so at the window's floor
 * width and the largest text size it truncates instead of pushing Quit out of the
 * bar. `FooterActions.test.tsx` carries the pixel model that makes that a budget
 * rather than a hope. Truncated is survivable because the full line is in the
 * `title` and in About; overflowing is not, and overflowing the footer is a bug this
 * panel has already shipped once.
 *
 * ## Why it fetches rather than taking a prop
 *
 * A prop would be tidier and is the shape to move to. It needs `ClipboardSurface` to
 * pass it, and that file is outside this lease — reported rather than edited. The
 * fetch is a single `app_info` on mount, the same command About already calls.
 */
import { useEffect, useState, useCallback, type KeyboardEvent, type Ref } from 'react';
import { SyncIndicator } from '../sync/SyncIndicator';

import { buildIdentity } from './AboutPanel';
import { appInfo, type AppInfo } from './appIpc';

export interface FooterActionsProps {
  readonly onPreferences: () => void;
  readonly onAbout: () => void;
  /** Opens the confirmation. Never clears anything itself. */
  readonly onClear: () => void;
  readonly onQuit: () => void;
  /** Hand keyboard focus back to the panel's search field. */
  readonly onLeave: () => void;
  /** `⌘,` — formatted by the host, so a rebinding shows through. */
  readonly preferencesAcceleratorLabel: string;
  /** `⌘Q`. */
  readonly quitAcceleratorLabel: string;
  /** So the host can move focus into the bar on ⇧⇥. */
  readonly containerRef?: Ref<HTMLDivElement>;
}

/** What the bar can say about the running build, and the three states it has. */
interface BuildStamp {
  /** The bar's text. Never empty — each state has its own words. */
  readonly text: string;
  /** The `title`, always a longer truth than `text`. */
  readonly detail: string;
}

/**
 * `app_info`'s build identity, as the bar needs it.
 *
 * Three outcomes, kept apart on purpose, because they are three different bug
 * reports and collapsing any two of them is how a version indicator starts lying:
 *
 * | outcome | text | title |
 * |---|---|---|
 * | still loading | `` (nothing drawn) | — |
 * | the build has an identity | `build 00042 · 9f3c1ab` | that, plus the build time |
 * | the build has none | `no build id` | why that is possible |
 * | the call failed | `build unreadable` | the backend's own message |
 *
 * The loading state draws nothing rather than a placeholder: this is a one-call
 * round trip into the same process, and a word that flashes and is replaced is
 * noise in a strip the user is being asked to trust.
 */
function useBuildStamp(): BuildStamp | null {
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    appInfo()
      .then((loaded) => {
        if (live) setInfo(loaded);
      })
      .catch((err: unknown) => {
        // Caught, not thrown on: the footer has no toast of its own, and an
        // unhandled rejection here would be a console error on every mount in the
        // `dev:web` harness. About is where the message belongs; the bar only has
        // to stop claiming a build number it does not have.
        if (live) setError(err instanceof Error ? err.message : String(err));
      });
    return () => {
      live = false;
    };
  }, []);

  if (error !== null) {
    return { text: 'build unreadable', detail: `Could not read the build identity: ${error}` };
  }
  if (info === null) return null;

  const label = typeof info.buildLabel === 'string' ? info.buildLabel.trim() : '';
  if (label === '') {
    return {
      text: 'no build id',
      detail: 'This build carries no build identity.',
    };
  }
  // `buildIdentity` rather than a second template here: the long form is About's
  // format and there must be one of it.
  return { text: label, detail: buildIdentity(info) };
}

export function FooterActions({
  onPreferences,
  onAbout,
  onClear,
  onQuit,
  onLeave,
  preferencesAcceleratorLabel,
  quitAcceleratorLabel,
  containerRef,
}: FooterActionsProps) {
  const build = useBuildStamp();

  /**
   * Navigation queries the DOM rather than tracking an index in state.
   *
   * The buttons are in two groups (Quit is deliberately separated from Clear —
   * see below), so an index kept here could disagree with reading order the next
   * time the markup changes. `querySelectorAll` cannot.
   */
  const step = useCallback((from: EventTarget | null, delta: number, absolute?: 'first' | 'last') => {
    const bar = (from as HTMLElement | null)?.closest('.dibs-hub-actionbar');
    const buttons = [...(bar?.querySelectorAll<HTMLButtonElement>('button') ?? [])];
    if (buttons.length === 0) return;
    if (absolute === 'first') {
      buttons[0]!.focus();
      return;
    }
    if (absolute === 'last') {
      buttons[buttons.length - 1]!.focus();
      return;
    }
    const at = buttons.indexOf(document.activeElement as HTMLButtonElement);
    buttons[(at + delta + buttons.length) % buttons.length]?.focus();
  }, []);

  const onKeyDown = useCallback(
    (event: KeyboardEvent<HTMLDivElement>) => {
      // Nothing here reaches the host keymap. See the header — ↵ would paste a
      // clip rather than press the focused button.
      event.stopPropagation();

      const bare = !event.metaKey && !event.altKey && !event.ctrlKey;

      switch (event.key) {
        case 'ArrowRight':
        case 'ArrowDown':
          event.preventDefault();
          step(event.currentTarget, 1);
          return;
        case 'ArrowLeft':
        case 'ArrowUp':
          event.preventDefault();
          step(event.currentTarget, -1);
          return;
        case 'Home':
          event.preventDefault();
          step(event.currentTarget, 0, 'first');
          return;
        case 'End':
          event.preventDefault();
          step(event.currentTarget, 0, 'last');
          return;
        case 'Tab':
          // Claimed rather than left to the browser: outside this bar ⇥ is
          // `hotkey.stack.mark`, and the panel has nowhere else focus should go.
          event.preventDefault();
          step(event.currentTarget, event.shiftKey ? -1 : 1);
          return;
        case 'Escape':
          event.preventDefault();
          onLeave();
          return;
        case ' ':
          /**
           * Space presses the focused button, so it is not "the user started
           * typing" — and with a modifier it presses nothing at all.
           *
           * The browser activates a focused button on Space whether or not a
           * modifier is held, and Space is the key in `hotkey.togglePreview`
           * (⌃Space as shipped). Reaching for the preview chord while Quit happens
           * to have focus must not quit the app. Cancelling the keydown is what
           * stops it, because the click a button synthesises from Space comes on
           * keyup.
           */
          if (!bare) event.preventDefault();
          return;
        default:
          // A printable key means the user has started typing a search. Give the
          // field its focus back and let the character through to it —
          // deliberately no `preventDefault`.
          if (bare && event.key.length === 1) onLeave();
          return;
      }
    },
    [onLeave, step],
  );

  return (
    // `role="toolbar"` rather than a nav or a plain row: it is a set of controls
    // that share one keyboard focus and are navigated with the arrow keys, which
    // is exactly what the role means.
    //
    // And a drag region, deep: the one row of chrome no setting hides, so with the footer off
    // it is the handle that is always there. The gap between Clear… and Quit and the sync word
    // move the window; the buttons stay buttons, because Tauri's drag script stops at one
    // (`ClipboardSurface`'s field row says how the walk goes).
    <div
      className="dibs-hub-actionbar"
      role="toolbar"
      aria-label="Dibs actions"
      aria-orientation="horizontal"
      onKeyDown={onKeyDown}
      ref={containerRef}
      data-tauri-drag-region="deep"
    >
      <button
        type="button"
        className="dibs-hub-fabtn"
        onClick={onPreferences}
        title={`Open Settings (${preferencesAcceleratorLabel})`}
        aria-keyshortcuts="Meta+Comma"
      >
        {/* "Settings", not "Preferences". macOS renamed the concept in Ventura,
            and everything else here already says settings: the window's own title,
            the `open_settings` command, and the `hotkey.surface.settings` key. One
            word for one thing — two spellings for one window is how a search for
            either finds nothing. */}
        Settings
      </button>
      <button type="button" className="dibs-hub-fabtn" onClick={onAbout}>
        About
      </button>
      {/* The ellipsis is a promise: this one asks first. */}
      <button type="button" className="dibs-hub-fabtn" data-danger onClick={onClear}>
        Clear…
      </button>

      {/* The answer to "is the new version running", before anything is clicked.
          `margin-left: auto` on both this and Quit splits the free space either side
          of it, so the stamp reads as its own thing rather than as part of the
          Clear group — and Quit stays flush at the far end, since nothing follows it
          to absorb the second auto. */}
      {/* Synced, Syncing…, Sync paused, Sync problem — a span, so the walk above and the
          four-button budget below are untouched (`SyncIndicator`). Nothing while sync is off. */}
      <SyncIndicator />
      {build !== null && (
        // Not a handle: the stamp is `user-select: text`, there to be copied into a bug report,
        // and a press that moved the window could never start a selection.
        <span className="dibs-hub-build" title={build.detail} data-tauri-drag-region="false">
          {build.text}
        </span>
      )}

      {/* Quit is pushed to the far end rather than sitting next to Clear. Two
          reasons, and the first is the serious one: the destructive control and
          the one that closes the app should not be adjacent targets. The second
          is that Quit is last, after a gap, in every Mac menu there has ever
          been. */}
      <button
        type="button"
        className="dibs-hub-fabtn dibs-hub-fabtn-end"
        onClick={onQuit}
        title={`Quit Dibs (${quitAcceleratorLabel})`}
        aria-keyshortcuts="Meta+Q"
      >
        Quit
      </button>
    </div>
  );
}
