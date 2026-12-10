/**
 * A render error stops at the part that failed instead of taking the window down.
 *
 * React unmounts a whole root on an uncaught render error, and each Dibs window is one root
 * (`main.tsx`). So one answer the Markdown renderer choked on, one clip the preview could not
 * draw, one answer from Rust in a shape the surface did not expect — two of those have shipped,
 * `get_selected_text` and `get_conversation` — and the panel went blank: nothing to read,
 * nothing to press, nothing to say why. A boundary keeps the failure to its own part, which says
 * what failed in the error's own words and offers the way out (§1.1), while the rest of the
 * window keeps working.
 *
 * The error goes to the console only. There is no command that writes a webview's error into
 * Dibs's log yet, and inventing one is not this file's to decide.
 */
import { Component, useEffect, type ErrorInfo, type ReactNode } from 'react';
import { invoke } from '../ipc/client';

export interface ErrorBoundaryProps {
  /** What this guards, for the console line: "Ask", "Settings", "an answer". */
  readonly name: string;
  /** What to draw instead. `reset` mounts the children afresh. */
  readonly fallback: (props: { readonly error: Error; readonly reset: () => void }) => ReactNode;
  /**
   * A value whose change resets the boundary — an answer's text, while it streams in, so a
   * render that failed on half an answer is tried again on the next token.
   */
  readonly resetKey?: unknown;
  readonly children: ReactNode;
}

interface State {
  readonly error: Error | null;
}

export class ErrorBoundary extends Component<ErrorBoundaryProps, State> {
  override state: State = { error: null };

  static getDerivedStateFromError(error: unknown): State {
    return { error: error instanceof Error ? error : new Error(String(error)) };
  }

  override componentDidCatch(error: unknown, info: ErrorInfo): void {
    console.error(`[dibs] ${this.props.name} could not be drawn`, error, info.componentStack);
  }

  override componentDidUpdate(previous: ErrorBoundaryProps): void {
    if (this.state.error !== null && previous.resetKey !== this.props.resetKey) this.reset();
  }

  private readonly reset = (): void => {
    this.setState({ error: null });
  };

  override render(): ReactNode {
    const { error } = this.state;
    return error === null ? this.props.children : this.props.fallback({ error, reset: this.reset });
  }
}

export interface CrashedProps {
  /** The part that failed, as the sentence's subject: "Ask", "This preview". */
  readonly what: string;
  readonly error: Error;
  /** Mount it again. Absent where a retry cannot help or the part retries by itself. */
  readonly onRetry?: () => void;
  /** Leave the part. Absent where there is nothing to leave. */
  readonly onClose?: () => void;
  /**
   * Whether ⎋ closes it too — for a part that held the keyboard while it was up (an overlay, a
   * viewer), so the panel's own keymap is suspended and nothing else would answer the key.
   */
  readonly escapeCloses?: boolean;
}

/** The fallback most parts want: what failed, the error's own words, and the way out. */
export function Crashed({ what, error, onRetry, onClose, escapeCloses = false }: CrashedProps) {
  useEffect(() => {
    if (!escapeCloses || onClose === undefined) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      onClose();
    };
    document.addEventListener('keydown', onKeyDown);
    return () => document.removeEventListener('keydown', onKeyDown);
  }, [escapeCloses, onClose]);

  return (
    <div className="dibs-crashed" role="alert">
      <p className="dibs-crashed-title">{what} could not be drawn.</p>
      <p className="dibs-crashed-detail">{error.message}</p>
      {(onRetry !== undefined || onClose !== undefined) && (
        <div className="dibs-crashed-actions">
          {onRetry !== undefined && (
            <button type="button" onClick={onRetry}>
              Try again
            </button>
          )}
          {onClose !== undefined && (
            <button type="button" onClick={onClose}>
              Close {escapeCloses && <kbd>⎋</kbd>}
            </button>
          )}
        </div>
      )}
    </div>
  );
}

export interface WindowFallbackProps {
  /** The window's `SurfaceId`, for the ⎋ that hides it. */
  readonly surface: string;
  readonly error: Error;
  /** Reload the window. Injected for tests; the app reloads the page. */
  readonly reload?: () => void;
}

/**
 * The last boundary, around a whole window: it cannot hand anything back, so it offers a reload,
 * and ⎋ still hides the panel — a blank always-on-top panel that ignored ⎋ was the failure.
 */
export function WindowFallback({ surface, error, reload = () => window.location.reload() }: WindowFallbackProps) {
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      invoke('hide_surface', { surface }).catch((err: unknown) =>
        console.info('[dibs] hide_surface unavailable', err),
      );
    };
    document.addEventListener('keydown', onKeyDown);
    return () => document.removeEventListener('keydown', onKeyDown);
  }, [surface]);

  return (
    <div className="dibs-root dibs-crashed dibs-crashed-window" role="alert">
      <p className="dibs-crashed-title">Dibs could not draw this window.</p>
      <p className="dibs-crashed-detail">{error.message}</p>
      <div className="dibs-crashed-actions">
        <button type="button" onClick={reload}>
          Reload
        </button>
      </div>
      <p className="dibs-crashed-detail">
        <kbd>⎋</kbd> hides the window. Your history is untouched.
      </p>
    </div>
  );
}
