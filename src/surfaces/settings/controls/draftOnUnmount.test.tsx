/**
 * A Settings field still holding an edit when it goes away commits it, as a blur would.
 *
 * ⎋ closes Settings without a blur, and so does a press on the pane's title row — its drag
 * handle, which cancels the press and so leaves the focus where it was (`ui/dragRegion.ts`).
 * Either dropped what was typed into a one-line text, a number or a hex colour (re-check of
 * fx-drag, 2026-10-30, #24). The long-text field already committed on unmount; these are the
 * three that did not. Each commits only what a blur would: the number and the colour only when
 * they are valid, and nothing that equals what is stored.
 */
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import { ColorField } from './ColorField';
import { NumberField } from './NumberField';
import { TextField } from './TextField';

describe('a text setting', () => {
  it('commits a draft it still holds when it is unmounted', async () => {
    const onCommit = vi.fn();
    const user = userEvent.setup();
    const { unmount } = render(<TextField id="t" labelledBy="l" value={'\\n'} onCommit={onCommit} />);
    const field = screen.getByRole('textbox');
    await user.clear(field);
    await user.type(field, ' | ');
    expect(onCommit).not.toHaveBeenCalled();
    // The pane closes with the focus still in the field: no blur comes first.
    unmount();
    expect(onCommit).toHaveBeenCalledTimes(1);
    expect(onCommit).toHaveBeenCalledWith(' | ');
  });

  it('commits nothing when the draft is what is stored', () => {
    const onCommit = vi.fn();
    const { unmount } = render(<TextField id="t" labelledBy="l" value="kept" onCommit={onCommit} />);
    unmount();
    expect(onCommit).not.toHaveBeenCalled();
  });
});

describe('a number setting', () => {
  function mount(onCommit: (n: number) => void) {
    const mounted = render(
      <NumberField id="n" labelledBy="l" value={15} min={11} max={22} limitedDefault={15} onCommit={onCommit} />,
    );
    return { field: screen.getByRole('spinbutton'), unmount: mounted.unmount };
  }

  it('commits the whole number a typed draft rounds to', async () => {
    const onCommit = vi.fn();
    const user = userEvent.setup();
    const { field, unmount } = mount(onCommit);
    await user.clear(field);
    await user.type(field, '18.7');
    expect(onCommit).not.toHaveBeenCalled();
    unmount();
    expect(onCommit).toHaveBeenCalledTimes(1);
    expect(onCommit).toHaveBeenCalledWith(18);
  });

  it('commits nothing for an empty draft, or one that rounds to what is stored', async () => {
    const onCommit = vi.fn();
    const user = userEvent.setup();
    const empty = mount(onCommit);
    await user.clear(empty.field);
    empty.unmount();
    const same = mount(onCommit);
    await user.clear(same.field);
    await user.type(same.field, '15.2');
    same.unmount();
    expect(onCommit).not.toHaveBeenCalled();
  });
});

describe('a colour setting', () => {
  function mount(onChange: (hex: string) => void) {
    const mounted = render(
      <ColorField id="c" labelledBy="l" itemLabel="Highlight" value="#1E40AF" onChange={onChange} />,
    );
    return { hex: screen.getByLabelText('Highlight hex value'), unmount: mounted.unmount };
  }

  it('commits a valid hex code typed and not yet committed, once', async () => {
    const onChange = vi.fn();
    const user = userEvent.setup();
    const { hex, unmount } = mount(onChange);
    await user.clear(hex);
    await user.type(hex, 'ff8800');
    expect(onChange).not.toHaveBeenCalled();
    unmount();
    expect(onChange).toHaveBeenCalledTimes(1);
    expect(onChange).toHaveBeenCalledWith('#FF8800');
  });

  it('commits nothing for a code that is not a colour, or is the stored one in other case', async () => {
    const onChange = vi.fn();
    const user = userEvent.setup();
    const bad = mount(onChange);
    await user.clear(bad.hex);
    await user.type(bad.hex, '#12');
    bad.unmount();
    const same = mount(onChange);
    await user.clear(same.hex);
    await user.type(same.hex, '1e40af');
    same.unmount();
    expect(onChange).not.toHaveBeenCalled();
  });
});
