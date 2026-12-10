/**
 * A list of applications — `clipboard.ignoredApps` and `sync.excludeApps` — by name and icon.
 *
 * Both settings store bundle ids (`com.apple.Terminal`), which capture and sync compare, and a
 * person knows an application by its name. So the list shows each stored id as the application
 * that declares it, with its icon, and the field finds applications on this Mac by name: type a
 * few letters and choose one, or ↵ for the one that matches. What is stored is still the id, so
 * nothing about the setting changed.
 *
 * An id no application here declares — an app on another Mac, one since removed, one typed by
 * hand — is shown as the id itself, and can still be typed: anything without a space and with a
 * dot in it is taken as a bundle id when no application here matches.
 *
 * - **↵ is the user's, not the input method's** (`isImeKeystroke`), and a held ↵ adds once.
 * - **A double-click adds one app.** A chosen app leaves the list, so the next one moves under the
 *   pointer; the second click of a double-click (`detail > 1`) is not a second choice.
 * - **A list Rust could not read is said**, under the field, and typing an id still works.
 */
import { useEffect, useMemo, useState } from 'react';
import { isImeKeystroke } from '../../clipboard/accelerator';
import { appIcon, cachedAppIcon } from '../../clipboard/launcherIpc';
import { installedApps, type InstalledApp } from '../installedAppsIpc';
import { errorMessage } from '../useSettingsStore';

export interface AppListEditorProps {
  id: string;
  labelledBy: string;
  describedBy?: string | undefined;
  /** The setting's own label, for the field's accessible name. */
  itemLabel: string;
  /** The stored bundle ids. */
  values: readonly string[];
  invalid?: boolean;
  onChange: (next: string[]) => void;
}

/** How many matches are drawn under the field; more say how many more. */
export const MAX_MATCHES = 8;

/** A string that can only be a bundle id: no space, and a dot between two parts. */
function looksLikeBundleId(text: string): boolean {
  return /^[A-Za-z0-9_-]+(\.[A-Za-z0-9_-]+)+$/.test(text);
}

/** The applications whose name or bundle id has every word of `query`, names starting with it first. */
function matching(apps: readonly InstalledApp[], query: string): InstalledApp[] {
  const words = query.trim().toLowerCase().split(/\s+/).filter((w) => w !== '');
  if (words.length === 0) return [];
  const hits = apps.filter((app) => {
    const hay = `${app.name} ${app.bundleId}`.toLowerCase();
    return words.every((w) => hay.includes(w));
  });
  const first = query.trim().toLowerCase();
  return [...hits.filter((a) => a.name.toLowerCase().startsWith(first)), ...hits.filter((a) => !a.name.toLowerCase().startsWith(first))];
}

/** One application's icon, from the launcher's cache; the outline glyph until, or unless, it comes. */
function AppIcon({ id }: { id: string }) {
  const [src, setSrc] = useState<string | null>(() => cachedAppIcon(id) ?? null);
  useEffect(() => {
    let live = true;
    const held = cachedAppIcon(id);
    setSrc(held ?? null);
    if (held === undefined) {
      void appIcon(id).then((url) => {
        if (live) setSrc(url);
      });
    }
    return () => {
      live = false;
    };
  }, [id]);
  if (src === null) {
    return (
      <svg className="dibs-set-appicon" viewBox="0 0 16 16" aria-hidden>
        <rect x="2" y="2.5" width="12" height="11" rx="2" fill="none" stroke="currentColor" strokeWidth="1.2" />
        <path d="M2 6h12" fill="none" stroke="currentColor" strokeWidth="1.2" />
      </svg>
    );
  }
  return <img className="dibs-set-appicon" src={src} alt="" aria-hidden draggable={false} />;
}

/**
 * A bundle id as both readers of these lists compare it, ignoring case: capture's ignored apps
 * (`capture::filter::list_contains`) and sync's excluded ones (`sync::local::Policy::excludes_app`).
 */
const idOf = (v: string) => v.toLowerCase();

