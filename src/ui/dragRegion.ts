/**
 * Drag regions: Tauri's rule for which press moves the window, and the two things its script
 * leaves to the page.
 *
 * Every webview gets Tauri's drag script (`tauri-2.11.5/src/window/scripts/drag.js`, added by the
 * window plugin). On `document`, it walks a left press's composed path, and a press in a
 * `data-tauri-drag-region` asks Rust to `start_dragging`. `isClickableElement` and `isDragRegion`
 * below are that walk, copied at **Tauri 2.11.5** (`src-tauri/Cargo.lock`) and changed only into
 * TypeScript — re-copy them when Tauri moves. The values the attribute takes:
 *
 * | value | means |
 * |---|---|
 * | bare, or `"true"` | only a press on this very element drags |
 * | `"deep"` | a press anywhere in the subtree drags — except on a control, which blocks it |
 * | `"false"` | nothing here, or under it, drags |
 *
 * ## What the script leaves undone, and `installDragRegionGuards` does
 *
 * **A second press.** The script cancels the first press of a click (it becomes the drag), but on
 * macOS it returns from the second without cancelling it, and it ignores a third. The browser then
 * does what a press on text does: it moves the focus out of the field and selects a word. So a
 * double-click on the footer left the search field without the keyboard — the next keys typed
 * nowhere and ↵ pasted the top row — and the note body and Ask's composer the same (re-check of
 * fx-drag, 2026-10-30, #10). Every press after the first in a drag region is cancelled here.
 *
 * **The double-click's mouse-up.** On it the script invokes `internal_toggle_maximize`, which every
 * capability denies (`tests/architecture.rs`, `a_double_click_on_the_chrome_cannot_resize_a_window`
 * says why), so each double-click on the chrome left an unhandled rejection. That mouse-up stops
 * here, on `<html>`: after React, whose listeners are on the root below it — a sticky folds on this
 * very mouse-up (`StickySurface`) — and before the script, on `document` above it.
 */

const TAURI_DRAG_REGION_ATTR = 'data-tauri-drag-region';
const CLICKABLE_TAGS = new Set(['A', 'BUTTON', 'INPUT', 'SELECT', 'TEXTAREA', 'LABEL', 'SUMMARY']);
const INTERACTIVE_ROLES = new Set([
  'button',
  'link',
  'menuitem',
  'tab',
  'checkbox',
  'radio',
  'switch',
  'option',
]);

/** drag.js `isClickableElement`, Tauri 2.11.5. */
export function isClickableElement(el: HTMLElement): boolean {
  return (
    CLICKABLE_TAGS.has(el.tagName) ||
    (el.hasAttribute('contenteditable') && el.getAttribute('contenteditable') !== 'false') ||
    (el.hasAttribute('tabindex') && el.getAttribute('tabindex') !== '-1') ||
    INTERACTIVE_ROLES.has(el.getAttribute('role') ?? '')
  );
}

/** drag.js `isDragRegion`, Tauri 2.11.5: the walk from the pressed element upward. */
export function isDragRegion(composedPath: readonly EventTarget[]): boolean {
  for (const el of composedPath) {
    if (!(el instanceof HTMLElement)) continue;

    const attr = el.getAttribute(TAURI_DRAG_REGION_ATTR);

    // clickable without explicit drag region → blocks drag
    if (isClickableElement(el) && attr === null) return false;
    // no attr → keep walking up
    if (attr === null) continue;
    // explicitly disabled
    if (attr === 'false') return false;
    // subtree drag — any descendant triggers
    if (attr === 'deep') return true;
    // bare or "true" attr — only direct clicks on this element
    if (attr === '' || attr === 'true') return el === composedPath[0];
  }

  return false;
}

/**
 * Cancel every press after the first in a drag region, and stop a double-click's mouse-up there
 * before Tauri's script sees it. Installed once per webview (`main.tsx`); returns its removal.
 */
export function installDragRegionGuards(doc: Document = document): () => void {
  const html = doc.documentElement;
  const onDown = (event: MouseEvent) => {
    if (event.button !== 0 || event.detail < 2) return;
    if (!isDragRegion(event.composedPath())) return;
    // Keeps the focus where it was and selects nothing. A control blocks the walk above, so a
    // double-click in a field still selects its word.
    event.preventDefault();
  };
  const onUp = (event: MouseEvent) => {
    // Exactly the script's condition (`detail === 2`), so no other mouse-up is touched.
    if (event.button !== 0 || event.detail !== 2) return;
    if (!isDragRegion(event.composedPath())) return;
    event.stopPropagation();
  };
  html.addEventListener('mousedown', onDown);
  html.addEventListener('mouseup', onUp);
  return () => {
    html.removeEventListener('mousedown', onDown);
    html.removeEventListener('mouseup', onUp);
  };
}
