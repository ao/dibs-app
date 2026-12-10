import React from 'react';
import ReactDOM from 'react-dom/client';
import { ClipboardSurface } from './surfaces/clipboard/ClipboardSurface';
import { requestedMode } from './surfaces/clipboard/modes';
import { AskSurface } from './surfaces/ask/AskSurface';
import { SettingsSurface } from './surfaces/settings/SettingsSurface';
import { ActionsSurface } from './surfaces/actions/ActionsSurface';
import { StickySurface } from './surfaces/stickies/StickySurface';
import { ErrorBoundary, WindowFallback } from './ui/ErrorBoundary';
import { installDragRegionGuards } from './ui/dragRegion';
import './ui/tokens.css';

/**
 * One bundle, N surfaces — and the clipboard surface is the hub the others are
 * modes of.
 *
 * Each Tauri window loads `index.html?surface=<id>` (see tauri.conf.json), so
 * the surfaces share a build and a design system while staying independent
 * React trees. In a plain browser (`npm run dev:web`) the parameter defaults to
 * the clipboard surface; append `?surface=ask` to work on Ask instead.
 *
 * ## Two of these entries are windows, and two are dev routes
 *
 * `clipboard` and `settings` are real windows. `ask` and `actions` are not, any
 * more: Ask is now **⌘3 inside the clipboard window** and the ⌘K panel is an
 * overlay inside whichever panel raised it, because either as a window of its own
 * would need its own `SurfaceId` and `SurfaceId` is frozen (spec §5). Both keep
 * their route here so they can still be developed and screenshotted standalone
 * against `npm run dev:web` — the shape of a 640px Ask is a thing worth being
 * able to look at on its own, and `?surface=clipboard&mode=ask` is a different
 * question from `?surface=ask`.
 *
 * This file is orchestrator-owned. Streams own their own surface directory.
 */
const SURFACES = {
  clipboard: ClipboardSurface,
  // A dev route: ⌥Space shows the clipboard window in Ask mode now. Kept because
  // Ask is self-contained enough to develop on its own, and because rendering it
  // standalone is how a regression in the hub is told apart from one in Ask.
  ask: AskSurface,
  settings: SettingsSurface,
  // A dev route only. The ⌘K panel ships as an overlay *inside* its host
  // surface, not as a fourth window — a window would need a fourth `SurfaceId`,
  // and `SurfaceId` is frozen (spec §5). This entry exists so the panel can be
  // developed and screenshotted standalone against `npm run dev:web`.
  actions: ActionsSurface,
  // A window per sticky, made at run time by `src-tauri/src/stickies/commands.rs` with
  // `?surface=sticky&note=<id>` — not a `SurfaceId`, which stays frozen: a sticky is no panel.
  sticky: StickySurface,
} as const;

type Surface = keyof typeof SURFACES;

function param(name: string): string | null {
  return new URLSearchParams(window.location.search).get(name);
}

function currentSurface(): Surface {
  const raw = param('surface');
  return raw !== null && raw in SURFACES ? (raw as Surface) : 'clipboard';
}

/**
 * `?mode=` — which mode the hub opens in, for `npm run dev:web` only.
 *
 * Validated by the hub rather than here (`requestedMode`, one implementation
 * shared with the `surface:shown` payload), so an unknown value falls back to the
 * default in exactly the way an unknown value from Rust does. In the app the
 * parameter is absent: Rust decides the mode per hotkey and says so in the event.
 */
const mode = requestedMode({ mode: param('mode') }) ?? undefined;

const surface = currentSurface();

// Surfaces differ in shape — a 450×800 panel, a 640×480 composer, a settings
// window — so the attribute lets `tokens.css` scope anything that must vary
// without a component needing to know which surface it is in.
document.documentElement.dataset.surface = surface;

// Every window's drag regions — the panel's chrome, a sticky's header — get what Tauri's drag
// script leaves undone: a second press keeps the focus where it was, and a double-click's
// mouse-up never asks for the zoom every capability denies (`ui/dragRegion.ts`).
installDragRegionGuards();

const Surface = SURFACES[surface];

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    {/* The last boundary. Without one, any render error anywhere unmounted the whole root
        and left a blank always-on-top panel; the parts that can fail have boundaries of
        their own, and this is what is left when one of them did not catch it. */}
    <ErrorBoundary
      name="the window"
      fallback={({ error }) => <WindowFallback surface={surface} error={error} />}
    >
      {/* The hub is the one surface with an opening mode, so it is the one surface
          instantiated by name. Every other route takes no props at all. */}
      {surface === 'clipboard' ? <ClipboardSurface initialMode={mode} /> : <Surface />}
    </ErrorBoundary>
  </React.StrictMode>,
);
