/**
 * Moving through folders in the field — pure, so every rule is a unit test.
 *
 * **The field is always a real path.** → into a folder writes the folder's path with its `/`
 * (`~/Library/CloudStorage/OneDrive-contoso.com/`), ⌘↑ (or ← at the end of a field ending in `/`)
 * goes to the folder above, and ⌘[ ⌘] go back and forward through the folders visited — the
 * same `~`-relative text Rust completes, never the friendly name a row shows.
 *
 * Back and forward are a browser's: going somewhere new after going back drops what was ahead.
 */
import type { FileHit } from '@dibs/api';

/** What → writes for a folder row: Rust's own `field` when it sent one, the path otherwise. */
export function intoFolder(hit: FileHit): string {
  if (hit.field) return hit.field.endsWith('/') ? hit.field : `${hit.field}/`;
  return hit.path.endsWith('/') ? hit.path : `${hit.path}/`;
}

/**
 * Whether the field names a folder — a path ending in `/`, `~/` and `/` included — which ↵ in
 * *Move to…* / *Copy to…* puts the file in, whatever row is under the cursor (→ goes into a folder
 * to name it). Rust reads the text as the field does (`files::field_path`).
 */
export function namesFolder(field: string): boolean {
  return /^[~/]/u.test(field) && field.endsWith('/');
}

/** Whether the field is a folder path — ends in `/` — which ← walks up from. */
export function endsInFolder(field: string): boolean {
  return /^[~/]/u.test(field) && field.endsWith('/') && field !== '/' && field !== '~/';
}

/**
 * The folder above what the field holds, as the field writes it: `~/src/dibs/` → `~/src/`,
 * `~/src/mag` → `~/src/`, `~/` → `~`, `/usr/local/` → `/usr/`, `/` → `/`. `null` when the field is
 * not a path, or is already at the top.
 */
export function upOne(field: string): string | null {
  if (field === '~' || field === '/') return null;
  if (field === '~/') return '~';
  if (!field.startsWith('~/') && !field.startsWith('/')) return null;
  const trimmed = field.replace(/\/+$/u, '');
  const at = trimmed.lastIndexOf('/');
  if (at < 0) return null;
  // Up to and with the `/` before the last name: `~/src/dibs` → `~/src/`, `/usr` → `/`.
  return trimmed.slice(0, at + 1);
}

/** Back and forward: the folders the field has been, as it wrote them. */
export interface History {
  readonly back: readonly string[];
  readonly forward: readonly string[];
}

export const EMPTY_HISTORY: History = { back: [], forward: [] };

/** How many folders back remembers — a session's worth. */
const MAX_BACK = 50;

/** The field went from `from` to somewhere new: `from` goes on the back list, forward is dropped. */
export function went(history: History, from: string): History {
  if (from.trim() === '' || history.back[history.back.length - 1] === from) return { ...history, forward: [] };
  return { back: [...history.back, from].slice(-MAX_BACK), forward: [] };
}

/** ⌘[: where to go, and the history after — `null` when there is nothing behind. */
export function goBack(history: History, current: string): { readonly to: string; readonly history: History } | null {
  const to = history.back[history.back.length - 1];
  if (to === undefined) return null;
  return { to, history: { back: history.back.slice(0, -1), forward: [current, ...history.forward] } };
}

/** ⌘]: the mirror of [`goBack`]. */
export function goForward(history: History, current: string): { readonly to: string; readonly history: History } | null {
  const to = history.forward[0];
  if (to === undefined) return null;
  return { to, history: { back: [...history.back, current].slice(-MAX_BACK), forward: history.forward.slice(1) } };
}

/**
 * Where *Move to…* / *Copy to…* starts browsing: the folder the row is **in** — for a folder, the
 * one above it, so the field never starts inside what is being moved (a copy of a folder into
 * itself is refused in Rust, and offering it first would be offering the refusal).
 */
export function browseFrom(hit: FileHit): string {
  if (!hit.isDir) return folderOf(hit);
  return upOne(intoFolder(hit)) ?? intoFolder(hit);
}

/** The folder a file row is in, as the field writes it — a folder row's own path. */
export function folderOf(hit: FileHit): string {
  if (hit.isDir) return intoFolder(hit);
  const field = hit.field ?? hit.path;
  const at = field.lastIndexOf('/');
  return at < 0 ? field : field.slice(0, at + 1);
}
