/**
 * The file rows for `/…` and `~…` (`src-tauri/src/files/`): the path completed at once, then
 * Spotlight's answers by name a moment later — a second call, so a slow index adds rows rather
 * than holding back the ones a `read_dir` already has.
 *
 * **Both answers kept.** Spotlight's includes the completions, so it is shown in their place — with
 * any row the first had and it lacks kept, first: "where you just were" is asked of Finder by one
 * search at a time (`Files::here`), and the other goes on without it rather than wait.
 *
 * **Read again after a verb.** The rows are a folder's listing, and a verb can change the folder
 * — New folder, Duplicate, Compress, the Trash, a move, an eject — so [`refreshFiles`] reads the
 * rows on show again; the ⌘K panel calls it on its way out, and the file mode after its own ops.
 */
import { useEffect, useMemo, useState, useSyncExternalStore } from 'react';
import type { FileHit } from '@dibs/api';
import { invoke } from '../../ipc/client';

/** How many times the rows have been asked to be read again — the effect's key beside the path. */
let generation = 0;
const listeners = new Set<() => void>();

/** Read the rows on show again: a verb has changed the folder they list. */
export function refreshFiles(): void {
  generation += 1;
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

const currentGeneration = () => generation;

/** The rows to show: Spotlight's answer with any row the completion's had and it lacks, those first. */
function together(quick: readonly FileHit[] | null, full: readonly FileHit[] | null): readonly FileHit[] {
  if (full === null) return quick ?? NO_HITS;
  if (quick === null) return full;
  const inFull = new Set(full.map((hit) => hit.path));
  const missing = quick.filter((hit) => !inFull.has(hit.path));
  if (missing.length === 0) return full;
  // In the completion's order: the rows Spotlight's answer lacks are among the completions it repeats.
  const seen = new Set<string>();
  return [...quick, ...full].filter((hit) => !seen.has(hit.path) && (seen.add(hit.path), true));
}

interface Found {
  readonly path: string;
  readonly quick: readonly FileHit[] | null;
  readonly full: readonly FileHit[] | null;
}

export function useFiles(path: string | null): readonly FileHit[] {
  // Keyed by the path they answer, so rows for `~/src` are never offered under `~/sr` — ↵ on a
  // stale row would open a file the user is no longer looking for.
  const [found, setFound] = useState<Found | null>(null);
  const reads = useSyncExternalStore(subscribe, currentGeneration);
  useEffect(() => {
    if (path === null) return;
    let live = true;
    const timer = setTimeout(() => {
      // Each answer fills its own half; the rows already shown stay until a new one is in.
      const take = (half: 'quick' | 'full') => (hits: FileHit[] | null) => {
        if (!live) return;
        setFound((was) => {
          const base: Found = was !== null && was.path === path ? was : { path, quick: null, full: null };
          return half === 'quick' ? { ...base, quick: hits ?? [] } : { ...base, full: hits ?? [] };
        });
      };
      invoke<FileHit[]>('files_search', { query: path, spotlight: false })
        .then(take('quick'))
        .catch(() => {});
      // A failed Spotlight leaves the completions where they are.
      invoke<FileHit[]>('files_search', { query: path, spotlight: true })
        .then(take('full'))
        .catch(() => {});
    }, 80);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [path, reads]);
  // One array while the answers do not change: the surface's memos key on it.
  return useMemo(() => (found !== null && found.path === path ? together(found.quick, found.full) : NO_HITS), [found, path]);
}

const NO_HITS: readonly FileHit[] = [];

/**
 * ↵ opens, ⌘R reveals. Resolves to whether it was revealed — on ↵ too, for anything that would run
 * code when opened (an app, a script, an installer, a Finder alias), which Rust only ever shows in
 * Finder.
 */
export function openFile(path: string, reveal: boolean): Promise<boolean> {
  return invoke<boolean>('files_open', { path, reveal });
}
