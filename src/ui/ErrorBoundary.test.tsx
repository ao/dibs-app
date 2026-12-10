import { fireEvent, render, screen } from '@testing-library/react';
import { useState } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { invoke } from '../ipc/client';
import { Crashed, ErrorBoundary, WindowFallback } from './ErrorBoundary';

vi.mock('../ipc/client', () => ({ invoke: vi.fn(async () => undefined) }));

/** Throws while `broken.now` is set — the shape of a part that hits a bad value and then recovers. */
const broken = { now: false };
function Fragile({ label = 'drawn' }: { label?: string }) {
  if (broken.now) throw new Error('cannot read properties of undefined');
  return <p>{label}</p>;
}

beforeEach(() => {
  broken.now = false;
  vi.mocked(invoke).mockClear();
  // React reports a caught render error on the console; the assertion is what reaches the screen.
  vi.spyOn(console, 'error').mockImplementation(() => {});
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe('ErrorBoundary', () => {
  it('draws the fallback, with the error’s own words, where the part failed — and nothing else goes', () => {
    broken.now = true;
    render(
      <main>
        <p>the rest of the window</p>
        <ErrorBoundary name="a part" fallback={({ error }) => <Crashed what="This part" error={error} />}>
          <Fragile />
        </ErrorBoundary>
      </main>,
    );

    expect(screen.getByRole('alert')).toHaveTextContent('This part could not be drawn.');
    expect(screen.getByRole('alert')).toHaveTextContent('cannot read properties of undefined');
    expect(screen.getByText('the rest of the window')).toBeInTheDocument();
  });

  it('mounts the part afresh on Try again', () => {
    broken.now = true;
    render(
      <ErrorBoundary
        name="a part"
        fallback={({ error, reset }) => <Crashed what="This part" error={error} onRetry={reset} />}
      >
        <Fragile />
      </ErrorBoundary>,
    );

    broken.now = false;
    fireEvent.click(screen.getByRole('button', { name: 'Try again' }));
    expect(screen.getByText('drawn')).toBeInTheDocument();
  });

  it('tries again by itself when its reset key moves — an answer that tripped it half-streamed', () => {
    function Streaming() {
      const [text, setText] = useState('half');
      return (
        <>
          <button type="button" onClick={() => setText('whole')}>more</button>
          <ErrorBoundary name="an answer" resetKey={text} fallback={() => <pre>{text}</pre>}>
            <Fragile label={text} />
          </ErrorBoundary>
        </>
      );
    }
    broken.now = true;
    render(<Streaming />);
    expect(screen.getByText('half')).toBeInTheDocument();

    broken.now = false;
    fireEvent.click(screen.getByRole('button', { name: 'more' }));
    expect(screen.getByText('whole').tagName).toBe('P');
  });

  it('closes an overlay’s fallback on ⎋ when the overlay held the keyboard', () => {
    const onClose = vi.fn();
    render(<Crashed what="The actions" error={new Error('x')} onClose={onClose} escapeCloses />);
    fireEvent.keyDown(document, { key: 'Escape' });
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});

describe('WindowFallback', () => {
  /**
   * Without a root boundary, any render error unmounted the whole window — a blank
   * always-on-top panel, deaf to ⎋. What is left when every inner boundary missed has to say
   * so, offer a reload, and still hide on ⎋.
   */
  it('says the window could not be drawn, reloads on request, and still hides on ⎋', () => {
    const reload = vi.fn();
    broken.now = true;
    render(
      <ErrorBoundary
        name="the window"
        fallback={({ error }) => <WindowFallback surface="clipboard" error={error} reload={reload} />}
      >
        <Fragile />
      </ErrorBoundary>,
    );

    expect(screen.getByRole('alert')).toHaveTextContent('Dibs could not draw this window.');
    fireEvent.click(screen.getByRole('button', { name: 'Reload' }));
    expect(reload).toHaveBeenCalledTimes(1);

    fireEvent.keyDown(document, { key: 'Escape' });
    expect(invoke).toHaveBeenCalledWith('hide_surface', { surface: 'clipboard' });
  });
});
