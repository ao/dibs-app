/**
 * Snippets' calls into the core (`src-tauri/src/snippets/commands.rs`), through `src/ipc/client`.
 *
 * **Nothing here sends the text to paste.** ↵ and ⌘C name a snippet and send the answers to its
 * questions; Rust reads the body, fills it in and pastes or copies it — so a page cannot type
 * arbitrary text into the app in front through this door, and a hidden snippet's body never
 * reaches the webview at all.
 */
import type { DeletedSnippet } from '@dibs/api/generated/DeletedSnippet';
import type { Snippet } from '@dibs/api/generated/Snippet';
import type { SnippetAnswer } from '@dibs/api/generated/SnippetAnswer';
import type { SnippetCheck } from '@dibs/api/generated/SnippetCheck';
import type { SnippetInput } from '@dibs/api/generated/SnippetInput';
import type { SnippetPreview } from '@dibs/api/generated/SnippetPreview';
import type { SnippetProblem } from '@dibs/api/generated/SnippetProblem';
import type { SnippetSpan } from '@dibs/api/generated/SnippetSpan';
import type { SnippetSummary } from '@dibs/api/generated/SnippetSummary';
import { invoke } from '../../../ipc/client';
import { commandQueue } from '../inTurn';
import { clockAndLocale } from '../useAnswer';

export type {
  DeletedSnippet,
  Snippet,
  SnippetAnswer,
  SnippetCheck,
  SnippetInput,
  SnippetPreview,
  SnippetProblem,
  SnippetSpan,
  SnippetSummary,
};

/**
 * Every snippet command that reads or writes the store, in turn (`inTurn.ts`): they run off the
 * main thread, where two in flight could finish in either order. Not the paste, which can wait
 * seconds for the keyboard and is ordered against no edit, nor the editor's check, which reads
 * nothing but what it is sent.
 */
const inTurn = commandQueue();

/**
 * A snippet command whose caller was told it may still finish has answered after all
 * (`clipboard/inTurn.ts`): what the panel shows of the snippets is to be read again.
 */
export function onSnippetsAnsweredLate(listener: () => void): () => void {
  return inTurn.onLate(listener);
}

export function listSnippets(): Promise<SnippetSummary[]> {
  return inTurn(() => invoke<SnippetSummary[]>('snippets_list')).then((rows) => rows ?? []);
}

export function getSnippet(id: string): Promise<Snippet | null> {
  return inTurn(() => invoke<Snippet | null>('snippet_get', { id }));
}

export function createSnippet(name: string, body: string): Promise<Snippet> {
  return inTurn(() => invoke<Snippet>('snippet_create', { name, body }));
}

/** "New snippet from clip…": Rust reads the clip's whole text by id, and refuses a hidden one. */
export function snippetFromClip(clipId: string): Promise<Snippet> {
  return inTurn(() => invoke<Snippet>('snippet_from_clip', { clipId }));
}

export function updateSnippet(id: string, change: { readonly name?: string; readonly body?: string }): Promise<Snippet> {
  return inTurn(() => invoke<Snippet>('snippet_update', { id, name: change.name ?? null, body: change.body ?? null }));
}

export function setSnippetSecret(id: string, secret: boolean): Promise<Snippet> {
  return inTurn(() => invoke<Snippet>('snippet_set_secret', { id, secret }));
}

export function deleteSnippet(id: string): Promise<DeletedSnippet> {
  return inTurn(() => invoke<DeletedSnippet>('snippet_delete', { id }));
}

export function undoDeleteSnippet(): Promise<Snippet> {
  return inTurn(() => invoke<Snippet>('snippet_undo_delete'));
}

export function checkSnippet(body: string, name: string | null): Promise<SnippetCheck> {
  return invoke<SnippetCheck>('snippet_check', { body, name });
}

export function previewSnippet(id: string, answers: readonly SnippetAnswer[]): Promise<SnippetPreview> {
  return inTurn(() => invoke<SnippetPreview>('snippet_preview', { id, answers: [...answers], ...clockAndLocale() }));
}

export function pasteSnippet(id: string, answers: readonly SnippetAnswer[]): Promise<void> {
  return invoke<void>('snippet_paste', { id, answers: [...answers], ...clockAndLocale() });
}

export function copySnippet(id: string, answers: readonly SnippetAnswer[]): Promise<void> {
  return inTurn(() => invoke<void>('snippet_copy', { id, answers: [...answers], ...clockAndLocale() }));
}

export function snippetError(err: unknown): string {
  return err instanceof Error ? err.message : typeof err === 'string' ? err : 'Something went wrong';
}
