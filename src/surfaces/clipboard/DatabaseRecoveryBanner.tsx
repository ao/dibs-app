/**
 * "Your history could not be read, and here is where it went" — and, before that, "damage was
 * found, and this is what the next start will do about it".
 *
 * ## Why this is the loudest thing the panel can say
 *
 * Refusing to launch over a corrupt database is Maccy's bug (spec §15) and *deleting* it is the
 * nearest competitor's (`docs/research/2026-09-17-tinycast-codebase.md` §16.2 item 3 — it
 * cannot tell corruption from `SQLITE_BUSY` and removes the file either way). Dibs does
 * neither: `store::recovery` renames the damaged file, starts empty, and reports.
 *
 * That third step is not decoration. Starting empty *silently* would be the worst of the three
 * options — the user's history appears to have evaporated, they have no idea a file survived,
 * and the one thing that could save it is a path only the log knows.
 *
 * So the banner names **the path** and **the size**. The path is what makes `sqlite3 … .recover`
 * possible; the size is the difference between "there is nothing in there" and "that is four
 * hundred megabytes of my clipboard".
 *
 * ## Damage found while running
 *
 * The launch's check cannot see every kind of damage, so a daily one, and any query that meets
 * some, can find it while Dibs runs (`store::integrity`). Nothing is moved then — the file is in
 * use — and the next start moves it aside as above. Said now, in the same voice, so that the empty
 * history the next start begins is something the user was told about rather than a surprise.
 */
import type { DatabaseDamage, DatabaseRecovery } from '@dibs/api';
import { formatBytes } from './format';

export interface DatabaseRecoveryBannerProps {
  readonly recovery: DatabaseRecovery | null;
  /** Damage found while this session ran, which the next start repairs. */
  readonly damage?: DatabaseDamage | null;
  /** Put the quarantined path on the clipboard, so it can be pasted into a terminal. */
  readonly onCopyPath: (path: string) => void;
}

export function DatabaseRecoveryBanner({ recovery, damage = null, onCopyPath }: DatabaseRecoveryBannerProps) {
  if (recovery === null && damage === null) return null;

  return (
    <>
      {recovery !== null && (
        // `role="alert"`, not `status`, and these are the only banners in this surface that earn
        // it: the Accessibility and hotkey banners describe a feature that is unavailable, whereas
        // this one describes data the user thought they had. A screen reader should interrupt for it.
        <div className="dibs-hub-banner" role="alert">
          <span className="dibs-hub-banner-mark" aria-hidden>
            !
          </span>
          <span>
            <strong>Your clipboard history could not be read.</strong> Dibs started with an empty
            one and kept the damaged file — {formatBytes(recovery.bytes)} at{' '}
            {/* The path in monospace and selectable: it is the actionable half, and a proportional
                face makes a long path harder to read back to a terminal. */}
            <code className="dibs-hub-banner-path">{recovery.quarantinedPath}</code>{' '}
            <button
              type="button"
              className="dibs-hub-banner-action"
              onClick={() => onCopyPath(recovery.quarantinedPath)}
            >
              Copy path
            </button>
          </span>
        </div>
      )}
      {damage !== null && (
        // An alert for the same reason as the one above: it is about the user's data, and what
        // the next start will do with it.
        <div className="dibs-hub-banner" role="alert" data-kind="damage">
          <span className="dibs-hub-banner-mark" aria-hidden>
            !
          </span>
          <span>
            <strong>Dibs found damage in your clipboard history</strong> and will repair it the
            next time it starts: it keeps the damaged file, and begins an empty history.
          </span>
        </div>
      )}
    </>
  );
}
