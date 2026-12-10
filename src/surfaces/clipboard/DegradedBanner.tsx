/**
 * The paste-back-unavailable banner.
 *
 * Spec §10, first row of the table: "Accessibility not granted → visible banner
 * + degraded copy-only mode. Never a silent no-op." Without Accessibility,
 * Dibs can still put a clip on the pasteboard — it just cannot press ⌘V for
 * you. That is a usable product with one missing step, and the user has to be
 * told which step, or they conclude the app is broken.
 *
 * Two sentences, because there are two reasons and only one of them is a
 * permission. A layout with no `v` — `com.apple.keylayout.Turkmen` ships with
 * macOS and the Turkmen alphabet has none — has no ⌘V to send, so the message
 * **names the layout** and offers the two things that would help. Sending that
 * user to Privacy & Security would be the §1.1 defect in a new costume:
 * instructions that cannot work, for a grant they already have.
 *
 * The permission sentence also covers the grant that is there and does not apply.
 * macOS grants Accessibility per *code signature*, so a development build, or a copy
 * signed differently, can sit switched on in the list while this copy is refused —
 * and "enable Dibs" reads as nonsense to a user looking at Dibs, enabled. Removing
 * that entry with − and adding this copy with + is the step that fixes it.
 *
 * Non-modal on purpose: it sits above the search field, steals no focus, and
 * blocks nothing. `role="status"` rather than `alert` for the same reason — the
 * panel is still fully usable.
 */
import type { PasteState } from './usePasteReadiness';

export interface DegradedBannerProps {
  /**
   * Drawn for the two failure modes only. `unknown` is not an accusation, and
   * `ready` has nothing to say — a banner is a claim about the machine, so it stays
   * off until the machine has answered.
   */
  readonly state: PasteState;
}

export function DegradedBanner({ state }: DegradedBannerProps) {
  if (state.kind === 'ready' || state.kind === 'unknown') return null;

  return (
    <div className="dibs-hub-banner" role="status">
      <span className="dibs-hub-banner-mark" aria-hidden>
        !
      </span>
      {state.kind === 'accessibilityDenied' ? (
        <span>
          {/*
            `{' '}` is load-bearing, not formatting. JSX collapses a newline between two TEXT
            segments into a space, but STRIPS one between an element and the text after it — so
            `</kbd>` ending this line and `yourself` starting the next shipped as `⌘Vyourself`,
            and a user reported it from the running app. The layout branch below is unaffected
            only because every element/text boundary in it happens to sit on one line, which is
            luck rather than care: keep the explicit space whenever a `<kbd>` ends a line.
          */}
          <strong>Paste-back is off.</strong> <kbd>↵</kbd> copies the clip; press <kbd>⌘V</kbd>{' '}
          yourself to paste it. Enable Dibs under System Settings › Privacy &amp; Security ›
          Accessibility to restore it. If Dibs is already on there, that entry is another copy’s —
          a development build, or one signed differently — so select it, remove it with <kbd>−</kbd>,
          and add this copy with <kbd>+</kbd>.
        </span>
      ) : (
        <span>
          <strong>Paste-back is off on the {state.layout} keyboard layout.</strong> No key on it
          types <kbd>v</kbd>, so there is no <kbd>⌘V</kbd> for Dibs to press — this is not a
          permission, and granting one will not change it. <kbd>↵</kbd> still copies the clip:
          paste it from the app’s Edit menu, or switch to a layout that has a <kbd>v</kbd>.
        </span>
      )}
    </div>
  );
}
