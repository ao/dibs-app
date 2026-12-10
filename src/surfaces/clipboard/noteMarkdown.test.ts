/**
 * The Markdown a note understands, asserted as text in and text out.
 *
 * These are the claims that make "it is just Markdown in the body" true rather than a slogan:
 * a checkbox is six characters, toggling it rewrites one line and leaves the rest alone, and
 * every function says where the caret goes — which is the half a screenshot cannot show and
 * the half that is wrong first.
 */
import { describe, expect, it } from 'vitest';
import {
  BOLD_MARKER,
  ITALIC_MARKER,
  continueList,
  inlineSpans,
  lineAt,
  parseTask,
  readBlocks,
  toggleTaskAt,
  wrapSelection,
} from './noteMarkdown';

describe('the line under the caret', () => {
  it('is the line the caret ends, not the one it starts', () => {
    // A caret at the end of `- [ ] x` has to belong to that line, or ⌘L would tick the line
    // below the one the user is looking at.
    expect(lineAt('one\ntwo', 3)).toEqual({ start: 0, end: 3, text: 'one' });
    expect(lineAt('one\ntwo', 4)).toEqual({ start: 4, end: 7, text: 'two' });
  });
});

describe('recognising a task', () => {
  it('reads both boxes, either case, at any indent', () => {
    expect(parseTask('- [ ] ship it')).toMatchObject({ checked: false, label: 'ship it' });
    expect(parseTask('  * [X] done')).toMatchObject({ checked: true, label: 'done', indent: '  ' });
  });

  it('is not fooled by text that merely looks like one', () => {
    // `[]` and a missing space are ordinary prose, and treating them as tasks would put
    // checkboxes into notes nobody asked to make into a list.
    expect(parseTask('-[ ] tight')).toBeNull();
    expect(parseTask('- [] empty')).toBeNull();
    expect(parseTask('a - [ ] mid-sentence')).toBeNull();
  });
});

describe('toggling the task on a line', () => {
  it('turns a plain line into an unchecked task and keeps the caret with the words', () => {
    // The caret has to travel with the text it was in; leaving it at the old offset would
    // put it inside the marker that was just inserted.
    expect(toggleTaskAt('buy milk', 3)).toEqual({ text: '- [ ] buy milk', caret: 9 });
  });

  it('ticks a task that already exists without moving the caret at all', () => {
    // `[ ]` and `[x]` are the same width, so nothing shifts — and a caret that jumped on a
    // tick would be a visible glitch for no reason.
    expect(toggleTaskAt('- [ ] ship it', 10)).toEqual({ text: '- [x] ship it', caret: 10 });
    expect(toggleTaskAt('- [x] ship it', 10)).toEqual({ text: '- [ ] ship it', caret: 10 });
  });

  it('keeps an existing list marker rather than rewriting the user’s list style', () => {
    // `1. [ ] …` is a task to GitHub-flavoured Markdown, so switching it to a dash would be
    // changing the note to say something it already said.
    expect(toggleTaskAt('  * already a bullet', 20).text).toBe('  * [ ] already a bullet');
    expect(toggleTaskAt('3. third', 8).text).toBe('3. [ ] third');
  });

  it('puts a checkbox on the blank line the caret is on, not on a new one below it', () => {
    expect(toggleTaskAt('a\n\nb', 2)).toEqual({ text: 'a\n- [ ] \nb', caret: 8 });
  });

  it('leaves every other line of the note untouched', () => {
    // The claim that makes this a text edit and not a document rewrite.
    const body = 'first\nsecond\nthird';
    expect(toggleTaskAt(body, 8).text).toBe('first\n- [ ] second\nthird');
  });
});

describe('↵ inside a list', () => {
  it('continues a bullet list', () => {
    expect(continueList('- one', 5)).toEqual({ text: '- one\n- ', caret: 8 });
  });

  it('continues a task list unchecked, even from a ticked item', () => {
    // Carrying the tick forward would record work nobody did.
    expect(continueList('- [x] done', 10)).toEqual({ text: '- [x] done\n- [ ] ', caret: 17 });
  });

  it('counts an ordered list on', () => {
    expect(continueList('2) second', 9)).toEqual({ text: '2) second\n3) ', caret: 13 });
  });

  it('ends the list when the item is empty, instead of adding another empty one', () => {
    // Without this the only way out of a list is to delete a marker by hand, which is what
    // makes auto-continuation feel like a trap.
    expect(continueList('- one\n- ', 8)).toEqual({ text: '- one\n', caret: 6 });
  });

  it('keeps the indent of a nested item', () => {
    expect(continueList('  - deep', 8)).toEqual({ text: '  - deep\n  - ', caret: 13 });
  });

  it('stays out of the way mid-line and outside a list', () => {
    // ↵ already means "split here", and a split that also inserted a marker would move the
    // user's second half into a bullet they did not ask for.
    expect(continueList('- one two', 5)).toBeNull();
    expect(continueList('just prose', 10)).toBeNull();
  });
});

