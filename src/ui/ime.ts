/**
 * Whether a keystroke belongs to an input method rather than to this app.
 *
 * It lives in `src/ui/` because the design system's `List` asks it on every key, and a
 * primitive must not reach into a surface for its keyboard rule. `surfaces/clipboard/
 * accelerator.ts` re-exports it, so every surface keeps importing its keyboard rules from
 * one place. One home and not two copies: `ActionsPanel` had grown a copy of its own, and
 * it was wrong (`TKT-063`). Its tests are the `isImeKeystroke` block in
 * `src/surfaces/clipboard/accelerator.test.ts`, which reach it through the re-export and so
 * hold that too.
 *
 * ## The bug this function exists to hold
 *
 * "if you press the shortcut to 'name' it, then it doesn't work and instead just
 * adds '~' into the search bar."
 *
 * ⌥N on a US Mac layout is the **tilde dead key**. WebKit hands the press to the input
 * method before the page sees it (below), so by the time the `keydown` arrives the `˜` is
 * already marked text in the field and the event carries `isComposing` — and a keymap that
 * begins `if (event.isComposing) return;` therefore never reaches the chord check. The user
 * gets a `˜` where they asked for a rename. ⌥E, ⌥I, ⌥U and ⌥\` — the layout's other dead
 * keys, and any pin alias on those letters — fail the same way. (⌥P is `π` and ⌥C is `ç`,
 * typed straight through with no composition, which is why they never did.)
 *
 * The blanket guard was right about the thing it was defending: typing Japanese or
 * Chinese in the search field must not fire navigation, because ↑ ↓ ↵ and ⎋ are how
 * you choose a candidate. Every one of those is a **bare** key. So the rule is not
 * "ignore compositions" but *"a composition owns the bare keys, and a chord with ⌘ or ⌥
 * held is still ours — and so is one with ⌃, unless the input method took it"*. The user
 * bound ⌥N deliberately, and a dead key is not a statement of intent that outranks a
 * binding.
 *
 * **Honouring the chord does not take the `˜` back.** The WebKit comment quoted below goes
 * on: *"preventing default handling of keydown and keypress events has no effect on IM
 * input"*. The accent was marked before the keydown existed, so the binding fires and the
 * `˜` stays in the field until the next key resolves it. A ⌥ dead key can be made to work
 * as a chord, but never cleanly — which is why no shipped default is one
 * (`UNUSABLE_DEFAULTS` in `settings/schema.rs`).
 *
 * **⌃ is the one modifier the input method can claim.** Mid-composition the Japanese input
 * method converts the text being composed between its kana and roman forms with ⌃J, ⌃K, ⌃L
 * and ⌃;, and it handles those keys, so WebKit stamps them 229 (below). A ⌃ chord it handled
 * is its own; a ⌃ chord it passed on arrives with its own keyCode and is still the user's
 * binding. ⌘ and ⌥ are never ceded: ⌥ for the dead keys above, ⌘ because a ⌘ chord is the
 * app's command whatever the input method made of the key.
 *
 * ⇧ is not a modifier for this purpose: ⇧ plus a letter is ordinary typing, and
 * ⇧-something is a normal part of composing in several layouts.
 *
 * ## Why `isComposing` alone misses the two keys that matter most
 *
 * WebKit on macOS hands a keystroke to the input method **before** it dispatches the
 * DOM `keydown` — `EventHandler::internalKeyEvent` says so in as many words, *"Run input
 * method in advance of DOM event handling. This may result in the IM modifying the page
 * prior the keydown event"*. So the ↵ that accepts 日本 and the ⎋ that dismisses the
 * candidate window have already ended the composition by the time the page sees them:
 * `compositionend` fires first, and `isComposing` — which `KeyboardEvent.cpp` computes as
 * `editor().hasComposition()` when the event is built — is `false`. Every keymap in this
 * app would then paste the selected row on the commit and hide the panel on the cancel.
 * WebKit bug 165004 is that ordering; the fix that would have reversed it (311717,
 * April 2026) was itself disabled on `main` that June (317127, *"too many regression
 * reports"*), so which order a given macOS ships cannot be assumed and both are handled.
 * The WebKit in macOS 26.7.1 (7624.5.1.11.3) has the legacy order, so this is the case
 * users meet.
 *
 * The one mark WebKit leaves on such a keystroke is its `keyCode`. The same function:
 * *"if an input method handles the event, its keyCode is set to 229 in keydown event"*,
 * written as `CompositionEventKeyCode = 229`, Windows' `VK_PROCESSKEY`. `key` and `code`
 * are copied from the physical key unconditionally (`KeyboardEvent.cpp`), and WebKit
 * does not report UI Events' `key: "Process"`, so the deprecated `keyCode` is the
 * **only** web-visible signal that the input method consumed the key. That is a stated
 * capability gap (`AGENTS.md` §0), not inertia.
 *
 * **Not "ignore the keystroke after `compositionend`"**, which is the other common fix.
 * It is redundant where WebKit marks the key 229, and where WebKit does *not* mark it the
 * input method passed the key on — an input method that commits a syllable and lets the
 * ↵ through, or a ↵ pressed after a candidate was clicked with the mouse — and then the
 * key is the user's. A timer or a "first key after" latch would take it from them.
 */
export function isImeKeystroke(event: {
  readonly isComposing: boolean;
  readonly keyCode: number;
  readonly metaKey: boolean;
  readonly ctrlKey: boolean;
  readonly altKey: boolean;
}): boolean {
  if (event.metaKey || event.altKey) return false;
  if (event.keyCode === IME_PROCESSED_KEY_CODE) return true;
  return event.isComposing && !event.ctrlKey;
}

/**
 * The two signals [`isImeKeystroke`] reads, whatever modifiers are held: a composition is
 * open (`isComposing`), or the input method took this key (`keyCode` 229, above).
 *
 * For the one keymap that must not act mid-composition **even on a ⌘ chord**: ⌘Z in the
 * panel (`surfaces/clipboard/undoDelete.ts`'s `isUndoChord`), which would put a deleted batch
 * back while the candidate window is open. `isImeKeystroke` cedes nothing with ⌘ held, on
 * purpose — a ⌘ chord is the app's command — so ⌘Z cannot ask it, and asks this instead
 * rather than holding a second copy of `229` beside the undo.
 */
export function imeHoldsTheKeyboard(event: {
  readonly isComposing?: boolean;
  readonly keyCode?: number;
}): boolean {
  return event.isComposing === true || event.keyCode === IME_PROCESSED_KEY_CODE;
}

/** WebKit's `CompositionEventKeyCode` — the `keyCode` of a keydown the input method handled. */
const IME_PROCESSED_KEY_CODE = 229;
