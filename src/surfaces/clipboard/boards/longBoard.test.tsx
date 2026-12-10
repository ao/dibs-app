/**
 * A board of 1,000 clips in the field's list (bug hunt 040 #7). `UnifiedList` drew every row of a
 * section, which All's capped lists can afford and a board — or `;` with 1,000 snippets — cannot:
 * a thousand mounted rows, every one re-rendered on each ↓. Past `WINDOW_FROM` rows it draws what is
 * on screen and what is around the cursor, and stands one empty block in for each run of the rest.
 *
 * `renderClip` is called once per clip row drawn: the count the finding asked a Profiler for.
 */
import { render } from '@testing-library/react';
import type { Clip } from '@dibs/api';
import { describe, expect, it } from 'vitest';
import { UnifiedList, WINDOW_FROM } from '../UnifiedList';
import { makeClip } from '../testing';
import type { BoardSummary } from './boardsIpc';
import { boardClipSections } from './sections';

const BIG: BoardSummary = { id: 'b-big', name: 'Big', clipCount: 1000, firstPreview: null, updatedAt: '2026-10-29T10:00:00Z' };
const CLIPS: Clip[] = Array.from({ length: 1000 }, (_, i) => makeClip({ id: `c${i}`, previewText: `clip ${i}` }));
const ROW = 30;

function list(clips: readonly Clip[], selectedIndex: number, renderClip = vi.fn((clip: Clip) => <span>{clip.previewText}</span>)) {
  const sections = boardClipSections(BIG, clips, '', 'fuzzy');
  const ui = (at: number) => (
    <UnifiedList sections={sections} selectedIndex={at} rowHeight={ROW} onSelect={() => {}} onActivate={() => {}} renderClip={renderClip} />
  );
  const view = render(ui(selectedIndex));
  return { ...view, renderClip, select: (at: number) => view.rerender(ui(at)) };
}

const options = (root: HTMLElement) => root.querySelectorAll('[role="option"]');

describe('Scenario: a board of 1,000 clips is windowed (#7)', () => {
  it('draws fewer than 100 rows, and ↓ draws fewer than 100 again', () => {
    const { container, renderClip, select } = list(CLIPS, 0);
    expect(options(container).length).toBeLessThan(100);
    renderClip.mockClear();
    select(1);
    expect(renderClip.mock.calls.length).toBeLessThan(100);
  });

  it('always draws the row the cursor is on, far down too, and the stand-ins keep the list its full height', () => {
    const { container } = list(CLIPS, 900);
    const selected = container.querySelector('[aria-selected="true"]');
    expect(selected?.textContent).toBe('clip 900');
    expect(selected?.getAttribute('aria-posinset')).toBe('901');
    expect(selected?.getAttribute('aria-setsize')).toBe('1000');
    const stoodIn = [...container.querySelectorAll<HTMLElement>('.dibs-hub-standin')].reduce((h, el) => h + parseFloat(el.style.height), 0);
    expect(stoodIn + options(container).length * ROW).toBe(1000 * ROW);
  });

  it('draws every row of a list shorter than the window — All’s capped lists keep their headers by normal flow', () => {
    const { container } = list(CLIPS.slice(0, WINDOW_FROM - 1), 0);
    expect(options(container)).toHaveLength(WINDOW_FROM - 1);
    expect(container.querySelector('.dibs-hub-standin')).toBeNull();
  });
});
