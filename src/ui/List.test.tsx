import { fireEvent, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useEffect, useState } from 'react';
import { describe, expect, it, vi } from 'vitest';
import { Detail } from './Detail';
import { List } from './List';

const ITEMS = ['alpha', 'beta', 'gamma'];

function Harness({ onActivate }: { onActivate?: (i: number) => void }) {
  const [selected, setSelected] = useState(0);
  return (
    <List
      items={ITEMS}
      selectedIndex={selected}
      onSelectionChange={setSelected}
      onActivate={onActivate}
      renderItem={(item) => <span>{item}</span>}
      getKey={(_, i) => String(i)}
    />
  );
}

describe('List', () => {
  it('renders every item', () => {
    render(<Harness />);
    for (const item of ITEMS) expect(screen.getByText(item)).toBeInTheDocument();
  });

  it('marks the selected row for assistive technology', () => {
    render(<Harness />);
    expect(screen.getByText('alpha').closest('[role="option"]'))
      .toHaveAttribute('aria-selected', 'true');
  });

  it('moves selection with arrow keys', async () => {
    const user = userEvent.setup();
    render(<Harness />);
    await user.keyboard('{ArrowDown}');
    expect(screen.getByText('beta').closest('[role="option"]'))
      .toHaveAttribute('aria-selected', 'true');
  });

  it('clamps selection at the last item rather than wrapping', async () => {
    const user = userEvent.setup();
    render(<Harness />);
    await user.keyboard('{ArrowDown}{ArrowDown}{ArrowDown}{ArrowDown}');
    expect(screen.getByText('gamma').closest('[role="option"]'))
      .toHaveAttribute('aria-selected', 'true');
  });

  it('ignores a repeated Enter because it is still the same physical press', () => {
    // Destructive actions use Enter twice. Letting the browser's repeat keydowns through turns
    // one held press into both answers before the surface can enforce its confirmation boundary.
    const onActivate = vi.fn();
    render(<Harness onActivate={onActivate} />);

    fireEvent.keyDown(document, { key: 'Enter', repeat: true });

    expect(onActivate).not.toHaveBeenCalled();
  });

  it('activates the selected item on Enter', async () => {
    const user = userEvent.setup();
    const onActivate = vi.fn();
    render(<Harness onActivate={onActivate} />);
    await user.keyboard('{ArrowDown}{Enter}');
    expect(onActivate).toHaveBeenCalledWith(1);
  });

  it('does not take ⌘↵ or ⌃↵ for ↵', async () => {
    // A chord a surface may mean something else by: ⌘↵ asks AI in the hub, and over the actions
    // overlay it ran the selected verb instead.
    const user = userEvent.setup();
    const onActivate = vi.fn();
    render(<Harness onActivate={onActivate} />);
    await user.keyboard('{Meta>}{Enter}{/Meta}{Control>}{Enter}{/Control}');
    expect(onActivate).not.toHaveBeenCalled();
    await user.keyboard('{Enter}');
    expect(onActivate).toHaveBeenCalledTimes(1);
  });

  it('activates on click', async () => {
    const user = userEvent.setup();
    const onActivate = vi.fn();
    render(<Harness onActivate={onActivate} />);
    await user.click(screen.getByText('gamma'));
    expect(onActivate).toHaveBeenCalledWith(
      2,
      expect.objectContaining({ source: 'pointer', repeat: false }),
    );
  });

  it('forgets a pointer press dragged off the row before VoiceOver activates it', () => {
    const onActivate = vi.fn();
    render(<Harness onActivate={onActivate} />);
    const row = screen.getByText('alpha').closest('[role="option"]')!;

    fireEvent.pointerDown(row);
    fireEvent.pointerLeave(row, { buttons: 1 });
    fireEvent.click(row, { detail: 0 });

    expect(onActivate).toHaveBeenCalledWith(
      0,
      expect.objectContaining({ source: 'assistive', repeat: false }),
    );
  });
});

