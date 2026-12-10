/**
 * The "another app already owns that chord" banner.
 *
 * ## Why this is worth a banner rather than a log line
 *
 * Global hotkey registration is first-come-first-served, and **every new user of Dibs
 * is a switcher**: Raycast, Alfred, Spotlight or Maccy is still installed and still holding
 * the chord. Rust already knew — `bind_all_from_settings` has always returned its
 * failures — and the only consumer was `tracing::error!`, which the person pressing the
 * dead key cannot read.
 *
 * The result was the worst first impression an app of this kind can make: it launches,
 * looks finished, and does nothing when you press the key it just told you to press.
 * Tinycast ships the identical bug (its `OSStatus` goes to an `NSLog`) and its users
 * report it as "the hotkey doesn't work" rather than as a conflict, which is exactly the
 * misdiagnosis a silent failure produces.
 *
 * ## Shape
 *
 * `role="status"`, above the field, steals no focus, blocks nothing — the same rules as
 * `DegradedBanner`, because it is the same kind of fact: one thing is unavailable and
 * the rest of the app works. It names **the chord**, so the user recognises what they
 * pressed, and offers the one action that fixes it.
 */
import type { HotkeyConflict } from '@dibs/api';
import { formatAccelerator } from './accelerator';

export interface HotkeyConflictBannerProps {
  readonly conflicts: readonly HotkeyConflict[];
  /** Open Settings at Hotkeys, where the chord can be changed. */
  readonly onFix: () => void;
}

export function HotkeyConflictBanner({ conflicts, onFix }: HotkeyConflictBannerProps) {
  if (conflicts.length === 0) return null;

  // The first one, not all of them. Two dead chords is not twice the information — it is
  // the same remedy — and a banner that grows to three lines starts covering the list it
  // sits above. The Hotkeys pane is where the full set belongs.
  const first = conflicts[0]!;
  const more = conflicts.length - 1;

  return (
    <div className="dibs-hub-banner" role="status">
      <span className="dibs-hub-banner-mark" aria-hidden>
        !
      </span>
      <span>
        <strong>
          <kbd>{formatAccelerator(first.accelerator)}</kbd> is taken.
        </strong>{' '}
        Another app registered it first, so it will not open {surfaceName(first.surface)}.
        {more > 0 && ` ${more} other shortcut${more === 1 ? '' : 's'} too.`}{' '}
        <button type="button" className="dibs-hub-banner-action" onClick={onFix}>
          Pick another
        </button>
      </span>
    </div>
  );
}

/**
 * What to call the surface in a sentence.
 *
 * Not `SurfaceId` verbatim: "it will not open Clipboard" reads like a proper noun for a
 * thing the user has never been shown by that name. The window is "Dibs"; what differs
 * is which part of it the chord was going to open.
 */
function surfaceName(surface: HotkeyConflict['surface']): string {
  switch (surface) {
    case 'clipboard':
      return 'Dibs';
    case 'ask':
      return 'Ask';
    case 'settings':
      return 'Settings';
  }
}
