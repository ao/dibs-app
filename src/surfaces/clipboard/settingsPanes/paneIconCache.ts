/**
 * The System Settings icons this process has already been handed, by pane.
 *
 * A module of its own **with no imports**, for `appIconCache.ts`' reason: `testing.ts` must empty
 * it between tests, and `testing.ts` is what `ipc/client` is mocked to — so importing it from
 * `settingsPanesIpc.ts`, which imports `ipc/client`, is a cycle that hangs vitest before the first
 * test reports. Nothing may be imported here.
 *
 * `undefined` — never asked; `null` — asked, and Rust had nothing; a string — the icon.
 */
const held = new Map<string, string | null>();

/** A page wears its pane's icon, so an id's pane half is the key. */
export function paneKey(id: string): string {
  const hash = id.indexOf('#');
  return hash < 0 ? id : id.slice(0, hash);
}

export function cachedPaneIcon(id: string): string | null | undefined {
  return held.get(paneKey(id));
}

export function rememberPaneIcon(id: string, icon: string | null): void {
  held.set(paneKey(id), icon);
}

/** For tests: forget every icon. */
export function clearPaneIcons(): void {
  held.clear();
}
