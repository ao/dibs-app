/**
 * The file rows' calls into Rust — `files_op` (`src-tauri/src/files/commands.rs`), one command
 * with a tagged request, and the file kind of `ask_attachment`.
 *
 * Every path sent is checked again in Rust (`FileNoun::from_wire`, `files::guard`), so nothing
 * here has to be trusted to have sent a good one; this file only names the requests.
 */
import type { FileOp } from '@dibs/api/generated/FileOp';
import type { FileOpResult } from '@dibs/api/generated/FileOpResult';
import type { PasteForm } from '@dibs/api/generated/PasteForm';
import { invoke } from '../../../ipc/client';

export function fileOp(op: FileOp): Promise<FileOpResult> {
  return invoke<FileOpResult>('files_op', { op });
}

/** The verb a `files:download:<verb>` view names, or `null` for any other view. */
export function downloadVerb(view: string): string | null {
  const verb = view.startsWith('files:download:') ? view.slice('files:download:'.length) : null;
  return verb !== null && verb.startsWith('files.') ? verb : null;
}

/** Whether a verb's `Reveal` names one of the file views. */
export function isFileView(view: string): boolean {
  return view.startsWith('files:');
}

export const visit = (path: string) => fileOp({ op: 'visit', path });
export const quickLook = (path: string) => fileOp({ op: 'quickLook', path });
export const quickLookClose = () => fileOp({ op: 'quickLookClose' });
export const terminal = (path: string) => fileOp({ op: 'terminal', path });
export const pasteForms = (path: string) => fileOp({ op: 'pasteForms', path });
export const pasteAs = (path: string, form: PasteForm) => fileOp({ op: 'pasteAs', path, form });
/** `row`: the folder row under the cursor, for a field that names no folder (`commands::destination`). */
export const transfer = (path: string, into: string, copy: boolean, row: string | null = null) =>
  fileOp(row === null ? { op: 'transfer', path, into, copy } : { op: 'transfer', path, into, copy, row });
export const rename = (path: string, name: string) => fileOp({ op: 'rename', path, name });
export const openWithApps = (path: string) => fileOp({ op: 'openWithApps', path });
export const openWith = (path: string, app: string) => fileOp({ op: 'openWith', path, app });
export const runDownloading = (path: string, verb: string) => fileOp({ op: 'runDownloading', path, verb });

/** What a file attaches to a question — `ask_attachment` kind `file` (`files::attach`). */
export interface FileAttachment {
  readonly cite: string;
  readonly label: string;
  readonly detail: string | null;
  readonly text: string;
  readonly chars: number;
  readonly truncated: boolean;
}

/**
 * Read `path` for a question, in Rust: never a key or an `.env`, a placeholder only with
 * `download`, the passages that look like a credential left out. Rejects with Rust's reason.
 */
export async function fileAttachment(path: string, download: boolean): Promise<FileAttachment | null> {
  const items = (await invoke<FileAttachment[]>('ask_attachment', { kind: 'file', id: path, download })) ?? [];
  return items[0] ?? null;
}
