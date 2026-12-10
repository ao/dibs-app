/**
 * The vault in the field: its status, and the notes matching what is typed.
 *
 * Shaped like `useNotes` — debounced, sequence-guarded — with one difference that keeps it
 * cheap for everyone without a vault: **nothing is searched until the status says there is a
 * vault to search.** A Mac with no Obsidian costs one `vault_status` per mount and nothing per
 * keystroke.
 *
 * Failures are quiet on purpose. The vault is an addition to the field, not its subject; a
 * vault that cannot be read leaves the vault rows out and says why in Settings › Obsidian,
 * rather than putting an error over the clips the user came for.
 */
import { useCallback, useEffect, useRef, useState } from 'react';
import { onEvent } from '../../ipc/client';
import {
  VAULT_CHANGED_EVENT,
  vaultLink,
  vaultOpen,
  vaultSearch,
  vaultSearchable,
  vaultStatus,
  type VaultHit,
  type VaultStatus,
} from './vaultIpc';

const DEBOUNCE_MS = 60;

export interface UseVault {
  readonly status: VaultStatus | null;
  readonly hits: readonly VaultHit[];
  /** Open in Obsidian. */
  readonly open: (hit: VaultHit) => Promise<void>;
  /** The note's link, copied — resolves to the link that was copied. */
  readonly link: (hit: VaultHit) => Promise<string>;
}

export function useVault(query: string, enabled: boolean, limit = 8): UseVault {
  const [status, setStatus] = useState<VaultStatus | null>(null);
  const [hits, setHits] = useState<readonly VaultHit[]>([]);
  const latest = useRef(0);

  useEffect(() => {
    let live = true;
    vaultStatus()
      .then((s) => live && setStatus(s))
      .catch(() => live && setStatus(null));
    let unlisten: (() => void) | null = null;
    void onEvent(VAULT_CHANGED_EVENT, (payload) => {
      if (live) setStatus(payload as VaultStatus);
    }).then((off) => {
      if (live) unlisten = off;
      else off();
    });
    return () => {
      live = false;
      unlisten?.();
    };
  }, []);

  const searchable = enabled && vaultSearchable(status);
  // Re-run when the index changes under the same query — a note saved in Obsidian, or the
  // first pass finishing — so the rows are never a pass behind.
  const notes = status?.notes ?? 0;

  useEffect(() => {
    if (!searchable) {
      setHits([]);
      return;
    }
    const timer = setTimeout(() => {
      const seq = ++latest.current;
      vaultSearch(query, limit)
        .then((found) => {
          if (seq === latest.current) setHits(found);
        })
        .catch(() => {
          if (seq === latest.current) setHits([]);
        });
    }, DEBOUNCE_MS);
    return () => clearTimeout(timer);
  }, [limit, notes, query, searchable]);

  const open = useCallback((hit: VaultHit) => vaultOpen(hit.path), []);
  const link = useCallback((hit: VaultHit) => vaultLink(hit.path, hit.heading), []);

  return { status, hits, open, link };
}
