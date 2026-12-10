/**
 * Recall's calls into the core (`src-tauri/src/recall/`, `next`'s G5): search by meaning, open
 * the page a clip was copied from, paste it as a quote that links back, and how far the
 * background work has got.
 *
 * Through `src/ipc/client`'s `invoke` like every other surface (`cargo test --test architecture`
 * enforces it). The wire types are written here rather than generated: they are four small
 * shapes around the generated `Clip` and `VaultHit`, and `src-tauri/src/recall/hybrid.rs` is
 * their source — `SemanticResults`, `SemanticMatch`, `Why`, serialised camelCase.
 */
import type { Clip } from '@dibs/api';
import type { VaultHit } from '@dibs/api/generated/VaultHit';
import { invoke } from '../../ipc/client';

/** Why a clip is in the answer: its words, its meaning, its date or its app. */
export type Why = 'words' | 'meaning' | 'date' | 'app';

export interface SemanticMatch {
  readonly clip: Clip;
  readonly score: number;
  readonly why: readonly Why[];
}

export interface SemanticResults {
  readonly matches: readonly SemanticMatch[];
  /** The date and app words the query named, as written — `["yesterday", "from Slack"]`. */
  readonly filters: readonly string[];
  /**
   * Vault notes the query means, one each at its best passage, as the vault's own rows
   * (`recall::hybrid::vault_by_meaning`, `Vault::hits_for_chunks`). Absent from an older backend.
   */
  readonly vault?: readonly VaultHit[];
}

export interface RecallStatus {
  readonly sourceUrls: boolean;
  readonly semantic: boolean;
  readonly ocr: boolean;
  readonly model: string;
  readonly embedderAvailable: boolean;
  readonly recognizerAvailable: boolean;
  readonly clipsEmbedded: number;
  readonly notesEmbedded: number;
  readonly vaultChunksEmbedded: number;
  readonly imagesRead: number;
  readonly imagesWaiting: number;
}

/** The history by words, meaning, and plain date and app words. */
export function semanticSearch(query: string, limit = 8): Promise<SemanticResults> {
  return invoke<SemanticResults>('semantic_search', { query, limit });
}

/** ⌘O: the clip's page, opened at the copied text. Rejects with a sentence for a clip with none. */
export function openClipSource(clipId: string): Promise<void> {
  return invoke<void>('open_clip_source', { clipId });
}

/** Paste the clip as `> text` and `— [host](link)` where the user was typing. */
export function pasteClipAsQuote(clipId: string): Promise<void> {
  return invoke<void>('paste_clip_as_quote', { clipId });
}

export function recallStatus(): Promise<RecallStatus> {
  return invoke<RecallStatus>('recall_status');
}
