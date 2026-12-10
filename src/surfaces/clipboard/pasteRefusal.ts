/**
 * A paste that was refused after the copy — what `paste_clip` and `paste_structure` both reject
 * with when the text is on the clipboard and no ⌘V was pressed — told apart from a failure.
 *
 * Moved out of `ClipboardSurface.tsx` unchanged, so the "Paste table as…" preview
 * (`actions/StructurePreview.tsx`) says the same true thing as the list: both commands end in
 * the same `deliver`, so they refuse in the same words.
 */
import type { PasteState } from './usePasteReadiness';

/**
 * The sentence for "↵ copied it; the ⌘V is yours", kept in one place because
 * `DegradedBanner` makes the same promise and the two must not drift. The banner
 * says *"↵ copies the clip; press ⌘V yourself to paste it"*; this is what the user
 * reads immediately after pressing ↵, and a user who is told one thing by the
 * banner and another by the toast learns to trust neither.
 */
export const COPIED_PRESS_IT_YOURSELF = 'Copied — press ⌘V to paste it yourself.';

/** A changed front application needs a different instruction: do not paste where you are now. */
export const TARGET_CHANGED_AFTER_COPY =
  'Copied, not pasted — the application in front changed. Return to the application you meant to paste into, then press ⌘V.';

/** The layout reason, which names the layout because naming it *is* the message (§1.1). */
export function copyOnlyMessage(layout: string): string {
  return `Copied — the ${layout} layout has no v to press, so paste it from the app’s Edit menu.`;
}

/**
 * Was this rejection a *refusal to press ⌘V*, rather than a failure to copy?
 *
 * `ipc::commands::paste_clip` writes the flavours to the pasteboard and marks the
 * change count, and **only then** calls `state.paster.paste()`, propagating its
 * error with `?`. So both of the paster's refusals reach the renderer as a
 * rejected promise *after the clip is already on the clipboard*:
 *
 * | Rust | `Display` recognised here |
 * |---|---|
 * | `PlatformError::AccessibilityDenied` | `accessibility permission not granted` |
 * | `PlatformError::PasteKeyUnavailable(layout)` | `no key on the <layout> keyboard layout types "v"…` |
 *
 * Design §10's first row prescribes *"visible banner + degraded copy-only mode"* for
 * the first of those. A red "Paste failed" is neither, and it is **false** about the
 * copy — which is what the user reported.
 *
 * ## Matching on the message is a wire contract, and it is the wrong one
 *
 * `paste_clip` returns `Result<(), String>`, so the renderer has a sentence and no
 * code. The honest fix is in Rust — a `PasteOutcome { pasted: bool, refusal:
 * Option<Refusal> }` so that "the clip is on the board but no key was sent" is a
 * *success with a caveat* rather than an error, which is what it actually is. That
 * is `src-tauri/` and `contracts.rs`, both outside this lease, so it is reported
 * rather than done. Until then: `includes` rather than equality, so a message a
 * future caller wraps or prefixes still matches, and a sentinel per refusal taken
 * verbatim from `platform/mod.rs` and `platform/macos/paster.rs`.
 *
 * There used to be a third, for secure keyboard entry. It was retired on 2026-10-26:
 * secure keyboard entry stops other processes *observing* keys and does not stop a
 * synthetic ⌘V, so the paster posts it as usual (`MacPaster::post_command_v`).
 */
export function refusedPasteBack(
  err: unknown,
): {
  readonly message: string;
  /**
   * Which toast variant carries it: `info` for all three. The grant and layout refusals
   * have a `DegradedBanner` explaining them on screen; the third has none, but "Copied —
   * press ⌘V" is all of it, and `error` is red. A refusal that needed more words than a
   * toast holds would want `error`, which persists until dismissed.
   */
  readonly variant: 'info' | 'error';
  readonly explains?: PasteState['kind'];
} | null {
  const text = err instanceof Error ? err.message : String(err);

  if (text.includes('accessibility permission not granted')) {
    return { message: COPIED_PRESS_IT_YOURSELF, variant: 'info', explains: 'accessibilityDenied' };
  }

  // The layout's *localised* name comes back inside the message, and it is the only
  // part the user can act on — so it is read from the error rather than from
  // readiness. Readiness would usually agree, but it is read on a different schedule
  // and a layout switched since the last read would make the toast name the old one.
  const layout = /no key on the (.+?) keyboard layout types/.exec(text);
  if (layout !== null) {
    return { message: copyOnlyMessage(layout[1]!), variant: 'info', explains: 'layoutHasNoV' };
  }

  if (text.includes('the application in front changed')) {
    return { message: TARGET_CHANGED_AFTER_COPY, variant: 'info' };
  }

  // Every other refusal that left the clip on the clipboard — Dibs's own panel still had the
  // keyboard when ⌘V was due — ends with this sentence, verbatim from `commands.rs`
  // (`COPIED_NOT_PRESSED`). No banner explains it, and "Copied — press ⌘V" says all of it.
  if (text.includes('the clip is on the clipboard; press ⌘V')) {
    return { message: COPIED_PRESS_IT_YOURSELF, variant: 'info' };
  }

  return null;
}
