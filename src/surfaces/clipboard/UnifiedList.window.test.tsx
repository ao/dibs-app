/**
 * The windowed `UnifiedList` (bug hunt 040 #7), from outside: what the re-check tried to break.
 *
 * jsdom lays nothing out, so the listbox's height and scroll offset are given here — the viewport
 * the list measures — and `ResizeObserver`, which jsdom lacks, is a fake that is told when the
 * listbox changes size, as WebKit tells the real one.
 */
import { act, fireEvent, render } from '@testing-library/react';
import type { Clip } from '@dibs/api';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { UnifiedList, WINDOW_FROM } from './UnifiedList';
import type { Section, SectionId } from './rows';
import { makeClip } from './testing';

const ROW = 30;

function clipSection(id: SectionId, title: string, clips: readonly Clip[]): Section {
  return { id, title, rows: clips.map((clip) => ({ type: 'clip' as const, id: clip.id, ranked: { clip, spans: [], labelSpans: [] } })) };
}

function clips(n: number, prefix = 'c'): Clip[] {
  return Array.from({ length: n }, (_, i) => makeClip({ id: `${prefix}${i}`, previewText: `${prefix} ${i}` }));
}

function draw(sections: readonly Section[], selectedIndex = 0, renderClip = (clip: Clip) => <span>{clip.previewText}</span>) {
  const ui = (at: number) => (
    <UnifiedList
      sections={sections}
      selectedIndex={at}
      rowHeight={ROW}
      onSelect={() => {}}
      onActivate={() => {}}
      renderClip={renderClip}
    />
  );
  const view = render(ui(selectedIndex));
  const listbox = view.container.querySelector<HTMLElement>('[role="listbox"]')!;
  return { ...view, listbox, select: (at: number) => view.rerender(ui(at)) };
}

const drawnTexts = (root: HTMLElement) => [...root.querySelectorAll('[role="option"]')].map((o) => o.textContent ?? '');

/** The listbox's laid-out height, as `clientHeight` reports it; 0 elsewhere, as in jsdom. */
let viewportHeight = 0;
const realClientHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientHeight');

/** The fake `ResizeObserver`s, so a test can say "the listbox is now this tall". */
let observers: { callback: ResizeObserverCallback; targets: Element[] }[] = [];
class FakeResizeObserver {
  private readonly entry: { callback: ResizeObserverCallback; targets: Element[] };
  constructor(callback: ResizeObserverCallback) {
    this.entry = { callback, targets: [] };
    observers.push(this.entry);
  }
  observe(target: Element) {
    this.entry.targets.push(target);
  }
  unobserve() {}
  disconnect() {
    observers = observers.filter((o) => o !== this.entry);
  }
}

function resizeTo(height: number) {
  viewportHeight = height;
  act(() => {
    for (const o of observers) {
      o.callback(o.targets.map((target) => ({ target }) as ResizeObserverEntry), o as unknown as ResizeObserver);
    }
  });
}

/** The listbox scrolled to `top`, as WebKit would report it — jsdom keeps no scroll offset. */
function scrollTo(listbox: HTMLElement, top: number) {
  Object.defineProperty(listbox, 'scrollTop', { configurable: true, writable: true, value: top });
}

beforeEach(() => {
  viewportHeight = 0;
  observers = [];
  Object.defineProperty(HTMLElement.prototype, 'clientHeight', {
    configurable: true,
    get(this: HTMLElement) {
      return this.getAttribute('role') === 'listbox' ? viewportHeight : 0;
    },
  });
  vi.stubGlobal('ResizeObserver', FakeResizeObserver);
});

afterEach(() => {
  if (realClientHeight) Object.defineProperty(HTMLElement.prototype, 'clientHeight', realClientHeight);
  vi.unstubAllGlobals();
});

