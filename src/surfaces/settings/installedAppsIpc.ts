/**
 * The applications on this Mac, for Settings' lists of apps (`controls/AppListEditor`).
 *
 * `list_installed_apps` (`ipc::commands::list_installed_apps`) walks where the launcher looks and
 * answers each bundle by name with the bundle id its `Info.plist` declares; the id is what the
 * setting stores. Each `id` is the launcher's for the same bundle, so its icon is `get_app_icon`'s
 * (`clipboard/launcherIpc.appIcon`, which caches it for the life of the window).
 */
import { invoke } from '../../ipc/client';

export interface InstalledApp {
  /** `app.<slug>`: what `get_app_icon` takes. */
  readonly id: string;
  /** What Finder shows. */
  readonly name: string;
  /** `CFBundleIdentifier`: what the setting stores. */
  readonly bundleId: string;
}

function isInstalledApp(value: unknown): value is InstalledApp {
  if (typeof value !== 'object' || value === null) return false;
  const v = value as Record<string, unknown>;
  return typeof v.id === 'string' && typeof v.name === 'string' && typeof v.bundleId === 'string' && v.bundleId !== '';
}

/** Every installed application with a bundle id, by name. Rejects with Rust's own words. */
export async function installedApps(): Promise<InstalledApp[]> {
  const raw = await invoke<unknown>('list_installed_apps');
  return Array.isArray(raw) ? raw.filter(isInstalledApp) : [];
}