/**
 * A composition owns the bare keys (`TKT-063`, half one).
 *
 * `List` listens on `document`, because the filter field above it keeps DOM focus — so it
 * hears every ↑ ↓ ↵ the user presses *into the candidate window* of a Japanese, Chinese or
 * Korean input method, and it used to act on all of them. In the ⌘K verb panel that was:
 * ↓ to reach the second candidate moved the verb selection, and ↵ to accept it ran the verb
 * — `app.trash` included, whose confirmation is also armed and answered by ↵.
 */
describe('List, while an input method is composing', () => {
  function Spied() {
    const [selected, setSelected] = useState(1);
    return (
      <List
        items={ITEMS}
        selectedIndex={selected}
        onSelectionChange={(i) => {
          onSelectionChange(i);
          setSelected(i);
        }}
        onActivate={onActivate}
        renderItem={(item) => <span>{item}</span>}
        getKey={(_, i) => String(i)}
      />
    );
  }
  const onSelectionChange = vi.fn();
  const onActivate = vi.fn();

  function press(key: string, init: KeyboardEventInit = {}): boolean {
    // `fireEvent` returns false when the handler called `preventDefault` — which is the
    // other half of "the list took the key": a cancelled ↵ is one the input method may
    // never get.
    return fireEvent.keyDown(document, { key, ...init });
  }

  it('leaves ↑ ↓ and ↵ to the candidate window, and cancels none of them', () => {
    onSelectionChange.mockClear();
    onActivate.mockClear();
    render(<Spied />);

    expect(press('ArrowDown', { isComposing: true, keyCode: 229 })).toBe(true);
    expect(press('ArrowUp', { isComposing: true, keyCode: 229 })).toBe(true);
    expect(press('Enter', { isComposing: true, keyCode: 229 })).toBe(true);

    expect(onSelectionChange).toHaveBeenCalledTimes(0);
    expect(onActivate).toHaveBeenCalledTimes(0);
  });

  it('leaves alone the ↵ WebKit delivers after compositionend, which carries only keyCode 229', () => {
    // WebKit runs the input method before the DOM keydown, so the ↵ that accepted the
    // candidate arrives with the composition already over and `isComposing` false. See
    // `isImeKeystroke`.
    onActivate.mockClear();
    render(<Spied />);

    fireEvent.compositionEnd(document.body, { data: '日本' });
    expect(press('Enter', { isComposing: false, keyCode: 229 })).toBe(true);

    expect(onActivate).toHaveBeenCalledTimes(0);
  });

  it('still moves and activates on the same keys with no composition open', () => {
    // The control: without it the two tests above pass against a list that ignores every
    // key, which is the disablement the guard must not become.
    onSelectionChange.mockClear();
    onActivate.mockClear();
    render(<Spied />);

    expect(press('ArrowDown', { keyCode: 40 })).toBe(false);
    expect(press('ArrowUp', { keyCode: 38 })).toBe(false);
    expect(press('Enter', { keyCode: 13 })).toBe(false);

    expect(onSelectionChange.mock.calls).toEqual([[2], [1]]);
    expect(onActivate.mock.calls).toEqual([[1]]);
  });

  it('keeps a ⌘ chord, which is the app\'s even mid-composition', () => {
    // `isImeKeystroke`'s other half. ⌘↓ is not a candidate-window key.
    onSelectionChange.mockClear();
    render(<Spied />);

    press('ArrowDown', { isComposing: true, keyCode: 229, metaKey: true });

    expect(onSelectionChange).toHaveBeenCalledTimes(1);
  });
});

/**
 * Header rows — ⌘M's provider headers, which label the models under them and are not models.
 *
 * A header has to be in the list, between the groups it separates, but it must not be a
 * *choice*: the fast path in ⌘M is "type three letters, ↵", and a ↵ that landed on a header
 * would open a key prompt instead of picking the model the user was looking at.
 */
