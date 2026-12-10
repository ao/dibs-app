/**
 * @-chips: `@clip`, `@note`, `@recent` and `@vault` in the composer attach things to the next
 * question, each shown as a chip with its size before anything is sent (spec §8.4: what will be
 * sent is always visible first).
 *
 * Non-vault text comes from Rust (`ask_attachment`), never from what the webview happens to
 * hold: a clip's row here carries a 4 KiB preview, and Rust is the side that refuses a hidden
 * clip. The chip and request use one fitted value from {@link fitAttachments}.
 *
 * A vault chip is different by design: it carries only identity over IPC. Rust reads and fits the
 * note again at the provider gate, then the live and kept transcript use that gate outcome. An
 * earlier preview never claims what the provider received, and an earlier turn's identity is never
 * turned back into context for a follow-up.
 */
import { formatCount, unfence } from './format';
import type { VaultRef } from '@dibs/api/generated/VaultRef';

export type { VaultRef };

export type MentionKind = 'clip' | 'note' | 'recent' | 'vault';

/**
 * What a chip can hold: the four mentions, and the rows the field's ⌘↵ attaches that no `@` names
 * — a file, an application and the frontmost app's selection (`clipboard/useFieldAsk`).
 * One union rather than a second chip type, so both composers fit and compose their chips with
 * the same two functions below and the request carries what the chips said.
 */
export type AttachmentKind = MentionKind | 'file' | 'app' | 'selection';

/** How many clips `@recent` attaches. */
export const RECENT_COUNT = 5;

/** What each mention does, as its suggestion row says it. */
export const MENTIONS: readonly { kind: MentionKind; hint: string }[] = [
  { kind: 'clip', hint: 'attach a clip from your history' },
  { kind: 'recent', hint: `attach your last ${RECENT_COUNT} clips` },
  { kind: 'note', hint: 'attach a Dibs note' },
  { kind: 'vault', hint: 'attach a note from your Obsidian vault' },
];

/** One non-vault item. Rust may return `contentKind`, while local UI items omit it. */
export interface TextAttachedItem {
  contentKind?: 'text';
  /** What the answer cites it by: `dibs://clip/<id>`, `dibs://note/<id>` (`links.ts`). */
  cite: string;
  label: string;
  detail: string | null;
  text: string;
  chars: number;
  truncated: boolean;
}

/** A vault item is identity-only across IPC. This variant has no field that can hold note text. */
export interface VaultAttachedItem {
  contentKind: 'vault';
  cite: string;
  label: string;
  detail: string | null;
  chars: number;
  truncated: boolean;
  reference: VaultRef;
}

export type AttachedItem = TextAttachedItem | VaultAttachedItem;

/** One chip. */
export interface Attachment {
  /** Distinct per chip, so the same clip attached twice is two chips the user can remove one of. */
  key: string;
  kind: AttachmentKind;
  /** The chip's own name: the clip's label, "Last 5 clips". */
  label: string;
  items: AttachedItem[];
}

/** A mention being typed at the caret: `@cl` → `{ kind: 'clip', exact: false }`. */
export interface MentionAtCaret {
  /** Where the `@` is. */
  start: number;
  /** Where the typed word ends — the caret. */
  end: number;
  /** Every mention the typed letters could be. */
  matches: MentionKind[];
  /** The letters are a whole mention: `@clip`. */
  exact: MentionKind | null;
}

/**
 * Other spellings of a kind: the plural the hub's field uses for the same noun, so one word means
 * one thing in both places — `@notes` narrows the field to notes, and here attaches one
 * (`clipboard/prefix.ts`, design G8). `@vault` is already the same word in both.
 */
const SPELLINGS: Readonly<Record<string, MentionKind>> = { clips: 'clip', notes: 'note' };

/** Whether `word`, as typed so far, could be `kind` — by its name or another spelling. */
function couldBe(kind: MentionKind, word: string): boolean {
  return kind.startsWith(word) || Object.entries(SPELLINGS).some(([spelling, of]) => of === kind && spelling.startsWith(word));
}

/**
 * The mention the caret is in, if any: an `@` at the start of the text or after whitespace,
 * followed by letters that begin one of the four kinds (or their plurals). An email address
 * (`a@b`) is not one, and nor is `@clipboard` — a word longer than any kind.
 */
export function mentionAt(input: string, caret: number): MentionAtCaret | null {
  const before = input.slice(0, caret);
  const match = /(^|\s)@([a-z]*)$/i.exec(before);
  if (!match) return null;
  const word = (match[2] ?? '').toLowerCase();
  const matches = MENTIONS.map((m) => m.kind).filter((kind) => couldBe(kind, word));
  if (matches.length === 0) return null;
  const start = caret - word.length - 1;
  return { start, end: caret, matches, exact: matches.find((kind) => kind === word || SPELLINGS[word] === kind) ?? null };
}

