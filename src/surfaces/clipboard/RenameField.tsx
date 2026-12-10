/**
 * Naming a clip, in place.
 *
 * The feature the user singled out as the reason to prefer this over Maccy: a
 * pinned API token should read "Prod deploy token", not forty characters of
 * base64. So the editor is *on the row*, replacing that row's text, rather than
 * in a modal — you name the thing while looking at it, and the row you are
 * editing is unambiguous.
 *
 * ## Why it is a real `<input>` and why the panel's keymap steps aside
 *
 * The clipboard panel handles every chord on `document`, which is what lets its
 * search field keep DOM focus (§15.3). That same keymap would eat this field:
 * ↵ pastes, ⎋ hides the window, `hotkey.pin` pins, ⌥<letter> jumps to an alias
 * — i.e. most of the alphabet is unavailable for typing a name. The host
 * therefore *unsubscribes* while a rename is open, exactly as it does for the
 * ⌘K overlay, and this component owns ↵ and ⎋ itself.
 *
 * `stopPropagation` on the pointer events is not defensive coding: the row
 * around this field has `onClick → paste`, so without it, clicking into the
 * field to fix a typo would paste the clip and hide the window.
 */
import { useCallback, useEffect, useRef, type KeyboardEvent, type MouseEvent } from 'react';
import { isImeKeystroke } from './accelerator';

export interface RenameFieldProps {
  /** The current name, or `''` for a clip that has never had one. */
  initial: string;
  /** A blank value clears the name — that is the only way to remove one. */
  onCommit: (value: string) => void;
  onCancel: () => void;
  /**
   * The field went away under a name typed but neither saved nor cancelled — the window hid,
   * or the row left the list. Called with what was typed, so the host can say it was not
   * saved: a hide cancels the rename (see `onBlur`), and it used to do it without a word.
   */
  onDrop?: (typed: string) => void;
}

/**
 * Longer than this is not a name, it is the clip. The row shows the name
 * prominently, so an unbounded one would push the content out of its own row.
 */
export const CLIP_NAME_MAX = 60;

export function RenameField({ initial, onCommit, onCancel, onDrop }: RenameFieldProps) {
  const ref = useRef<HTMLInputElement>(null);
  /** Set by ↵ and ⎋ so the blur they cause does not commit a second time. */
  const done = useRef(false);
  /** What is typed, kept here because the input is gone by the time the unmount reads it. */
  const typed = useRef(initial);
  const onDropRef = useRef(onDrop);
  onDropRef.current = onDrop;

  useEffect(
    () => () => {
      if (!done.current && typed.current.trim() !== initial.trim()) onDropRef.current?.(typed.current);
    },
    [initial],
  );

  const finish = useCallback(
    (commit: boolean) => {
      if (done.current) return;
      done.current = true;
      if (commit) onCommit(ref.current?.value ?? '');
      else onCancel();
    },
    [onCancel, onCommit],
  );

  const onKeyDown = useCallback(
    (event: KeyboardEvent<HTMLInputElement>) => {
      // The host keymap is unsubscribed, but `ActionsPanel` and the design
      // system's `List` also listen on `document`; stopping propagation here
      // keeps this field's keys its own no matter what else is mounted.
      //
      // A name is the string most likely to be typed in the user's own language, and ↵
      // and ⎋ are the two keys a composition ends on: acting on them saved a half-typed
      // name on the first accepted candidate and discarded the whole name on the first
      // dismissed one. The input method gets them — still stopped, so nothing on the
      // document mistakes them for the panel's.
      if (isImeKeystroke(event.nativeEvent)) {
        event.stopPropagation();
        return;
      }
      if (event.key === 'Enter') {
        event.preventDefault();
        event.stopPropagation();
        finish(true);
      } else if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        finish(false);
      } else {
        event.stopPropagation();
      }
    },
    [finish],
  );

  const swallow = useCallback((event: MouseEvent) => event.stopPropagation(), []);

  return (
    <>
      <span className="dibs-row-kind" aria-hidden>
        ✎
      </span>
      <input
        ref={ref}
        className="dibs-hub-rename"
        defaultValue={initial}
        maxLength={CLIP_NAME_MAX}
        placeholder="Name this clip…"
        aria-label="Name this clip"
        autoFocus
        spellCheck={false}
        autoComplete="off"
        type="text"
        onKeyDown={onKeyDown}
        onChange={(event) => {
          typed.current = event.target.value;
        }}
        // Commit rather than cancel, matching Finder: the user typed a name and
        // then clicked somewhere: throwing it away would be a surprise.
        //
        // But only a blur *inside* the window. Hiding the panel blurs the field too — the
        // window resigns key before Rust says `surface:hidden` — and committing then saved
        // whatever was half typed, and naming pins, so a dismissed rename pinned the clip
        // under a fragment of a name. With the window unfocused the field stays open, and the
        // hide closes it: cancelled. A click into another app leaves it open to come back to.
        onBlur={() => {
          if (document.hasFocus()) finish(true);
        }}
        onClick={swallow}
        onMouseDown={swallow}
        onMouseMove={swallow}
      />
      <span className="dibs-hub-meta dibs-hub-rename-hint" aria-hidden>
        <kbd>↵</kbd> save <kbd>⎋</kbd> cancel
      </span>
    </>
  );
}
