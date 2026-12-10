/**
 * `longText` — several lines of the user's own words (`ai.aboutMe`), with a live count against
 * the limit Rust holds them to.
 *
 * - **↵ is a new line**, as in any text area; nothing here or above claims it, nor ⌘↵
 *   (`hub.test.tsx` holds that with Settings open over the panel).
 * - **Saved like a one-line text setting**: on blur, never per keystroke — `set_setting` is a
 *   synchronous, flushed write (`settings::store`). And when the field goes away still holding
 *   an edit — ⎋ closes Settings without a blur — so two thousand characters are not lost to it.
 * - **Counted as Rust counts**: code points, so an emoji is one, as `str::chars` makes it. Over the
 *   limit the count says so; the write is refused by Rust with its reason, beside the field.
 */
import { useEffect, useRef, useState } from 'react';

export interface LongTextFieldProps {
  id: string;
  labelledBy: string;
  describedBy?: string | undefined;
  value: string;
  invalid?: boolean;
  maxChars: number;
  onCommit: (next: string) => void;
}

/** Characters as Rust's `chars().count()` counts them. */
export function charCount(text: string): number {
  return [...text].length;
}

const GROUPED = new Intl.NumberFormat('en-US');

export function LongTextField({ id, labelledBy, describedBy, value, invalid, maxChars, onCommit }: LongTextFieldProps) {
  const [draft, setDraft] = useState(value);
  // The stored value the draft last took, followed in the render that brings a new one, not in
  // useEffect a task after its commit, where it put back the stored value over an edit made as
  // the field appeared (`TextField` says more).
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

  const count = charCount(draft);
  const over = count > maxChars;
  const countId = `${id}-count`;

  return (
    <div className="dibs-longtext">
      <textarea
        id={id}
        className="dibs-input dibs-input-longtext"
        aria-labelledby={labelledBy}
        aria-describedby={[describedBy, countId].filter(Boolean).join(' ')}
        aria-invalid={invalid || over || undefined}
        value={draft}
        rows={6}
        spellCheck
        autoComplete="off"
        onChange={(e) => setDraft(e.target.value)}
        onBlur={commit}
      />
      <span id={countId} className="dibs-longtext-count" data-over={over || undefined} aria-live="polite">
        {GROUPED.format(count)} / {GROUPED.format(maxChars)}
      </span>
    </div>
  );
}