/** `input` with the mention removed, and where the caret goes. */
export function removeMention(input: string, mention: MentionAtCaret): { text: string; caret: number } {
  const after = input.slice(mention.end).replace(/^ /, '');
  const text = input.slice(0, mention.start) + after;
  return { text, caret: mention.start };
}

/** Characters a chip will send. */
export function attachmentChars(attachment: Attachment): number {
  return attachment.items.reduce((n, item) => n + item.chars, 0);
}

/** The chip's line: `1,204 characters`, `3 clips · 2,910 characters`, with "truncated" when cut. */
export function describeAttachment(attachment: Attachment): string {
  const chars = `${formatCount(attachmentChars(attachment))} characters`;
  const count = attachment.items.length > 1 ? `${attachment.items.length} items · ` : '';
  return `${count}${chars}`;
}

/**
 * The attachments as they will be sent, cut so that together they stay within `limit`
 * characters (`ai.contextCharLimit`): each item keeps its share, the last ones cut first, and
 * an item that is cut says so. Returned as new attachments, so the chips draw what is sent.
 */
export function fitAttachments(attachments: Attachment[], limit: number): Attachment[] {
  let left = Math.max(0, limit);
  return attachments.map((attachment) => ({
    ...attachment,
    items: attachment.items.map((item) => {
      if (item.chars <= left) {
        left -= item.chars;
        return item.contentKind === 'vault'
          ? { ...item, reference: { ...item.reference, maxChars: item.chars } }
          : item;
      }
      if (item.contentKind === 'vault') {
        const chars = left;
        left = 0;
        return {
          ...item,
          chars,
          truncated: true,
          reference: { ...item.reference, maxChars: chars },
        };
      }
      const text = cutAt(item.text, left);
      left = 0;
      return { ...item, text, chars: text.length, truncated: true };
    }),
  }));
}

/** The first `limit` UTF-16 units, one fewer where that would split a surrogate pair. */
function cutAt(text: string, limit: number): string {
  if (limit <= 0) return '';
  const last = text.charCodeAt(limit - 1);
  return text.slice(0, last >= 0xd800 && last <= 0xdbff ? limit - 1 : limit);
}

/** What each kind is called in its block's head — read back by `unfold.ts`, so one table serves both. */
export const NOUN: Record<AttachmentKind, string> = {
  clip: 'clip',
  recent: 'clip',
  note: 'Dibs note',
  vault: 'Obsidian note',
  file: 'file',
  app: 'application',
  selection: 'selected text',
};

/**
 * Render one ordinary attachment exactly as c2578bcf did. Vault items never enter this function:
 * their identity and structural position cross IPC, and Rust renders fresh authorised text there.
 */
function renderTextAttachment(attachment: Attachment, item: TextAttachedItem): string {
  const where = [item.cite, item.detail].filter(Boolean).join(', ');
  // An application or a selection has nothing to cite it by, and `()` would read as a gap.
  const head = `Attached ${NOUN[attachment.kind]} “${item.label}”${where === '' ? '' : ` (${where})`}${item.truncated ? ' — cut short' : ''}:`;
  // A fence in the text cannot close the block (`unfence`).
  return `${head}\n"""\n${unfence(item.text)}\n"""`;
}

export interface ComposedAttachments {
  content: string;
  vault: VaultRef[];
  /** Unicode-scalar offsets in `content`, before Rust inserts any vault block. */
  vaultOffsets: number[];
}

/**
 * Compose non-vault blocks and keep the exact structural position of each vault identity.
 * Rust fresh-reads the note and inserts its block at that position after the provider gate.
 */
export function composeAttachmentsForSend(question: string, attachments: readonly Attachment[]): ComposedAttachments {
  let content = question;
  const vault: VaultRef[] = [];
  const vaultOffsets: number[] = [];
  for (const attachment of attachments) {
    for (const item of attachment.items) {
      if (item.contentKind === 'vault') {
        vault.push(item.reference);
        vaultOffsets.push(Array.from(content).length);
      } else {
        content += `\n\n${renderTextAttachment(attachment, item)}`;
      }
    }
  }
  return { content, vault, vaultOffsets };
}

export function composeAttachments(question: string, attachments: Attachment[]): string {
  return composeAttachmentsForSend(question, attachments).content;
}

/** A unique chip key. */
let chipSequence = 0;
export function chipKey(kind: AttachmentKind): string {
  chipSequence += 1;
  return `${kind}-${chipSequence}`;
}