describe('List, with header rows', () => {
  const ROWS = ['# fruit', 'apple', 'pear', '# empty', '# veg', 'leek'];
  const onFix = vi.fn();

  function Grouped({ onActivate }: { onActivate?: (i: number) => void }) {
    const [selected, setSelected] = useState(1);
    return (
      <List
        items={ROWS}
        selectedIndex={selected}
        onSelectionChange={setSelected}
        onActivate={onActivate}
        isHeader={(row) => row.startsWith('#')}
        renderItem={(row) =>
          row.startsWith('#') ? (
            <>
              <span>{row}</span>
              <button type="button" onClick={() => onFix(row)}>
                Fix {row}
              </button>
            </>
          ) : (
            <span>{row}</span>
          )
        }
        getKey={(row) => row}
      />
    );
  }

  const option = (text: string) => screen.getByText(text).closest('[role="option"]');

  it('draws a header as a label and counts only the options', () => {
    render(<Grouped />);
    const options = screen.getAllByRole('option');
    expect(options.map((o) => o.textContent)).toEqual(['apple', 'pear', 'leek']);
    // "option 3 of 3": a screen reader is told about choices, and a header is not one.
    expect(options.map((o) => o.getAttribute('aria-posinset'))).toEqual(['1', '2', '3']);
    expect(options.every((o) => o.getAttribute('aria-setsize') === '3')).toBe(true);
    expect(screen.getByText('# veg').closest('[role="option"]')).toBeNull();
  });

  it('steps over headers with the arrow keys, and still clamps at the ends', async () => {
    const user = userEvent.setup();
    render(<Grouped />);
    await user.keyboard('{ArrowDown}');
    expect(option('pear')).toHaveAttribute('aria-selected', 'true');
    // Two headers between pear and leek, and one ↓ crosses both.
    await user.keyboard('{ArrowDown}');
    expect(option('leek')).toHaveAttribute('aria-selected', 'true');
    await user.keyboard('{ArrowDown}');
    expect(option('leek')).toHaveAttribute('aria-selected', 'true');
    await user.keyboard('{ArrowUp}{ArrowUp}{ArrowUp}');
    // Never onto `# fruit` above apple: the first option is as far up as selection goes.
    expect(option('apple')).toHaveAttribute('aria-selected', 'true');
  });

  it('never activates a header, by click', async () => {
    const user = userEvent.setup();
    const onActivate = vi.fn();
    render(<Grouped onActivate={onActivate} />);
    await user.click(screen.getByText('# veg'));
    expect(onActivate).not.toHaveBeenCalled();
    await user.click(screen.getByText('leek'));
    expect(onActivate).toHaveBeenCalledWith(
      5,
      expect.objectContaining({ source: 'pointer', repeat: false }),
    );
  });

  it('leaves ↵ on a header’s own button to the button', async () => {
    // The list listens on `document`, so without this a ↵ on "Fix" would have picked the
    // selected option *and* cancelled the button's own activation.
    const user = userEvent.setup();
    const onActivate = vi.fn();
    onFix.mockClear();
    render(<Grouped onActivate={onActivate} />);
    screen.getByRole('button', { name: 'Fix # veg' }).focus();
    await user.keyboard('{Enter}');
    expect(onFix).toHaveBeenCalledWith('# veg');
    expect(onActivate).not.toHaveBeenCalled();
  });
});

/**
 * A key pressed the moment the rows on screen change.
 *
 * React yields after every commit, to let the page paint, and runs that commit's passive effects
 * in a later task. A `document` listener bound in `useEffect` lags the rows it serves by that
 * task: a ↵ in between finds no listener on a list that has just appeared, the previous rows' on
 * a list whose rows have just changed, and a listener still attached to a list that has just
 * gone. In the ⌘K panel the first of those was a flake under load (`ActionsPanel.test.tsx`).
 *
 * Each test presses the key from a MutationObserver that sees the change, which is the earliest
 * anything can see it, so it lands in that window every time. The rows come from a promise, as
 * they do from Rust, so the commit is React's own scheduling and not `act()`'s, which would run
 * the effects at once.
 */
