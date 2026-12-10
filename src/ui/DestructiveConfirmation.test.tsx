import { fireEvent, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { describe, expect, it, vi } from 'vitest';
import { DestructiveConfirmButton } from './DestructiveConfirmation';

function Harness({ onConfirm }: { readonly onConfirm: () => void }) {
  const [open, setOpen] = useState(false);
  return open ? (
    <div role="alert">
      Delete it for good?
      <DestructiveConfirmButton type="button" onConfirm={onConfirm}>
        Delete
      </DestructiveConfirmButton>
    </div>
  ) : (
    <button type="button" onClick={() => setOpen(true)}>
      Delete…
    </button>
  );
}

describe('DestructiveConfirmButton', () => {
  it('rejects a pointer press that began before the warning rendered', async () => {
    const onConfirm = vi.fn();
    render(<Harness onConfirm={onConfirm} />);
    fireEvent.click(screen.getByRole('button', { name: 'Delete…' }));
    const confirm = await screen.findByRole('button', { name: 'Delete' });

    const queued = new MouseEvent('pointerdown', { bubbles: true });
    Object.defineProperty(queued, 'timeStamp', { value: 1 });
    fireEvent(confirm, queued);
    fireEvent.click(confirm);

    expect(onConfirm).not.toHaveBeenCalled();
  });

  it('accepts one fresh click and rejects its second dispatch', async () => {
    const user = userEvent.setup();
    const onConfirm = vi.fn();
    render(<Harness onConfirm={onConfirm} />);
    await user.click(screen.getByRole('button', { name: 'Delete…' }));
    const confirm = screen.getByRole('button', { name: 'Delete' });

    await user.click(confirm);
    fireEvent.click(confirm);

    expect(onConfirm).toHaveBeenCalledTimes(1);
  });

  it('does not turn a repeated Enter into consent', async () => {
    const onConfirm = vi.fn();
    render(<Harness onConfirm={onConfirm} />);
    fireEvent.click(screen.getByRole('button', { name: 'Delete…' }));
    const confirm = await screen.findByRole('button', { name: 'Delete' });

    fireEvent.keyDown(confirm, { key: 'Enter', repeat: true });
    fireEvent.click(confirm);

    expect(onConfirm).not.toHaveBeenCalled();
  });

  it('keeps the first Space down while repeats arrive, so a held press confirms once on release', async () => {
    const now = vi.spyOn(performance, 'now').mockReturnValue(100);
    const onConfirm = vi.fn();
    render(<Harness onConfirm={onConfirm} />);
    fireEvent.click(screen.getByRole('button', { name: 'Delete…' }));
    const confirm = await screen.findByRole('button', { name: 'Delete' });

    const first = new KeyboardEvent('keydown', { bubbles: true, key: ' ' });
    Object.defineProperty(first, 'timeStamp', { value: 400 });
    fireEvent(confirm, first);
    fireEvent.keyDown(confirm, { key: ' ', repeat: true });
    fireEvent.keyDown(confirm, { key: ' ', repeat: true });
    fireEvent.click(confirm);

    expect(onConfirm).toHaveBeenCalledTimes(1);
    now.mockRestore();
  });

  it('clears a repeat keydown that produced no click before VoiceOver activates the button', async () => {
    const onConfirm = vi.fn();
    render(<Harness onConfirm={onConfirm} />);
    fireEvent.click(screen.getByRole('button', { name: 'Delete…' }));
    const confirm = await screen.findByRole('button', { name: 'Delete' });

    fireEvent.keyDown(confirm, { key: 'Enter', repeat: true });
    fireEvent.keyUp(confirm, { key: 'Enter' });
    fireEvent.click(confirm, { detail: 0 });

    expect(onConfirm).toHaveBeenCalledTimes(1);
  });

  it('rejects a reflexive second Enter until the warning has had time to be read', async () => {
    const now = vi.spyOn(performance, 'now').mockReturnValue(100);
    const onConfirm = vi.fn();
    render(<Harness onConfirm={onConfirm} />);
    fireEvent.click(screen.getByRole('button', { name: 'Delete…' }));
    const confirm = await screen.findByRole('button', { name: 'Delete' });

    const reflex = new KeyboardEvent('keydown', { bubbles: true, key: 'Enter' });
    Object.defineProperty(reflex, 'timeStamp', { value: 150 });
    fireEvent(confirm, reflex);
    fireEvent.click(confirm);
    expect(onConfirm).not.toHaveBeenCalled();

    const decided = new KeyboardEvent('keydown', { bubbles: true, key: 'Enter' });
    Object.defineProperty(decided, 'timeStamp', { value: 400 });
    fireEvent(confirm, decided);
    fireEvent.click(confirm);
    expect(onConfirm).toHaveBeenCalledTimes(1);
    now.mockRestore();
  });
});
