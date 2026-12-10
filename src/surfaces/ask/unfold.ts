/**
 * A kept question, unfolded back into what the panel showed when it was asked.
 *
 * Ask keeps each question as it was sent (`ai::kept`): the user's words with the selection's
 * context block, the handed clip's link and each @-chip's block folded in, because a follow-up in a
 * resumed thread must replay exactly what the earlier answer was based on. Drawn as it was sent, a
 * resumed question would be a wall of quoted text. So `resume` shows the words, the context chip and
 * the @-chips from this, and replays the stored text as the turn's `sent`.
 *
 * This is the inverse of `composeAttachments(composeUserContent(…))` — the layouts in `context.ts`
 * and `attachments.ts` — read from the end: zero or more attachment blocks, before them at most one
 * context block or one quoted-clip line, and before that the question. A block is
 * `\n\n<head>:\n"""\n<body>\n"""`, and `unfence` guarantees no body holds a `"""`, so a block's
 * opening fence is the last one before its closing fence. A change to either composer's layout is a
 * change here too, and `unfold.test.ts` composes with both so it fails when they drift.
 *
 * Lossy in two ways, both drawn rather than hidden: a chip of several items ("Last 5 clips") comes
 * back as one chip per item, since the blocks are per item; and a context that was cut short is not
 * marked so, since the context block does not say it was.
 */
import { NOUN } from './attachments';
import { CLIP_LINK } from './links';
import type { TurnContext } from './useAsk';

export interface Unfolded {
  question: string;
  context: TurnContext | null;
  attachments: { label: string; chars: number; truncated: boolean }[];
}

const OPEN = '\n"""\n';
const CLOSE = '\n"""';

interface Block {
  head: string;
  body: string;
  /** Where the `\n\n` before the head begins: the text before the block ends here. */
  start: number;
}

/** The block that ends `text`, or `null` if `text` does not end with one. */
function lastBlock(text: string): Block | null {
  if (!text.endsWith(CLOSE)) return null;
  const close = text.length - CLOSE.length;
  // An empty body puts the opening fence immediately before the closing one.
  const open = text.lastIndexOf(OPEN, close - OPEN.length);
  if (open < 0) return null;
  const lineStart = text.lastIndexOf('\n', open - 1) + 1;
  if (lineStart < 2 || text.slice(lineStart - 2, lineStart) !== '\n\n') return null;
  return { head: text.slice(lineStart, open), body: text.slice(open + OPEN.length, close), start: lineStart - 2 };
}

function escaped(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

/** `Attached clip “Invoice” (dibs://clip/x, Safari) — cut short:`, as `composeAttachments` writes it. */
const ATTACHED = new RegExp(
  `^Attached (?:${[...new Set(Object.values(NOUN))].map(escaped).join('|')}) “(.*)”(?: \\((.*)\\))?( — cut short)?:$`,
);

/** `Context from Safari (dibs://clip/x):`, as `composeUserContent` writes it. */
const CONTEXT = new RegExp(`^Context(?: from (.*?))?(?: \\(${escaped(CLIP_LINK)}[^\\s)]+\\))?:$`);

/** `(Quoted above from Notes: dibs://clip/x)`, the line a prompt that quoted its clip ends with. */
const QUOTED = new RegExp(`\\n\\n\\(Quoted above(?: from [^\\n]*?)?: ${escaped(CLIP_LINK)}[^\\s)]+\\)$`);

/** A kept user message as the panel shows it: the question, its context chip and its @-chips. */
export function unfoldUserContent(sent: string): Unfolded {
  let rest = sent;
  const attachments: Unfolded['attachments'] = [];
  let context: TurnContext | null = null;

  for (let block = lastBlock(rest); block !== null; block = lastBlock(rest)) {
    const chip = ATTACHED.exec(block.head);
    if (chip) {
      attachments.unshift({ label: chip[1] ?? '', chars: block.body.length, truncated: chip[3] !== undefined });
      rest = rest.slice(0, block.start);
      continue;
    }
    const named = CONTEXT.exec(block.head);
    if (named) {
      context = { chars: block.body.length, source: named[1] ?? null, truncated: false };
      rest = rest.slice(0, block.start);
    }
    // Nothing comes before a context block but the question.
    break;
  }

  if (context === null) {
    const quoted = QUOTED.exec(rest);
    if (quoted) rest = rest.slice(0, quoted.index);
  }

  return { question: rest, context, attachments };
}
