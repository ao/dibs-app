/**
 * Whether paste-back is possible right now, and if not, which of the two reasons.
 *
 * Spec §10: "Accessibility not granted → visible banner + degraded copy-only
 * mode. Never a silent no-op." A synthetic ⌘V that goes nowhere is
 * indistinguishable from a broken app, so this is the one permission the
 * clipboard surface has to surface itself.
 *
 * ## Two failure modes, not one
 *
 * This used to ask `accessibility_granted` and get a boolean, which could only
 * describe one of them. The other is a keyboard layout with no `v` on any key:
 * `com.apple.keylayout.Turkmen` ships with macOS and the Turkmen alphabet has no
 * `v`, so there is no ⌘V to send and **no permission that would change that**.
 * `paste_readiness` carries both facts, and the banner has a sentence for each —
 * "paste failed" would send a Turkmen user hunting for a grant they already have
 * (§1.1).
 *
 * Four states, not two. `unknown` exists because "we could not ask" is not the
 * same as "the answer is no" — claiming paste is broken when the command merely
 * failed would be its own false alarm.
 *
 * ## When it re-reads
 *
 * On mount; on `perm:accessibility-changed`, because macOS does not require a
 * relaunch to honour a grant and neither do we; and on every `surface:shown` for
 * this surface, because **a layout switch is one ⌘Space away** and nothing
 * announces it to the webview. That last one is the difference between proactive
 * and proactive-once: without it a user who switched away from Turkmen would keep
 * reading a banner that is no longer true, which is the same defect pointed the
 * other way.
 */
import { useCallback, useEffect, useState } from 'react';
import type { PasteReadiness } from '@dibs/api';
import { invoke } from '../../ipc/client';
import { onDibsEvent } from '../../ipc/events';

export type PasteState =
  | { readonly kind: 'ready' }
  | { readonly kind: 'accessibilityDenied' }
  | { readonly kind: 'layoutHasNoV'; readonly layout: string }
  | { readonly kind: 'unknown' };

/**
 * Which of the two failures the banner says when both are true.
 *
 * **The layout wins, and this is a judgement rather than an ordering accident.** A
 * layout with no `v` is the failure that granting Accessibility will not fix, so
 * leading with the permission would send the user to System Settings and leave
 * paste-back exactly as broken when they came back — §1.1's defect in a new
 * costume, a control that cannot work behind instructions that do not help. The
 * grant is still reported honestly, by the Permissions pane, which is the screen
 * whose subject it is.
 *
 * Pure, and exported, because the precedence is the decision in this file and the
 * rest is plumbing.
 */
export function pasteStateFrom(report: PasteReadiness): PasteState {
  if (report.layoutWithoutV !== null) {
    return { kind: 'layoutHasNoV', layout: report.layoutWithoutV };
  }
  return report.accessibility ? { kind: 'ready' } : { kind: 'accessibilityDenied' };
}

/**
 * Dev-only override so the degraded banners can be seen in `npm run dev:web`
 * (`?a11y=denied`, `?a11y=nov` for the layout refusal). Stripped from production
 * builds by `import.meta.env.DEV`, because a URL parameter that changes a
 * permission claim has no business shipping.
 */
function devOverride(): PasteState | null {
  if (!import.meta.env.DEV || typeof window === 'undefined') return null;
  const value = new URLSearchParams(window.location.search).get('a11y');
  if (value === 'denied' || value === '0' || value === 'false') {
    return { kind: 'accessibilityDenied' };
  }
  if (value === 'granted' || value === '1' || value === 'true') return { kind: 'ready' };
  // Named after the fact rather than after a keyboard, so the harness exercises the
  // *shape* of the message. Turkmen is the real layout and the one worth reading.
  if (value === 'nov') return { kind: 'layoutHasNoV', layout: 'Turkmen' };
  return null;
}

export function usePasteReadiness(): PasteState {
  const [state, setState] = useState<PasteState>(() => devOverride() ?? { kind: 'unknown' });

  const read = useCallback(() => {
    let live = true;

    invoke<PasteReadiness>('paste_readiness')
      .then((report) => {
        if (live) setState(pasteStateFrom(report));
      })
      .catch((err: unknown) => {
        // Deliberately stays `unknown`: the panel must not accuse the user of a
        // missing permission because an IPC call failed.
        if (live) setState({ kind: 'unknown' });
        console.warn('[clipboard] paste_readiness unavailable — paste-back status unknown.', err);
      });

    return () => {
      live = false;
    };
  }, []);

  useEffect(() => {
    if (devOverride() !== null) return;
    return read();
  }, [read]);

  // The user can grant the permission with the panel open; macOS does not
  // require a relaunch, so neither do we.
  useEffect(() => {
    if (devOverride() !== null) return;
    let live = true;
    let unlisten: (() => void) | undefined;

    void onDibsEvent('perm:accessibility-changed', ({ granted }) => {
      setState((prev) => {
        // Merged, not re-read. The payload is authoritative about the grant and silent
        // about the layout, so a round trip prompted by the event could come back
        // disagreeing with it. A layout refusal already on screen therefore survives a
        // grant landing, which is correct — the ⌘V it cannot send is still unsendable.
        if (prev.kind === 'layoutHasNoV') return prev;
        return granted ? { kind: 'ready' } : { kind: 'accessibilityDenied' };
      });
    }).then((off) => {
      if (live) unlisten = off;
      else off();
    });

    return () => {
      live = false;
      unlisten?.();
    };
  }, []);

  // Re-read as the panel comes back, because the layout can have changed while it was
  // hidden and there is no event for that. Two framework calls on a path that runs at
  // human speed — `LayoutCache` is built to be asked (`platform/macos/keylayout.rs`).
  useEffect(() => {
    if (devOverride() !== null) return;
    let disposed = false;
    let off: (() => void) | null = null;
    let cancelPending: (() => void) | null = null;

    void onDibsEvent('surface:shown', (payload) => {
      if (payload.surface !== 'clipboard') return;
      cancelPending?.();
      cancelPending = read();
    }).then((unsubscribe) => {
      if (disposed) unsubscribe();
      else off = unsubscribe;
    });

    return () => {
      disposed = true;
      off?.();
      cancelPending?.();
    };
  }, [read]);

  return state;
}
