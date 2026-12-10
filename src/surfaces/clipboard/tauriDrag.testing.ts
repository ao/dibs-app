/**
 * Tauri's own drag script, for tests: what a press on an element does to the window.
 *
 * The window is moved by a script Tauri injects into every webview, not by anything in `src/`:
 * `tauri-2.11.5/src/window/scripts/drag.js`, added by the window plugin (`window/plugin.rs`,
 * `init`). It listens on `document` for a left press, walks the press's composed path, and asks
 * Rust to `start_dragging` when the walk says "drag region". So whether the panel can be moved
 * from a place is a property of the DOM *and of that walk*, and a test that only looked for the
 * attribute would pass for a footer whose every pixel is a `<span>` — which is what shipped
 * (FX-DRAG, 2026-10-30: "it stays where it has opened and it can be resized only").
 *
 * The walk itself — `isClickableElement` and `isDragRegion`, copied from that file at **Tauri
 * 2.11.5** — has one home, `src/ui/dragRegion.ts`, which the page's own guards use too; it is
 * re-exported here. What this file adds is the script's two listeners, recording what they would
 * invoke, so a test can press the DOM and see whether the window would move.
 *
 * Not a `*.test.ts` file, so vitest does not collect it.
 */

import { isDragRegion } from '../../ui/dragRegion';

export { isClickableElement, isDragRegion } from '../../ui/dragRegion';

/**
 * The composed path a press on `el` would have: the element, its ancestors, the document and the
 * window. The panel draws no shadow roots, so this is exactly what `Event.composedPath()` returns
 * during the dispatch — without dispatching, which would run the rows' own `mousedown` handlers.
 */
export function pressPath(el: Element): EventTarget[] {
  const path: EventTarget[] = [];
  for (let node: Node | null = el; node !== null; node = node.parentNode) path.push(node);
  if (el.ownerDocument.defaultView !== null) path.push(el.ownerDocument.defaultView);
  return path;
}

/** Whether a press on `el` would move the window, by Tauri's walk alone. */
export function dragsByPath(el: Element): boolean {
  return isDragRegion(pressPath(el));
}

/**
 * The two commands the script invokes, as `plugin:window|<name>`: Tauri's window plugin's, not
 * Dibs's. Named once here, and by these names in the tests, so `tests/ipc_contract.rs` — which
 * reads a quoted name passed to a call as a command the front end invokes — does not count a test
 * double's record of Tauri's own calls, or an assertion about one, as an unregistered Dibs
 * command.
 */
export const START_DRAGGING = 'start_dragging';
export const TOGGLE_MAXIMIZE = 'internal_toggle_maximize';

/** What the script asked Rust for, in order. */
export interface DragScript {
  readonly invoked: string[];
  /** Take the listeners off again. */
  readonly remove: () => void;
}

/**
 * drag.js's two listeners as Tauri installs them on macOS (`osName === 'macos'`), recording the
 * command each would invoke instead of calling `__TAURI_INTERNALS__`.
 *
 * On `document`, in the bubble phase, as the script is: so a React handler that stops a press's
 * propagation (a sheet's scrim does) stops the drag here exactly as it does in the app.
 */
export function installDragScript(doc: Document = document): DragScript {
  const invoked: string[] = [];
  let initialX = 0;
  let initialY = 0;

  const onDown = (e: MouseEvent) => {
    if (e.button === 0 && (e.detail === 1 || e.detail === 2) && isDragRegion(e.composedPath())) {
      // macOS maximization happens on `mouseup`.
      if (e.detail === 2) {
        initialX = e.clientX;
        initialY = e.clientY;
        return;
      }
      e.preventDefault();
      e.stopImmediatePropagation();
      invoked.push(START_DRAGGING);
    }
  };
  const onUp = (e: MouseEvent) => {
    if (
      e.button === 0 &&
      e.detail === 2 &&
      e.clientX === initialX &&
      e.clientY === initialY &&
      isDragRegion(e.composedPath())
    ) {
      invoked.push(TOGGLE_MAXIMIZE);
    }
  };
  doc.addEventListener('mousedown', onDown);
  doc.addEventListener('mouseup', onUp);
  return {
    invoked,
    remove: () => {
      doc.removeEventListener('mousedown', onDown);
      doc.removeEventListener('mouseup', onUp);
    },
  };
}

/**
 * Press `el` with the left button, once, through the real DOM — React's handlers included — and
 * say whether the installed script started a window drag.
 */
export function pressStartsDrag(script: DragScript, el: Element): boolean {
  const before = script.invoked.length;
  el.dispatchEvent(
    new MouseEvent('mousedown', { bubbles: true, cancelable: true, composed: true, button: 0, detail: 1 }),
  );
  return script.invoked.slice(before).includes(START_DRAGGING);
}

/**
 * The React handlers on `el` that wait for a click — `onClick`, `onDoubleClick` — read from the
 * props React keeps on the node. A press that moves the window never becomes a click (the drag
 * takes the mouse-up), so one of these inside a drag region, on anything that is not a control
 * Tauri's walk stops at, is a control that silently does nothing (AGENTS.md §1.1; re-check of
 * fx-drag, #23).
 */
export function clickHandlersOn(el: Element): string[] {
  const key = Object.keys(el).find((name) => name.startsWith('__reactProps$'));
  if (key === undefined) return [];
  const props = (el as unknown as Record<string, Record<string, unknown> | undefined>)[key] ?? {};
  return ['onClick', 'onDoubleClick'].filter((name) => typeof props[name] === 'function');
}

/**
 * Whether the press `dispatch` makes is cancelled once every listener has had it — Tauri's
 * script, the page's guards and React's — read on `window` in the bubble phase, the last place it
 * reaches. A cancelled press is one the browser does nothing with: no focus move, no selection.
 */
export function watchPresses(win: Window = window): { readonly presses: { detail: number; cancelled: boolean }[]; readonly remove: () => void } {
  const presses: { detail: number; cancelled: boolean }[] = [];
  const onDown = (e: MouseEvent) => presses.push({ detail: e.detail, cancelled: e.defaultPrevented });
  win.addEventListener('mousedown', onDown);
  return { presses, remove: () => win.removeEventListener('mousedown', onDown) };
}
