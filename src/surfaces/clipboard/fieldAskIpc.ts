/**
 * The one command the field's inline answer needs that nothing else had: pasting an answer that
 * is not a clip (`ipc::commands::paste_text`).
 *
 * The answer is pasted the way a clip is — the same refusals, the same queue, the same panel
 * stepping aside — and its rejections carry the same sentences, so the surface reports them
 * with the same `refusedPasteBack`. It names the finished Ask turn the text is the answer of, and
 * Rust refuses text that is not drawn from that turn's answer (`ai::answered`).
 */
import { invoke } from '../../ipc/client';

export function pasteText(text: string, turnId: string): Promise<void> {
  return invoke<void>('paste_text', { text, turnId });
}
