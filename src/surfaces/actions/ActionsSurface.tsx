/**
 * The `?surface=actions` route — `ActionsPanel` with its noun resolved from the
 * URL.
 *
 * ## Why this is thin
 *
 * In production the ⌘K panel is an **overlay inside the panel that raised it**,
 * mounted as `<ActionsPanel variant="overlay" target={{ type: 'clip', clip }} />`
 * with the clip passed straight down — no id round trip, no window. It is an
 * overlay rather than a fourth window because a fourth window needs a fourth
 * `SurfaceId`, and `SurfaceId` is a frozen §5 contract; an overlay costs a route
 * and a stylesheet instead of a spec revision.
 *
 * This component exists so the panel is reachable and reviewable on its own at
 * `http://localhost:1420/?surface=actions`, which is how every other Dibs
 * surface is developed.
 *
 * | Query param   | Effect                                                    |
 * |---------------|-----------------------------------------------------------|
 * | `clip=<id>`   | That clip is the noun                                     |
 * | `clip=none`   | No noun — query and global actions only                   |
 * | *(absent)*    | The newest clip, which is what `⌘V` would have pasted      |
 * | `host=<id>`   | Which surface Esc hides. Defaults to `clipboard`           |
 */
import { useEffect, useState } from 'react';
import { ActionsPanel } from './ActionsPanel';
import { getClip, hideHostSurface, newestClip } from './actionsIpc';
import type { ActionTarget } from './types';

const NO_TARGET: ActionTarget = { type: 'none' };

function param(name: string): string | null {
  if (typeof window === 'undefined') return null;
  return new URLSearchParams(window.location.search).get(name);
}

export function ActionsSurface() {
  const [target, setTarget] = useState<ActionTarget>(NO_TARGET);

  useEffect(() => {
    let live = true;
    const requested = param('clip');

    if (requested === 'none') return;

    // Defaulting to the newest clip rather than to nothing: a panel opened with
    // no selection still has an obvious noun — the thing you last copied, which
    // is what ⌘V would have pasted. The noun chip names it, so the object of the
    // verb is never a guess.
    const pending = requested === null ? newestClip() : getClip(requested);

    void pending
      .then((clip) => {
        if (live && clip) setTarget({ type: 'clip', clip });
      })
      .catch((err: unknown) => {
        // Not fatal: the panel is still useful for query and global actions, and
        // an error screen would be a worse answer than a smaller list.
        console.debug('[actions] could not resolve the target clip', err);
      });

    return () => {
      live = false;
    };
  }, []);

  return (
    <ActionsPanel
      target={target}
      variant="surface"
      onClose={() => {
        // The overlay's host owns the window. Standalone, there is nothing to
        // hide in a browser tab and `hide_surface` degrades to a debug log.
        void hideHostSurface(param('host') ?? 'clipboard');
      }}
    />
  );
}