describe('List, on a key pressed the moment its rows change', () => {
  function deferred<T>(): { promise: Promise<T>; resolve: (value: T) => void } {
    let resolve: (value: T) => void = () => {};
    const promise = new Promise<T>((settle) => {
      resolve = settle;
    });
    return { promise, resolve };
  }

  /** The rows a promise answers with, and `onActivate` told the row — through this render's rows. */
  function Late({ rows, onActivate }: { rows: Promise<string[]>; onActivate: (row: string | undefined) => void }) {
    const [items, setItems] = useState<string[]>([]);
    const [selected, setSelected] = useState(0);
    useEffect(() => {
      void rows.then(setItems);
    }, [rows]);
    if (items.length === 0) return <p>No rows</p>;
    return (
      <List
        items={items}
        selectedIndex={selected}
        onSelectionChange={setSelected}
        onActivate={(i) => onActivate(items[i])}
        renderItem={(item) => <span>{item}</span>}
        getKey={(item) => item}
      />
    );
  }

  /** ↵ on the document from the first DOM change after which `seen()` holds. */
  function enterWhen(seen: () => boolean): { pressed: () => boolean; stop: () => void } {
    let pressed = false;
    const observer = new MutationObserver(() => {
      if (pressed || !seen()) return;
      pressed = true;
      fireEvent.keyDown(document, { key: 'Enter' });
    });
    observer.observe(document.body, { childList: true, subtree: true, characterData: true });
    return { pressed: () => pressed, stop: () => observer.disconnect() };
  }

  it('activates on a ↵ pressed the moment the list appears', async () => {
    const onActivate = vi.fn();
    const rows = deferred<string[]>();
    render(<Late rows={rows.promise} onActivate={onActivate} />);

    const enter = enterWhen(() => screen.queryByRole('listbox') !== null);
    try {
      rows.resolve(['alpha', 'beta']);
      await screen.findByRole('listbox');
    } finally {
      enter.stop();
    }

    expect(enter.pressed()).toBe(true);
    expect(onActivate.mock.calls).toEqual([['alpha']]);
  });

  it('activates the row on screen on a ↵ pressed the moment the rows change', async () => {
    const onActivate = vi.fn();
    const first = deferred<string[]>();
    const { rerender } = render(<Late rows={first.promise} onActivate={onActivate} />);
    first.resolve(['alpha']);
    await screen.findByText('alpha');

    const next = deferred<string[]>();
    rerender(<Late rows={next.promise} onActivate={onActivate} />);
    const enter = enterWhen(() => screen.queryByText('beta') !== null);
    try {
      next.resolve(['beta']);
      await screen.findByText('beta');
    } finally {
      enter.stop();
    }

    expect(enter.pressed()).toBe(true);
    // Not `alpha`: the row ↵ runs is the one the user is looking at.
    expect(onActivate.mock.calls).toEqual([['beta']]);
  });

  it('does not activate on a ↵ pressed the moment the list goes away', async () => {
    const onActivate = vi.fn();
    const first = deferred<string[]>();
    const { rerender } = render(<Late rows={first.promise} onActivate={onActivate} />);
    first.resolve(['alpha']);
    await screen.findByText('alpha');

    const next = deferred<string[]>();
    rerender(<Late rows={next.promise} onActivate={onActivate} />);
    const enter = enterWhen(() => screen.queryByRole('listbox') === null);
    try {
      next.resolve([]);
      await screen.findByText('No rows');
    } finally {
      enter.stop();
    }

    expect(enter.pressed()).toBe(true);
    // A list that is no longer on screen runs nothing.
    expect(onActivate).not.toHaveBeenCalled();
  });
});

describe('Detail', () => {
  // Maccy's single biggest preview-pane complaint (spec §15.4): long text is
  // truncated and "just disappears" because it cannot be selected. Pin that
  // down as a regression test, not a hope.
  it('keeps the preview body selectable', () => {
    const { container } = render(<Detail>Some previewed clip content</Detail>);
    const body = container.querySelector('.dibs-detail-body');
    expect(body).not.toBeNull();
    expect(getComputedStyle(body as Element).userSelect).not.toBe('none');
  });
});
