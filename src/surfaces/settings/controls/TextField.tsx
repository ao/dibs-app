/**
 * `text` — a plain text field, committed on blur or Enter, and when it goes away still holding
 * an edit.
 *
 * Not committed per keystroke: `ai.compatibleBaseUrl` would otherwise write a
 * dozen half-typed URLs, each of which the Ask surface would try to use.
 *
 * On unmount, as `LongTextField` is: ⎋ closes Settings without a blur, and so does a press on
 * the pane's title row, which moves the window and leaves the focus where it was
 * (`ui/dragRegion.ts`). Either used to drop what was typed (re-check of fx-drag, #24).
 */
import { useEffect, useRef, useState } from 'react';
import { isImeKeystroke } from '../../clipboard/accelerator';

export interface TextFieldProps {
  id: string;
  labelledBy: string;
  describedBy?: string | undefined;
  value: string;
  invalid?: boolean;
  placeholder?: string | undefined;
  onCommit: (next: string) => void;
}

export function TextField({
  id,
  labelledBy,
  describedBy,
  value,
  invalid,
  placeholder,
  onCommit,
}: TextFieldProps) {
  const [draft, setDraft] = useState(value);
  // The stored value the draft last took, so a new one replaces the draft in the render that
  // brings it. It was followed in useEffect, which React runs a task after the commit (it
  // yields to paint first): an edit made in that task — the field drawn once Rust's values or
  // the providers arrived, and typed into at once — was put back to the stored value by the
  // effect, and what the user typed next landed after it.
  const [followed, setFollowed] = useState(value);
  if (value !== followed) {
    setFollowed(value);
    setDraft(value);
  }

  // What the unmount commit reads: the latest draft and the latest saved value and writer.
  const latest = useRef({ draft, value, onCommit });
  latest.current = { draft, value, onCommit };

  useEffect(
    () => () => {
      const { draft: left, value: saved, onCommit: commitLeft } = latest.current;
      if (left !== saved) commitLeft(left);
    },
    [],
  );

  const commit = () => {
    if (draft !== value) onCommit(draft);
  };

  return (
    <input
      id={id}
      type="text"
      className="dibs-input dibs-input-text"
      aria-labelledby={labelledBy}
      aria-describedby={describedBy}
      aria-invalid={invalid || undefined}
      value={draft}
      placeholder={placeholder}
      spellCheck={false}
      autoComplete="off"
      onChange={(e) => setDraft(e.target.value)}
      onBlur={commit}
      onKeyDown={(e) => {
        // The ↵ that accepts a candidate is the input method's, not "commit" — see
        // `isImeKeystroke`. Blur still commits whatever the composition left behind.
        if (e.key === 'Enter' && !isImeKeystroke(e.nativeEvent)) {
          e.preventDefault();
          commit();
        }
      }}
    />
  );
}
