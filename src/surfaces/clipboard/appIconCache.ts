/**
 * The application icons this process has already been handed.
 *
 * ## Why this is a module of its own, with no imports
 *
 * It belongs with `appIcon` in `launcherIpc`, and it cannot live there. The test double
 * has to be able to empty it — a cache that survived `resetFake` would let one test's
 * fetch satisfy the next test's assertion that a row *asked* — and `testing.ts` is the
 * module that `vi.mock('../../ipc/client')` swaps in. So `testing.ts` importing
 * `launcherIpc` is a genuine cycle: `testing.ts` → `launcherIpc` → `ipc/client` →
 * `testing.ts`. It does not merely look untidy; it hangs vitest before the first test
 * reports, which is how it was found.
 *
 * A type-only import would have been erased and caused nothing. This one is a value, so
 * the cycle is real. Keeping the `Map` in a leaf module with **zero imports** is what
 * breaks it, and the rule to keep is in the first line: nothing may be imported here.
 *
 * ## Three states, and the third is the one that matters
 *
 * `undefined` — never asked. `null` — asked, and Rust had nothing. A string — the icon.
 * A row holding `null` must draw its glyph and ask *nothing*, which is why "not present"
 * and "present and null" cannot be collapsed: `Map::get` answers both with `undefined`
 * unless the `null` was stored deliberately, and `appIcon` stores it deliberately.
 *
 * Icons are immutable for the life of the process, so there is no invalidation path and
 * no eviction. A bundle whose icon changed while Dibs was running is not a case worth a
 * cache key for, and the whole table is one small data URL per installed application
 * (~7 KB each measured, ~0.94 MiB for all 140 on this machine) — and only for the rows
 * that were actually drawn.
 */
const held = new Map<string, string | null>();

/**
 * The icon already held for `id`, or `undefined` for "never asked".
 *
 * Synchronous on purpose. `AppIcon` reads it as its `useState` initialiser so a row
 * scrolling back into `VirtualList`'s window paints its real icon on the *first* render.
 * That is the half of the fix a cache behind a promise cannot do: an already-resolved
 * promise still costs one render showing the fallback glyph, which is the flash.
 */
export function cachedAppIcon(id: string): string | null | undefined {
  return held.get(id);
}

/** Remember one answer. Called only by `launcherIpc::appIcon`. */
export function rememberAppIcon(id: string, icon: string | null): void {
  held.set(id, icon);
}

/**
 * Forget every held icon.
 *
 * Exists for the test doubles, which is stated rather than hidden — see the header.
 * `resetFake` calls it. Nothing in the app does.
 */
export function clearAppIconCache(): void {
  held.clear();
}
