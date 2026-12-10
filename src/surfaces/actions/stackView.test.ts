import { describe, expect, it } from 'vitest';
import { describeEffect, describeResult, stackBadge, stackView } from './stackView';
import type { StackState } from './types';

const idle: StackState = { phase: 'idle' };
const marking: StackState = { phase: 'marking', items: ['a', 'b', 'c'] };
const draining: StackState = { phase: 'draining', items: ['a', 'b', 'c'], next: 1 };

const OPTIONS = { pastes: true, nextLabel: '⌘⇧V' };

describe('stackView', () => {
  it('hides the bar entirely when there is no stack', () => {
    // The bar's absence is how the user knows ⌘⇧V will do nothing. An empty bar
    // would say the opposite.
    expect(stackView(idle).visible).toBe(false);
    expect(stackView(idle).label).toBe('');
    expect(stackView(idle).nextId).toBeNull();
  });

  it('counts what is marked while marking', () => {
    const view = stackView(marking);
    expect(view.visible).toBe(true);
    expect(view.label).toBe('3 marked');
    expect(view.pendingCount).toBe(3);
    expect(view.drainedCount).toBe(0);
    expect(view.nextId).toBe('a');
  });

  it('splits drained from pending while draining', () => {
    const view = stackView(draining);
    expect(view.drained).toEqual(['a']);
    expect(view.pending).toEqual(['b', 'c']);
    // Progress, not remaining: the user is watching a queue empty, and "1 of 3"
    // answers "where am I" without arithmetic.
    expect(view.label).toBe('1 of 3 pasted');
    expect(view.nextId).toBe('b');
  });
});

describe('stackBadge', () => {
  it('numbers pending clips in paste order, 1-based', () => {
    expect(stackBadge(marking, 'a')).toBe(1);
    expect(stackBadge(marking, 'c')).toBe(3);
  });

  it('renumbers from the cursor once draining has started', () => {
    // `b` is next, so it is 1 — the number the user cares about is "how many
    // more ⌘⇧V until this one", not the position it was marked in.
    expect(stackBadge(draining, 'b')).toBe(1);
    expect(stackBadge(draining, 'c')).toBe(2);
  });

  it('drops the badge from a clip that has already been pasted', () => {
    // Keeping the number would imply it is still queued.
    expect(stackBadge(draining, 'a')).toBeNull();
  });

  it('has no badge for a clip that was never marked', () => {
    expect(stackBadge(marking, 'zz')).toBeNull();
    expect(stackBadge(idle, 'a')).toBeNull();
  });
});

describe('describeEffect', () => {
  it('says nothing at all when nothing happened', () => {
    // ⌘⇧V with no stack is a key press for a feature the user has not started
    // using. A toast explaining that would fire on every stray keystroke.
    expect(describeEffect({ type: 'nothing' }, OPTIONS)).toBeNull();
  });

  it('names the position a mark took', () => {
    expect(describeEffect({ type: 'marked', id: 'a', position: 1 }, OPTIONS)?.message).toBe(
      'Marked — 1 item in the stack.',
    );
    expect(describeEffect({ type: 'marked', id: 'b', position: 2 }, OPTIONS)?.message).toBe(
      'Marked — 2 items in the stack.',
    );
  });

  it('tells the user how to get the next item, and stops when there is none', () => {
    expect(describeEffect({ type: 'paste', id: 'a', remaining: 2 }, OPTIONS)?.message).toBe(
      'Pasted. 2 to go — ⌘⇧V for the next.',
    );
    expect(describeEffect({ type: 'paste', id: 'c', remaining: 0 }, OPTIONS)?.message).toBe(
      'Pasted the last item. Stack empty.',
    );
  });

  it('says "Copied" when paste-back is off', () => {
    // `behavior.pasteAutomatically` off means the clipboard was written and
    // nothing was typed anywhere. Saying "Pasted" is a lie the user discovers by
    // looking at an unchanged text field.
    const message = describeEffect({ type: 'paste', id: 'a', remaining: 0 }, { ...OPTIONS, pastes: false });
    expect(message?.message).toBe('Copied the last item. Stack empty.');
  });

  it('uses the configured accelerator, not a hardcoded ⌘⇧V', () => {
    const message = describeEffect({ type: 'paste', id: 'a', remaining: 1 }, { ...OPTIONS, nextLabel: '⌃⌥N' });
    expect(message?.message).toContain('⌃⌥N');
  });

  it('reports how many items a join spent', () => {
    expect(describeEffect({ type: 'join', ids: ['a', 'b'], separator: '\n' }, OPTIONS)?.message).toBe(
      'Pasted 2 items joined.',
    );
  });

  it('stays quiet about clearing a stack that was already empty', () => {
    expect(describeEffect({ type: 'cleared', was: 0 }, OPTIONS)).toBeNull();
    expect(describeEffect({ type: 'cleared', was: 3 }, OPTIONS)?.message).toBe(
      'Stack cleared — 3 items dropped.',
    );
  });
});

describe('describeResult', () => {
  it('reports the two results that changed the history as copied and kept', () => {
    expect(describeResult({ type: 'replaceClip', text: 'x' }, 'Pretty-print JSON')?.message).toBe(
      'Copied and kept in your history.',
    );
    expect(describeResult({ type: 'newClip', text: 'x' }, 'SHA-256')?.message).toBe(
      'Copied and kept in your history.',
    );
  });

  it('passes an action’s own toast through unedited', () => {
    const result = describeResult({ type: 'toast', message: 'jq: parse error', variant: 'error' }, 'Run jq');
    expect(result).toEqual({ message: 'jq: parse error', variant: 'error' });
  });

  it('says nothing for the results that are not news', () => {
    // `close` is an instruction to the panel, and `none` is "it worked, quietly".
    // A toast for either would be noise on the most common path.
    expect(describeResult({ type: 'close' }, 'Reveal in Finder')).toBeNull();
    expect(describeResult({ type: 'none' }, 'Reveal in Finder')).toBeNull();
  });
});
