import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { describe, expect, it, vi } from 'vitest';
import { VirtualList } from './VirtualList';

const ROW_HEIGHT = 44;

function Harness({
  count,
  onActivate = () => {},
  onHover,
}: {
  count: number;
  onActivate?: (i: number) => void;
  onHover?: (i: number, x: number, y: number) => void;
}) {
  const [selected, setSelected] = useState(0);
  return (
    <>
      <VirtualList
        count={count}
        rowHeight={ROW_HEIGHT}
        selectedIndex={selected}
        getKey={(i) => `row-${i}`}
        renderRow={(i) => <span>{`row ${i}`}</span>}
        onSelect={setSelected}
        onActivate={onActivate}
        onHover={onHover}
        ariaLabel="Rows"
      />
      {/* The panel owns the keymap, so the harness supplies one. */}
      <button type="button" onClick={() => setSelected((i) => Math.min(i + 1, count - 1))}>
        next
      </button>
      <span data-testid="selected">{selected}</span>
    </>
  );
}

function renderedRowCount(): number {
  return screen.getAllByRole('option').length;
}

describe('VirtualList', () => {
  it('mounts only a window of rows, not the whole history', () => {
    render(<Harness count={999} />);
    // The whole point: 999 clips must not become 999 DOM nodes. The history cap
    // is 1,000,000 (spec §15.5.1), so this has to be independent of `count`.
    expect(renderedRowCount()).toBeLessThan(60);
    expect(screen.getByText('row 0')).toBeInTheDocument();
    expect(screen.queryByText('row 998')).not.toBeInTheDocument();
  });

  it('draws the same number of rows for 999 items as for 100,000', () => {
    const { unmount } = render(<Harness count={999} />);
    const small = renderedRowCount();
    unmount();
    render(<Harness count={100_000} />);
    expect(renderedRowCount()).toBe(small);
  });

  it('sizes the scroll area for every item, so the scrollbar is honest', () => {
    const { container } = render(<Harness count={999} />);
    const sizer = container.querySelector('.dibs-hub-vsizer') as HTMLElement;
    expect(sizer.style.height).toBe(`${999 * ROW_HEIGHT}px`);
  });

  it('positions each row by index', () => {
    render(<Harness count={10} />);
    const row = screen.getByText('row 3').closest('[role="option"]') as HTMLElement;
    expect(row.style.top).toBe(`${3 * ROW_HEIGHT}px`);
    expect(row.style.height).toBe(`${ROW_HEIGHT}px`);
  });

  it('scrolls a selection below the fold into the window', async () => {
    const user = userEvent.setup();
    render(<Harness count={999} />);
    const next = screen.getByRole('button', { name: 'next' });

    for (let i = 0; i < 40; i++) await user.click(next);

    expect(screen.getByTestId('selected')).toHaveTextContent('40');
    const row = screen.getByText('row 40').closest('[role="option"]');
    expect(row).toHaveAttribute('aria-selected', 'true');
    // ...and the row that scrolled off the top is no longer mounted.
    expect(screen.queryByText('row 0')).not.toBeInTheDocument();
  });

  it('reports position within the whole navigable sequence', () => {
    render(<Harness count={20} />);
    const row = screen.getByText('row 0').closest('[role="option"]');
    expect(row).toHaveAttribute('aria-posinset', '1');
    expect(row).toHaveAttribute('aria-setsize', '20');
  });

  /**
   * Hover reports, it does not select.
   *
   * It used to call `onSelect` from `onMouseMove`, which made the pointer and the
   * keyboard share one cursor — so a mouse left resting over a row silently
   * retargeted ↵ and, worse, the delete chord. The panel now keeps a separate
   * preview-only hover cursor (`useHoverPreview`); the list's job is only to
   * report which row and where the pointer was.
   */
  it('reports hover without moving the selection', async () => {
    const user = userEvent.setup();
    const onHover = vi.fn();
    render(<Harness count={20} onHover={onHover} />);

    await user.hover(screen.getByText('row 5'));

    expect(onHover).toHaveBeenCalled();
    expect(onHover.mock.calls.every(([index]) => index === 5)).toBe(true);
    // The coordinates are what let the panel tell real travel from the
    // `mousemove` a browser re-dispatches when the list scrolls under a
    // stationary pointer.
    expect(onHover.mock.calls[0]).toHaveLength(3);
    expect(screen.getByTestId('selected')).toHaveTextContent('0');
  });

  it('selects and activates on click', async () => {
    const user = userEvent.setup();
    const onActivate = vi.fn();
    render(<Harness count={20} onActivate={onActivate} />);

    await user.click(screen.getByText('row 5'));
    expect(onActivate).toHaveBeenCalledWith(5);
    // Selection follows the click too, so a failed paste toasts about the row
    // the user is looking at.
    expect(screen.getByTestId('selected')).toHaveTextContent('5');
  });

  it('renders nothing for an empty list', () => {
    render(<Harness count={0} />);
    expect(screen.queryAllByRole('option')).toHaveLength(0);
  });
});