describe('⌘B and ⌘I over a selection', () => {
  it('wraps the selection and keeps it selected', () => {
    expect(wrapSelection('make me bold', 8, 12, BOLD_MARKER)).toEqual({
      text: 'make me **bold**',
      start: 10,
      end: 14,
    });
  });

  it('unwraps on a second press rather than doubling the markers', () => {
    // The second press is how a user checks what the first one did; `****bold****` is not
    // an answer.
    expect(wrapSelection('make me **bold**', 10, 14, BOLD_MARKER)).toEqual({
      text: 'make me bold',
      start: 8,
      end: 12,
    });
  });

  it('leaves trailing whitespace outside the markers', () => {
    // `**foo **` is not emphasis in any Markdown dialect, and double-clicking a word selects
    // the space after it in most editors.
    expect(wrapSelection('one two', 0, 4, BOLD_MARKER).text).toBe('**one** two');
  });

  it('leaves the caret between a fresh pair when nothing is selected', () => {
    // So ⌘B and then typing produces bold text, which is what the chord means everywhere.
    expect(wrapSelection('ab', 1, 1, ITALIC_MARKER)).toEqual({ text: 'a**b', start: 2, end: 2 });
  });

  it('does not mistake the inner asterisk of bold text for italics', () => {
    // The regression: unwrapping one `*` inside `**bold**` silently demotes bold to italic —
    // a chord that damages the text it was asked to describe.
    expect(wrapSelection('**bold**', 2, 6, ITALIC_MARKER).text).toBe('***bold***');
  });
});

describe('the read view’s blocks', () => {
  it('carries the source offset of every line, which is what makes a click an edit', () => {
    const blocks = readBlocks('# Title\n- [ ] task\n\nprose');
    expect(blocks.map((b) => b.kind)).toEqual(['heading', 'task', 'blank', 'text']);
    expect(blocks[1]!.line.start).toBe(8);
  });

  it('reads a heading’s level and drops the hashes', () => {
    const blocks = readBlocks('### Deep');
    expect(blocks[0]).toMatchObject({ kind: 'heading', level: 3, text: 'Deep' });
  });

  it('reads a task’s state and its nesting depth', () => {
    const blocks = readBlocks('    - [x] nested and done');
    expect(blocks[0]).toMatchObject({ kind: 'task', checked: true, depth: 2, text: 'nested and done' });
  });

  it('shows an empty source line as an empty line', () => {
    // A read view that collapsed the user's paragraph breaks would be showing a different
    // note from the one they wrote.
    expect(readBlocks('a\n\n\nb').filter((b) => b.kind === 'blank')).toHaveLength(2);
  });
});

describe('inline emphasis', () => {
  it('reads bold, italics and code', () => {
    expect(inlineSpans('a **b** c *d* e `f`')).toEqual([
      { kind: 'plain', text: 'a ' },
      { kind: 'strong', text: 'b' },
      { kind: 'plain', text: ' c ' },
      { kind: 'em', text: 'd' },
      { kind: 'plain', text: ' e ' },
      { kind: 'code', text: 'f' },
    ]);
  });

  it('does not turn a snake_case identifier into emphasis', () => {
    // CommonMark's own rule, and the reason it has it: a note full of code identifiers would
    // otherwise render as italics at random.
    expect(inlineSpans('call snake_case_name now')).toEqual([
      { kind: 'plain', text: 'call snake_case_name now' },
    ]);
  });

  it('leaves an unclosed marker as the characters the user typed', () => {
    // Half-typed emphasis is the normal state of someone typing emphasis.
    expect(inlineSpans('**half written')).toEqual([{ kind: 'plain', text: '**half written' }]);
  });

  it('treats asterisks inside code as literal', () => {
    expect(inlineSpans('`a * b`')).toEqual([{ kind: 'code', text: 'a * b' }]);
  });
});
