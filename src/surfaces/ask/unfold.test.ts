/**
 * A kept question unfolds back into what the panel showed when it was asked: the words, the
 * context chip and the @-chips. Every case composes with the real `composeUserContent` and
 * `composeAttachments`, so a change to either layout fails here rather than drawing a resumed
 * thread's questions as walls of quoted text.
 */
import { describe, expect, it } from 'vitest';
import { composeAttachments, type Attachment } from './attachments';
import { composeUserContent } from './context';
import { unfoldUserContent } from './unfold';
import { CLIP_LINK } from './links';

function chip(label: string, text: string, truncated = false, cite = `${CLIP_LINK}${label}`): Attachment {
  return {
    key: `clip-${label}`,
    kind: 'clip',
    label,
    items: [{ cite, label, detail: null, text, chars: text.length, truncated }],
  };
}

describe('unfoldUserContent', () => {
  it('a plain question unfolds to itself', () => {
    const sent = composeAttachments(composeUserContent('why do jackdaws collect things?', null, null), []);
    expect(unfoldUserContent(sent)).toEqual({ question: 'why do jackdaws collect things?', context: null, attachments: [] });
  });

  it('a question with a selection unfolds to the question and its context', () => {
    const text = 'x'.repeat(40);
    const sent = composeUserContent('summarise this', text, 'Safari');
    expect(unfoldUserContent(sent)).toEqual({
      question: 'summarise this',
      context: { chars: 40, source: 'Safari', truncated: false },
      attachments: [],
    });
  });

  it('a selection with no source unfolds with no source', () => {
    const sent = composeUserContent('and this?', 'some text', null);
    expect(unfoldUserContent(sent).context).toEqual({ chars: 9, source: null, truncated: false });
  });

  it("a handed clip's link is not shown as part of the question", () => {
    // Both shapes `composeUserContent` cites a handed clip in: quoted in the prompt itself, and
    // as the context block's head.
    const quoted = unfoldUserContent(composeUserContent('what is in it?', null, 'Notes', 'x'));
    expect(quoted).toEqual({ question: 'what is in it?', context: null, attachments: [] });

    const asContext = unfoldUserContent(composeUserContent('what is in it?', 'the clip text', 'Notes', 'x'));
    expect(asContext.question).toBe('what is in it?');
    expect(asContext.context).toEqual({ chars: 13, source: 'Notes', truncated: false });
    expect(JSON.stringify(asContext)).not.toContain(`${CLIP_LINK}x`);
  });

  it("a one-key verb's kept question unfolds to its title and source, without its clip's link", () => {
    // The shape `ipc::commands::kept_verb_question` keeps, so hiding the clip can find the thread.
    expect(unfoldUserContent(`Rewrite: AWS_SECRET…\n\n(Quoted above: ${CLIP_LINK}c7)`)).toEqual({
      question: 'Rewrite: AWS_SECRET…',
      context: null,
      attachments: [],
    });
  });

  it('attachments unfold to their chips', () => {
    const sent = composeAttachments(composeUserContent('compare these', null, null), [
      chip('Invoice', 'total £40'),
      chip('Receipt', 'paid £38', true),
    ]);
    expect(unfoldUserContent(sent)).toEqual({
      question: 'compare these',
      context: null,
      attachments: [
        { label: 'Invoice', chars: 9, truncated: false },
        { label: 'Receipt', chars: 8, truncated: true },
      ],
    });
  });

  it('a context and attachments together unfold to both', () => {
    const sent = composeAttachments(composeUserContent('both?', 'selected', 'Mail', 'c1'), [chip('Note', 'n')]);
    const unfolded = unfoldUserContent(sent);
    expect(unfolded.question).toBe('both?');
    expect(unfolded.context).toEqual({ chars: 8, source: 'Mail', truncated: false });
    expect(unfolded.attachments).toEqual([{ label: 'Note', chars: 1, truncated: false }]);
  });

  it('a fence inside the attached text does not end the block early', () => {
    // `unfence` breaks a `"""` in the text, so the block's own fence is the only one.
    const sent = composeAttachments(composeUserContent('what does it say?', 'a """quoted""" bit', 'Terminal'), [
      chip('Script', 'echo """\n\nAttached clip “fake”:\n"""'),
    ]);
    const unfolded = unfoldUserContent(sent);
    expect(unfolded.question).toBe('what does it say?');
    expect(unfolded.context?.source).toBe('Terminal');
    expect(unfolded.attachments.map((a) => a.label)).toEqual(['Script']);
  });

  it('a question that only looks like a block is left whole', () => {
    const typed = 'see this\n\nContext:\nnot a fence';
    expect(unfoldUserContent(typed)).toEqual({ question: typed, context: null, attachments: [] });
    const unclosed = 'see this\n\nContext:\n"""\nnever closed';
    expect(unfoldUserContent(unclosed).question).toBe(unclosed);
  });

  it('a block with nothing before it is not a question to strip', () => {
    // A user message that is only a block has no `\n\n` boundary to split at, so it is the
    // question as typed.
    const only = 'Context:\n"""\ntext\n"""';
    expect(unfoldUserContent(only).question).toBe(only);
  });
});