export function AppListEditor({ id, labelledBy, describedBy, itemLabel, values, invalid, onChange }: AppListEditorProps) {
  const [apps, setApps] = useState<InstalledApp[] | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [draft, setDraft] = useState('');
  const [message, setMessage] = useState<{ text: string; problem: boolean } | null>(null);

  useEffect(() => {
    let live = true;
    installedApps()
      .then((found) => live && setApps(found))
      .catch((err: unknown) => live && setLoadError(errorMessage(err)));
    return () => {
      live = false;
    };
  }, []);

  // By bundle id, ignoring case, as both readers compare them (`idOf`): an entry is drawn as an
  // app, and an app is "already listed", where they would match it.
  const byBundleId = useMemo(() => new Map((apps ?? []).map((app) => [app.bundleId.toLowerCase(), app])), [apps]);
  const listed = useMemo(() => new Set(values.map(idOf)), [values]);

  const matches = useMemo(
    () => matching((apps ?? []).filter((app) => !listed.has(idOf(app.bundleId))), draft),
    [apps, listed, draft],
  );

  const add = (bundleId: string, name: string) => {
    if (listed.has(idOf(bundleId))) {
      setMessage({ text: `“${name}” is already listed.`, problem: true });
      return;
    }
    setMessage({ text: `Added “${name}”.`, problem: false });
    onChange([...values, bundleId]);
  };

  // ↵ in the field: the application named, or the one match, or the id as typed.
  const commit = () => {
    const text = draft.trim();
    if (text === '') return;
    const lower = text.toLowerCase();
    const named = (apps ?? []).find((app) => app.name.toLowerCase() === lower || app.bundleId.toLowerCase() === lower);
    const only = matches.length === 1 ? matches[0] : undefined;
    const app = named ?? only;
    if (app !== undefined) {
      add(app.bundleId, app.name);
      setDraft('');
      return;
    }
    if (looksLikeBundleId(text)) {
      add(text, text);
      if (!listed.has(idOf(text))) setDraft('');
      return;
    }
    setMessage({
      text:
        apps === null
          ? // Not listed (yet, or at all): nothing can be said about what is on this Mac.
            `“${text}” is not a bundle id, such as com.apple.Terminal.`
          : matches.length > 1
            ? `${matches.length} apps match “${text}”: choose one below.`
            : `No app on this Mac is called “${text}”. To list one that is not here, type its bundle id, such as com.apple.Terminal.`,
      problem: true,
    });
  };

  const shown = matches.slice(0, MAX_MATCHES);
  const more = matches.length - shown.length;

  return (
    <div
      className="dibs-set-listedit"
      id={id}
      role="group"
      aria-labelledby={labelledBy}
      aria-describedby={describedBy}
      aria-invalid={invalid || undefined}
    >
      {values.length === 0 ? (
        <p className="dibs-set-hint">Nothing listed.</p>
      ) : (
        <ul className="dibs-chips">
          {values.map((entry) => {
            const app = byBundleId.get(idOf(entry));
            return (
              <li key={entry} className="dibs-chip" title={entry}>
                {app !== undefined && <AppIcon id={app.id} />}
                <span className={app !== undefined ? 'dibs-chip-name' : 'dibs-chip-text'}>{app?.name ?? entry}</span>
                <button
                  type="button"
                  className="dibs-set-ghost"
                  aria-label={`Remove ${app?.name ?? entry}`}
                  onClick={() => {
                    setMessage(null);
                    onChange(values.filter((v) => v !== entry));
                  }}
                >
                  ✕
                </button>
              </li>
            );
          })}
        </ul>
      )}

      <div className="dibs-set-inline">
        <input
          type="text"
          className="dibs-input dibs-input-text"
          aria-label={`Add to ${itemLabel}`}
          value={draft}
          placeholder="Find an app on this Mac"
          spellCheck={false}
          autoComplete="off"
          onChange={(e) => {
            setDraft(e.target.value);
            setMessage(null);
          }}
          onKeyDown={(e) => {
            // Not on the ↵ that accepts a candidate, which would add the entry with the
            // composition still in it (`isImeKeystroke`); and once for a held ↵.
            if (e.key === 'Enter' && !isImeKeystroke(e.nativeEvent)) {
              e.preventDefault();
              if (!e.repeat) commit();
            }
          }}
        />
        <button type="button" className="dibs-set-button" onClick={commit} disabled={draft.trim() === ''}>
          Add
        </button>
      </div>

      {shown.length > 0 && (
        <ul className="dibs-set-apppicks" aria-label="Apps on this Mac">
          {shown.map((app) => (
            <li key={app.bundleId}>
              <button
                type="button"
                className="dibs-set-apppick"
                title={app.bundleId}
                onClick={(e) => {
                  // The second click of a double-click lands on the app that moved up into this one's
                  // place: it is not a choice.
                  if (e.detail > 1) return;
                  add(app.bundleId, app.name);
                }}
              >
                <AppIcon id={app.id} />
                <span>{app.name}</span>
              </button>
            </li>
          ))}
        </ul>
      )}
      {more > 0 && <p className="dibs-set-hint">{more === 1 ? '1 more matches' : `${more} more match`} — type more of the name.</p>}

      {loadError !== null && (
        <p className="dibs-set-hint">The apps on this Mac could not be listed: {loadError}. A bundle id can still be typed.</p>
      )}

      {message !== null && (
        <p className={message.problem ? 'dibs-set-error' : 'dibs-set-hint'} role={message.problem ? 'alert' : 'status'}>
          {message.text}
        </p>
      )}
    </div>
  );
}
