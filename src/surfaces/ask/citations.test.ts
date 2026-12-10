import { describe, expect, it } from 'vitest';
import { parseCitationHref } from './citations';
import { NOTE_LINK } from './links';

describe('parseCitationHref', () => {
  // 0.5.1 moved Dibs's links to one scheme, and migration 13 rewrote the stored ones to it. Catches
  // a parser left on another — every citation in a new answer would draw as a blocked link — and
  // one that reads a clip id under any scheme: 0.5.0's is one such, and an old link inside a clip's
  // copied text must stay text rather than become a chip (Review Focus 4).
  it('a dibs link opens its clip, and a link of any other scheme stays text', () => {
    expect(parseCitationHref('dibs://clip/x')).toEqual({ kind: 'clip', id: 'x' });
    expect(parseCitationHref(`${NOTE_LINK}n1`)).toEqual({ kind: 'note', id: 'n1' });
    expect(parseCitationHref('other://clip/x')).toBeNull();
  });
});
