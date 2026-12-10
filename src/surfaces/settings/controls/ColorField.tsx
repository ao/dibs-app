/**
 * `color` — a swatch you can click and a hex field you can type.
 *
 * Both, not either: the swatch is how you pick a highlight colour, and the hex
 * field is how you match one you already have (Maccy's parity row is a "hex
 * colour swatch", and people paste hex codes from their terminal theme).
 *
 * The picker is the swatch — `input[type=color]` styled to be exactly the
 * colour it holds, so there is no second element to drift out of sync.
 */
import { useCallback, useEffect, useRef, useState } from 'react';
import { isImeKeystroke } from '../../clipboard/accelerator';

const HEX = /^#[0-9a-f]{6}$/i;

/**
 * How long the swatch waits after the last colour a drag produced before it saves.
 *
 * The native picker reports every intermediate colour as an `input` event, and
 * React's `onChange` is that event. Each save is a `set_setting`, which flushes
 * `settings.json` to stable storage — two `F_FULLFSYNC`s, ~6 ms, and sixty in a
 * row measured half a second (`private_files::Flush::ToStableStorage` in Rust has
 * the numbers). Off the main thread since 0.4.0, but in turn (`settingsIpc.ts`):
 * every write after a drag's sixty would wait behind them. So a drag
 * shows every colour on the swatch and saves the one it stops on. A blur, a
 * typed hex code, the pane closing or the panel hiding saves sooner.
 */
export const SWATCH_SETTLE_MS = 250;

export interface ColorFieldProps {
  id: string;
  labelledBy: string;
  describedBy?: string | undefined;
  /** The setting's label, for the hex field's accessible name. */
  itemLabel: string;
  value: string;
  invalid?: boolean;
  onChange: (next: string) => void;
}

export function ColorField({
  id,
  labelledBy,
  describedBy,
  itemLabel,
  value,
  invalid,
  onChange,
}: ColorFieldProps) {
  const [draft, setDraft] = useState(value);
  // The hex field's text while it holds an edit the user typed and nothing has committed yet.
  const [typedHex, setTypedHex] = useState<string | null>(null);
  const [message, setMessage] = useState<string | null>(null);
  // The colour a drag is on, shown at once and saved once it settles. The ref
  // is the same value for the timer and the unmount, which outlive a render.
  const [dragged, setDragged] = useState<string | null>(null);
  const draggedRef = useRef<string | null>(null);
  const settle = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const changeRef = useRef(onChange);
  changeRef.current = onChange;

  // The stored value the hex field last took, followed in the render that brings a new one,
  // not in useEffect a task after its commit, where it put back the stored value over an edit
  // made as the field appeared (`TextField` says more).
  const [followed, setFollowed] = useState(value);
  if (value !== followed) {
    setFollowed(value);
    setDraft(value);
    setTypedHex(null);
    setMessage(null);
  }

  const saveDrag = useCallback(() => {
    clearTimeout(settle.current);
    settle.current = undefined;
    const next = draggedRef.current;
    if (next === null) return;
    draggedRef.current = null;
    setDragged(null);
    changeRef.current(next.toUpperCase());
  }, []);

  // A drag still settling when the pane closes is saved, not dropped.
  useEffect(() => saveDrag, [saveDrag]);

  // And a hex code typed and not yet committed: ⎋ closes Settings without a blur, and so does a
  // press on the pane's title row (`TextField` says more). Only one the user typed — a drag puts
  // its colour in the field too, and the cleanup above has saved that — and only a valid one,
  // since there is nowhere left to say why another was refused.
  const typed = useRef<{ entry: string; value: string } | null>(null);
  typed.current = typedHex === null ? null : { entry: typedHex, value };
  useEffect(
    () => () => {
      const left = typed.current;
      if (left === null) return;
      const withHash = (left.entry.startsWith('#') ? left.entry : `#${left.entry}`).toUpperCase();
      if (HEX.test(withHash) && withHash !== left.value.toUpperCase()) changeRef.current(withHash);
    },
    [],
  );

  // Nor when the panel goes away without the pane closing. Dismissing the hub
  // hides it rather than unmounting it (`close` calls `hide_surface` and nothing
  // else), so the cleanup above never runs, and a hidden WKWebView may throttle
  // the settle timer. `surface:hidden` would say so from Rust, but nothing emits
  // it. Quitting is the one way left to lose a drag: unless WebKit dispatches one
  // of these as the app terminates, which is unverified, the last colour of a
  // drag ended in the 250 ms before ⌘Q is not saved.
  useEffect(() => {
    const onHidden = () => {
      if (document.visibilityState === 'hidden') saveDrag();
    };
    document.addEventListener('visibilitychange', onHidden);
    window.addEventListener('pagehide', saveDrag);
    return () => {
      document.removeEventListener('visibilitychange', onHidden);
      window.removeEventListener('pagehide', saveDrag);
    };
  }, [saveDrag]);

  const drag = (next: string) => {
    draggedRef.current = next;
    setDragged(next);
    setDraft(next.toUpperCase());
    setTypedHex(null);
    clearTimeout(settle.current);
    settle.current = setTimeout(saveDrag, SWATCH_SETTLE_MS);
  };

  // A stored value that is not a hex triple would make the native picker
  // silently substitute black; show that it is unusable instead.
  const pickable = HEX.test(value) ? value.toLowerCase() : '#000000';

  const commitHex = () => {
    // What the user typed is newer than wherever a drag stopped.
    clearTimeout(settle.current);
    settle.current = undefined;
    draggedRef.current = null;
    setDragged(null);
    setTypedHex(null);
    const entry = draft.trim();
    if (entry === value) return;
    const withHash = entry.startsWith('#') ? entry : `#${entry}`;
    if (!HEX.test(withHash)) {
      setMessage('Use a six-digit hex colour, for example #1E40AF.');
      return;
    }
    setMessage(null);
    onChange(withHash.toUpperCase());
  };

  return (
    <div className="dibs-set-inline">
      <input
        id={id}
        type="color"
        className="dibs-swatch"
        aria-labelledby={labelledBy}
        aria-describedby={describedBy}
        aria-invalid={invalid || undefined}
        value={dragged ?? pickable}
        onChange={(e) => drag(e.target.value)}
        onBlur={saveDrag}
      />
      <input
        type="text"
        className="dibs-input dibs-input-hex"
        aria-label={`${itemLabel} hex value`}
        value={draft}
        spellCheck={false}
        autoComplete="off"
        maxLength={7}
        onChange={(e) => {
          setDraft(e.target.value);
          setTypedHex(e.target.value.trim());
        }}
        onBlur={commitHex}
        onKeyDown={(e) => {
          // Not on the ↵ that accepts a candidate — that would commit, or reject with an
          // error, a hex code the user is still typing. See `isImeKeystroke`.
          if (e.key === 'Enter' && !isImeKeystroke(e.nativeEvent)) {
            e.preventDefault();
            commitHex();
          }
        }}
      />
      {message !== null && (
        <p className="dibs-set-error" role="alert">
          {message}
        </p>
      )}
    </div>
  );
}
