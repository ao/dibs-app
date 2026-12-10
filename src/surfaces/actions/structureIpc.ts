/**
 * The "Paste table as…" preview's two calls into the core.
 *
 * Through `src/ipc/client`'s `invoke` like every other surface (`tests/architecture.rs`).
 * Both take the clip by id and never text: Rust reads the clip and converts it itself, so what
 * is pasted is the conversion of the clip the user is looking at, whatever this webview holds.
 */
import { invoke } from '../../ipc/client';
import type { StructureFormat } from './structure';

/** `actions::structure::Preview`. */
export interface StructurePreviewData {
  readonly format: StructureFormat;
  /** The start of the converted table; all of it unless `truncated`. */
  readonly text: string;
  readonly truncated: boolean;
  /** Data rows — the header is not counted. */
  readonly rows: number;
  readonly columns: number;
  readonly header: boolean;
  /** Which reader found the table: `tsv`, `csv`, `markdown`, `aligned`, `html`, … */
  readonly source: string;
}

export function structurePreview(clipId: string, format: StructureFormat): Promise<StructurePreviewData> {
  return invoke<StructurePreviewData>('structure_preview', { clipId, format });
}

/** Convert the clip's table and paste it into the app behind the panel. */
export function pasteStructure(clipId: string, format: StructureFormat): Promise<void> {
  return invoke<void>('paste_structure', { clipId, format });
}
