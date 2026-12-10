/**
 * `int` — a number field that honours `min`/`max`, and that never shows a bare
 * `0` where zero means "no limit".
 *
 * `clipboard.historySize` has `min: 0` and `0` means unlimited (spec §15.5.1:
 * the 999 ceiling is gone, and unlimited history is the single most-requested
 * Maccy feature). A field reading `0` there says the opposite of what it means,
 * so zero is presented as a checkbox plus the word.
 *
 * Values commit on blur and on Enter, not per keystroke: typing `1000` past a
 * `max` of `999` would otherwise fire three rejected writes before the user has
 * finished the number they meant.
 *
 * **Unticking "No limit" writes nothing.** It used to write the schema's default, and
 * where that default is `0` the fallback, `Math.max(min, 1)`, wrote **1**: one day on
 * "Remove items older than (days)", so the next capture purged every unpinned clip
 * older than yesterday — and one item on "Number of items to keep" once that defaulted
 * to unlimited. Where the default is a real limit (`maxTotalBytes`, 2 GiB) the write
 * was no safer: against a budget that counts the disk, it could remove clips on the
 * next copy with no question asked. A checkbox that reads as "let me set a number"
 * must not be the thing that destroys the history (AGENTS.md §1.2). So it opens the
 * field, empty and focused, with the shipped limit as its placeholder where there is
 * one, and nothing is written until a number is committed; committing nothing, or
 * `0`, goes back to "No limit".
 */
import { useEffect, useRef, useState } from 'react';
import { isImeKeystroke } from '../../clipboard/accelerator';

export interface NumberFieldProps {
  id: string;
  labelledBy: string;
  describedBy?: string | undefined;
  value: number;
  min: number;
  max: number;
  invalid?: boolean;
  /** True when `0` means unlimited, from the schema's `min`. */
  zeroMeansUnlimited?: boolean;
  /**
   * The schema default, offered as the placeholder when "No limit" is unticked —
   * never written for the user. `0` means the schema ships no limit to offer.
   */
  limitedDefault: number;
  /**
   * How `limitedDefault` reads as a placeholder: `"2147483648 = 2 GiB"` for a byte
   * budget, so the suggestion is in the field's unit and in the one Settings shows
   * under it. Defaults to the bare number.
   */
  limitedPlaceholder?: string;
  onCommit: (next: number) => void;
}

export function NumberField({
  id,
  labelledBy,
  describedBy,
  value,
  min,
  max,
  invalid,
  zeroMeansUnlimited = false,
  limitedDefault,
  limitedPlaceholder,
  onCommit,
}: NumberFieldProps) {
  const [draft, setDraft] = useState(String(value));
  // "No limit" unticked while the stored value is still 0: the field is open for a
  // number and nothing has been written yet. See the module comment.
  const [choosing, setChoosing] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  const box = useRef<HTMLInputElement>(null);

  // Follow the stored value when it changes underneath us (another window, or a
  // reload) — but not while the field is mid-edit, which is why this keys off
  // the value rather than every render. A new stored value also ends `choosing`:
  // the number the user committed has landed. In the render that brings it, not in
  // useEffect a task after its commit, where it put back the stored value over an
  // edit made as the field appeared (`TextField` says more). `Object.is`, as an
  // effect's deps were compared: a NaN must not read as a change on every render.
  const [followed, setFollowed] = useState(value);
  if (!Object.is(value, followed)) {
    setFollowed(value);
    setDraft(String(value));
    setChoosing(false);
  }

  useEffect(() => {
    if (choosing) input.current?.focus();
  }, [choosing]);

  // A number typed and not yet committed when the field goes away — ⎋ closes Settings without a
  // blur, and so does a press on the pane's title row (`TextField` says more) — is committed, by
  // the same rule as a blur: a whole number that differs from the stored one, else nothing.
  const latest = useRef({ draft, value, onCommit });
  latest.current = { draft, value, onCommit };
  useEffect(
    () => () => {
      const { draft: left, value: saved, onCommit: commitLeft } = latest.current;
      const rounded = committable(left);
      if (rounded !== null && rounded !== saved) commitLeft(rounded);
    },
    [],
  );

  const unlimited = zeroMeansUnlimited && value === 0 && !choosing;

  const commit = () => {
    const rounded = committable(draft);
    if (rounded === null) {
      setDraft(String(value));
      setChoosing(false);
      return;
    }
    if (rounded !== value) {
      onCommit(rounded);
    } else {
      setChoosing(false);
    }
  };

  const toggleLimit = (noLimit: boolean) => {
    if (noLimit) {
      setChoosing(false);
      if (value !== 0) onCommit(0);
    } else {
      setDraft('');
      setChoosing(true);
    }
  };

  return (
    <div className="dibs-set-inline">
      <input
        ref={input}
        id={id}
        type="number"
        className="dibs-input dibs-input-number"
        aria-labelledby={labelledBy}
        aria-describedby={describedBy}
        aria-invalid={invalid || undefined}
        min={min}
        max={max}
        value={unlimited ? '' : draft}
        placeholder={
          unlimited
            ? 'No limit'
            : choosing && limitedDefault > 0
              ? (limitedPlaceholder ?? String(limitedDefault))
              : undefined
        }
        disabled={unlimited}
        onChange={(e) => setDraft(e.target.value)}
        // Moving to its own "No limit" box is moving within the control: committing
        // the empty field here re-ticked the box before Space could reach it, so the
        // keyboard path undid itself. The box decides when focus truly leaves.
        onBlur={(e) => {
          if (e.relatedTarget !== null && e.relatedTarget === box.current) return;
          commit();
        }}
        onKeyDown={(e) => {
          // Full-width digits are composed, and WebKit lets an input method into a number
          // field, so the ↵ that accepts one is not "commit". See `isImeKeystroke`.
          if (e.key === 'Enter' && !isImeKeystroke(e.nativeEvent)) {
            e.preventDefault();
            commit();
          }
        }}
      />

      {zeroMeansUnlimited && (
        // `mousedown` is cancelled so the field keeps focus: otherwise the click
        // blurs it first, the blur commits the empty field and re-ticks the box, and
        // the click then un-ticks it again — a checkbox that could not be ticked.
        // Not `relatedTarget` on the blur: WebKit on macOS does not focus a checkbox
        // on click, so there the blur would name nothing.
        <label className="dibs-set-checkbox" onMouseDown={(e) => e.preventDefault()}>
          <input
            ref={box}
            type="checkbox"
            checked={unlimited}
            onChange={(e) => toggleLimit(e.target.checked)}
            onBlur={(e) => {
              // Leaving the control with the field open and empty: back to "No limit",
              // as a blur of the field itself does.
              if (choosing && draft.trim() === '' && e.relatedTarget !== input.current) {
                setChoosing(false);
                setDraft(String(value));
              }
            }}
          />
          No limit
        </label>
      )}
    </div>
  );
}

/**
 * The number a draft commits, or `null` for one that commits nothing (empty, or not a number).
 * Rounded, not clamped: the backend owns the range, and a clamp here would hide an out-of-range
 * entry instead of explaining it.
 */
function committable(draft: string): number | null {
  const trimmed = draft.trim();
  const n = Number(trimmed);
  if (trimmed === '' || !Number.isFinite(n)) return null;
  return Math.trunc(n);
}
