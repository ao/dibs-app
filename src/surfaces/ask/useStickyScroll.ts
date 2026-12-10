import { useCallback, useEffect, useRef, useState, type RefObject } from 'react';

/**
 * How far from the bottom still counts as "at the bottom".
 *
 * Not zero: sub-pixel layout, a partially visible last line, and the browser's
 * own rounding mean an element the user has scrolled fully down often reports a
 * remainder of one or two pixels. Zero here would read that as "the user scrolled
 * up" and silently stop following the stream.
 */
const BOTTOM_SLACK_PX = 24;

export interface ScrollMetrics {
  scrollTop: number;
  scrollHeight: number;
  clientHeight: number;
}

/** Pure, so the one rule that matters is testable without a layout engine. */
export function isAtBottom(m: ScrollMetrics, slack = BOTTOM_SLACK_PX): boolean {
  return m.scrollHeight - m.scrollTop - m.clientHeight <= slack;
}

export interface StickyScroll {
  /** False once the user has scrolled up — show a "jump to latest" affordance. */
  pinned: boolean;
  jumpToLatest: () => void;
}

/**
 * Follow a growing element, and stop the moment the user scrolls up.
 *
 * Autoscroll that cannot be escaped is the most-complained-about behaviour in
 * every streaming chat UI: scrolling back to re-read the paragraph that just went
 * past gets yanked away by the next token. So the invariant is the user's, not
 * ours — we follow only while they are already at the bottom, and going back
 * there re-arms it.
 */
export function useStickyScroll<T extends HTMLElement>(ref: RefObject<T | null>, watch: unknown): StickyScroll {
  const [pinned, setPinned] = useState(true);
  const pinnedRef = useRef(true);

  const setPinnedBoth = useCallback((next: boolean) => {
    if (pinnedRef.current === next) return;
    pinnedRef.current = next;
    setPinned(next);
  }, []);

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const onScroll = (): void => setPinnedBoth(isAtBottom(el));
    el.addEventListener('scroll', onScroll, { passive: true });
    return () => el.removeEventListener('scroll', onScroll);
  }, [ref, setPinnedBoth]);

  useEffect(() => {
    const el = ref.current;
    if (!el || !pinnedRef.current) return;
    el.scrollTop = el.scrollHeight;
  }, [ref, watch]);

  const jumpToLatest = useCallback(() => {
    const el = ref.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
    setPinnedBoth(true);
  }, [ref, setPinnedBoth]);

  return { pinned, jumpToLatest };
}
