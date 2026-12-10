import { formatCount, unfence } from './format';
import { CLIP_LINK } from './links';
import type { SelectionCapture } from './types';

export interface ContextPayload {
  /** Exactly the characters that will be sent — not a preview of them. */
  text: string;
  chars: number;
  totalChars: number;
  truncated: boolean;
}

/**
 * What attaching this selection will actually send.
 *
 * Spec §8.4: nothing reaches a third-party API implicitly, and the attachment is
 * always visible before sending. "Visible" has to mean the real payload, so the
 * clipping happens here, once, and both the chip and the request read the same
 * result. Computing the limit in the chip and again at the send site is how a UI
 * ends up promising 8,000 characters and shipping 240,000.
 */
export function contextToSend(selection: SelectionCapture, limit: number): ContextPayload {
  const total = selection.text.length;
  const text = total > limit ? cutAt(selection.text, limit) : selection.text;
  return {
    text,
    chars: text.length,
    totalChars: total,
    // The backend may have clipped it before we ever saw it; either way the
    // user is told.
    truncated: selection.truncated || total > limit,
  };
}

/**
 * The first `limit` UTF-16 units of `text` — one fewer when the cut would split a character.
 *
 * `slice` alone cut between the halves of a surrogate pair whenever an emoji (or any character
 * past U+FFFF) straddled the limit. The lone high surrogate it left is written by
 * `JSON.stringify` as `\ud83d`, and serde_json refuses a lone surrogate escape, so `ask_send`
 * was rejected over the attachment instead of sending it. The limit stays a count of UTF-16
 * units, which is what `ai.contextCharLimit` has always counted.
 */
function cutAt(text: string, limit: number): string {
  const last = text.charCodeAt(limit - 1);
  const splitsAPair = limit > 0 && last >= 0xd800 && last <= 0xdbff;
  return text.slice(0, splitsAPair ? limit - 1 : limit);
}

/**
 * The exact text of the user message that goes on the wire.
 *
 * `ask_send` takes a thread of `{role, content}` and nothing else — there is no
 * separate `context` field for the backend to keep apart — so an attachment has
 * to be part of the user's own message. It is fenced and labelled rather than
 * concatenated, so a model can tell the question from the quoted material, and so
 * the thing the chip promised is identifiable in the request rather than blended
 * into it.
 *
 * Nothing is added when there is no attachment: a plain question sends a plain
 * question, and no wrapper appears around text the user did not attach.
 *
 * A clip the host handed over ("Ask AI about this", `clipId`) is cited by its link, as an @-chip's
 * is (`composeAttachments`): Rust reads the links in the thread as the clips an answer is made from
 * (`sync::derived::cited_clips`), so an answer kept as a clip stays on this Mac exactly when that
 * clip does — an excluded app's, a hidden one's. With no `context` — a saved prompt quoted the
 * clip in `prompt` itself — a `clipId` is cited alone, after the prompt.
 *
 * The link is Rust's, never the model's: `ask_send` reads it, takes both shapes out of what the
 * provider is sent (`ipc::commands::without_handed_clip_links`, which finds them by this function's
 * layout: the words, then the context block or the quoted line, then the attachments), and cites the
 * clip on the answer itself (`CitingHanded`). So a change to either shape or to the layout here is a
 * change there too — and in `unfold.ts`, which reads a kept question back into its words and its
 * chip when the thread is resumed. An @-chip's link stays in (`composeAttachments`): that one an
 * answer cites.
 */
export function composeUserContent(prompt: string, context: string | null, source: string | null, clipId: string | null = null): string {
  const named = source ? ` from ${source}` : '';
  // A saved prompt inlined the clip itself (`{{selection}}`), so its text is in `prompt` already:
  // it is still cited, or an answer kept would not know the clip it was made from.
  if (!context) return clipId ? `${prompt}\n\n(Quoted above${named}: ${CLIP_LINK}${clipId})` : prompt;
  const from = clipId ? `${named} (${CLIP_LINK}${clipId})` : named;
  // A `"""` inside the text would close the fence where it stands, and what followed it would read
  // as the user's own words — broken the way an @-chip's text is (`attachments.ts`).
  return `${prompt}\n\nContext${from}:\n"""\n${unfence(context)}\n"""`;
}

/**
 * The one-line summary on the chip.
 *
 * "N of M" only when this panel knows M. Text cut short before it got here — a clip's capped
 * preview — has no total the panel can name, and "4,096 of 4,096" beside a "truncated" badge
 * would contradict it; the badge says it on its own.
 */
export function describeContext(
  payload: Pick<ContextPayload, 'chars' | 'totalChars' | 'truncated'>,
): string {
  return payload.truncated && payload.chars < payload.totalChars
    ? `${formatCount(payload.chars)} of ${formatCount(payload.totalChars)} characters`
    : `${formatCount(payload.chars)} characters`;
}
