import { describe, expect, it } from 'vitest';
import { wouldLookUp } from './lookups';

/**
 * When Ask offers to turn look-ups on. Asymmetric like the calculator's corpus: offering on a
 * question that needed nothing costs one click, and not offering on one that did costs an
 * answer that cannot see the clip — so the patterns are about the user's own things.
 */
describe('wouldLookUp', () => {
  it('offers on questions about what the user copied, saved or wrote', () => {
    for (const q of [
      'What was the tracking number I copied Tuesday?',
      'what did I copy this morning?',
      "the address I copied earlier — what's the postcode",
      'find the link I saved last week',
      'what did I write about the lease?',
      'summarise my notes on the offsite',
      'is it in my clipboard history?',
      'something from my clips about Sarah',
      'the code I pasted yesterday',
      "what's the wifi password I copied",
    ]) {
      expect(wouldLookUp(q), q).toBe(true);
    }
  });

  it('stays out of the way of every other question', () => {
    for (const q of [
      'days until christmas',
      '70 F to C',
      'draft a reply saying I will be late',
      'how do I copy a file in bash',
      'explain this error',
      'write a haiku about jackdaws',
      'what is a clipboard manager',
      'translate this to French',
    ]) {
      expect(wouldLookUp(q), q).toBe(false);
    }
  });
});