describe('Scenario: a long list follows the viewport it is in', () => {
  it('When the panel is made taller, Then the rows the taller list shows are drawn — not blank stand-ins', () => {
    viewportHeight = 300;
    const { container } = draw([clipSection('clips', '', clips(1000))]);
    // Ten rows on screen, the overscan below them, and the cursor's neighbours.
    expect(drawnTexts(container)).not.toContain('c 49');
    resizeTo(1500);
    // Fifty rows on screen now: every one of them drawn.
    for (let i = 0; i < 50; i += 1) expect(drawnTexts(container)).toContain(`c ${i}`);
  });

  it('When the list is scrolled far down, Then the rows on screen there are drawn, and the cursor’s row still is', () => {
    viewportHeight = 300;
    const { container, listbox } = draw([clipSection('clips', '', clips(1000))], 3);
    scrollTo(listbox, 600 * ROW);
    fireEvent.scroll(listbox);
    const texts = drawnTexts(container);
    for (let i = 600; i < 610; i += 1) expect(texts).toContain(`c ${i}`);
    expect(texts).toContain('c 3');
    expect(container.querySelector('[aria-selected="true"]')?.textContent).toBe('c 3');
  });

  it('When ↓ walks the first 300 rows, Then every row the cursor lands on is drawn and is the selected option, at its position in the whole list', () => {
    viewportHeight = 300;
    const { container, select } = draw([clipSection('clips', '', clips(1000))]);
    for (let at = 0; at < 300; at += 1) {
      select(at);
      const selected = container.querySelector('[aria-selected="true"]');
      expect(selected?.textContent).toBe(`c ${at}`);
      expect(selected?.getAttribute('aria-posinset')).toBe(String(at + 1));
      expect(selected?.getAttribute('aria-setsize')).toBe('1000');
    }
  });

  it('Two sections with headers, just over the window: each drawn row keeps its place in the one sequence, and the height is the whole list’s', () => {
    viewportHeight = 300;
    const sections = [clipSection('kept', 'Pinned', clips(80, 'p')), clipSection('clips', 'Clips', clips(WINDOW_FROM - 80, 'c'))];
    const { container, listbox } = draw(sections, WINDOW_FROM - 1);
    const positions = [...container.querySelectorAll('[role="option"]')].map((o) => [o.textContent, o.getAttribute('aria-posinset'), o.getAttribute('aria-setsize')]);
    for (const [text, at, size] of positions) {
      const [prefix, n] = (text ?? '').split(' ');
      expect(Number(at)).toBe(prefix === 'p' ? Number(n) + 1 : 80 + Number(n) + 1);
      expect(size).toBe(String(WINDOW_FROM));
    }
    // The cursor's row — the very last — is drawn under its own header.
    expect(container.querySelector('[aria-selected="true"]')?.closest('[role="group"]')?.getAttribute('aria-label')).toBe('Clips');
    const stoodIn = [...listbox.querySelectorAll<HTMLElement>('.dibs-hub-standin')].reduce((h, el) => h + parseFloat(el.style.height), 0);
    expect(stoodIn + positions.length * ROW).toBe(WINDOW_FROM * ROW);
    expect(listbox.querySelectorAll('.dibs-hub-groupheader')).toHaveLength(2);
  });

  it('When the list scrolls without either edge reaching another row, Then nothing is drawn again; forty rows on, and those rows are', () => {
    // 9½ rows: the bottom edge is in row 9 from 0 px to 14 px down, and the top edge in row 0.
    viewportHeight = 285;
    const renderClip = vi.fn((clip: Clip) => <span>{clip.previewText}</span>);
    const { container, listbox } = draw([clipSection('clips', '', clips(1000))], 0, renderClip);
    renderClip.mockClear();
    for (const top of [1, 5, 10, 14]) {
      scrollTo(listbox, top);
      fireEvent.scroll(listbox);
    }
    expect(renderClip).not.toHaveBeenCalled();
    scrollTo(listbox, 40 * ROW);
    fireEvent.scroll(listbox);
    expect(renderClip).toHaveBeenCalled();
    expect(drawnTexts(container)).toContain('c 45');
  });

  it('One row under the window, nothing is stood in for, scrolled or not', () => {
    viewportHeight = 300;
    const { container, listbox } = draw([clipSection('clips', '', clips(WINDOW_FROM - 1))]);
    scrollTo(listbox, 100 * ROW);
    fireEvent.scroll(listbox);
    expect(drawnTexts(container)).toHaveLength(WINDOW_FROM - 1);
    expect(listbox.querySelector('.dibs-hub-standin')).toBeNull();
  });
});
