/**
 * How a System Settings row looks: the pane's own icon, its name or the page's, the keyword it
 * matched on when that was not its name — as an application's alias is shown, so a row is never in
 * the list for a reason the user cannot see (design §1.1) — and, at the trailing edge where an
 * application row says "Application", where it lives: its pane, "General", or "System Settings".
 */
import { useEffect, useState } from 'react';
import { cachedPaneIcon, settingsPaneIcon, type SettingsPaneRow } from './settingsPanesIpc';
import './settingsPanes.css';

export function SettingsPaneRowBody({ pane }: { readonly pane: SettingsPaneRow }) {
  return (
    <div className="dibs-hub-approw dibs-hub-panerow">
      <span className="dibs-row-kind" aria-hidden>
        <PaneIcon id={pane.id} />
      </span>
      <span className="dibs-hub-apptitle">{pane.title}</span>
      {pane.matched !== null && pane.matched !== pane.title && (
        <span className="dibs-hub-appalias dibs-hub-panematched">matched “{pane.matched}”</span>
      )}
      <span className="dibs-hub-appkind">{pane.parent}</span>
    </div>
  );
}

/** The pane's icon once it arrives, a drawn gear until then — `AppIcon`'s three rules. */
function PaneIcon({ id }: { readonly id: string }) {
  const [src, setSrc] = useState<string | null>(() => cachedPaneIcon(id) ?? null);
  const [broken, setBroken] = useState(false);

  useEffect(() => {
    let live = true;
    const held = cachedPaneIcon(id);
    setSrc(held ?? null);
    setBroken(false);
    if (held === undefined) {
      void settingsPaneIcon(id).then((url) => {
        if (live) setSrc(url);
      });
    }
    return () => {
      live = false;
    };
  }, [id]);

  if (src === null || broken) {
    return (
      <svg className="dibs-hub-appicon" viewBox="0 0 16 16">
        <circle cx="8" cy="8" r="2.4" fill="none" stroke="currentColor" strokeWidth="1.2" />
        <path
          d="M8 1.8v2M8 12.2v2M1.8 8h2M12.2 8h2M3.6 3.6l1.4 1.4M11 11l1.4 1.4M3.6 12.4 5 11M11 5l1.4-1.4"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.2"
          strokeLinecap="round"
        />
      </svg>
    );
  }
  return (
    <img
      className="dibs-hub-appicon"
      src={src}
      alt=""
      onError={() => setBroken(true)}
      decoding="async"
      loading="lazy"
      draggable={false}
    />
  );
}
