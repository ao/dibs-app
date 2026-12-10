/**
 * `hotkey` — click, press the chord, it is recorded.
 *
 * The user never sees `CmdOrCtrl+Shift+C`; they see ⌘⇧C. Recording listens on
 * the window in the capture phase and swallows the keystroke, because the point
 * of the field is to intercept chords the browser and the app would otherwise
 * act on.
 *
 * Escape cancels and leaves the old binding. ⌫ unbinds — the macOS convention
 * for a shortcut field, and the schema already ships one unbound hotkey
 * (`hotkey.surface.settings`), so "no shortcut" has to be reachable.
 *
 * Conflicts arrive from two directions and both are reported in place:
 * a chord already used by another Dibs hotkey, or one the panel keeps for itself,
 * is caught here before the write (nothing is saved, so the recorder stays open for
 * a second try), and a chord another *application* owns is rejected by the backend
 * when it registers — `PlatformError::HotkeyTaken`, surfaced by the row as an inline
 * error.
 */
import { useEffect, useRef, useState } from 'react';
import { captureChord, formatAccelerator, formatModifiers, modifiersOf, type ChordConflict } from '../hotkey';

export interface HotkeyRecorderProps {
  id: string;
  labelledBy: string;
  describedBy?: string | undefined;
  accelerator: string;
  invalid?: boolean;
  /**
   * Why this chord cannot be recorded, as the sentence the row shows — another Dibs hotkey owns
   * it, or the panel keeps it for itself — or `null`. Handed the keystroke too, for what it types.
   */
  conflictFor?: ChordConflict | undefined;
  /**
   * Report a conflict, or an unusable chord. The *row* renders it: a sentence
   * inside the control column widens that column and collides with the label
   * beside it.
   */
  onMessage: (message: string | null) => void;
  onChange: (accelerator: string) => void;
}

export function HotkeyRecorder({
  id,
  labelledBy,
  describedBy,
  accelerator,
  invalid,
  conflictFor,
  onMessage,
  onChange,
}: HotkeyRecorderProps) {
  const [recording, setRecording] = useState(false);
  const [preview, setPreview] = useState('');

  const stop = () => {
    setRecording(false);
    setPreview('');
  };

  // Latest-value refs so the window listener is installed once per recording
  // session rather than re-installed on every parent render. All three callbacks
  // are fresh closures each render — they close over the whole settings map.
  const conflictRef = useRef(conflictFor);
  conflictRef.current = conflictFor;
  const changeRef = useRef(onChange);
  changeRef.current = onChange;
  const messageRef = useRef(onMessage);
  messageRef.current = onMessage;

  useEffect(() => {
    if (!recording) return;

    const onKeyDown = (event: KeyboardEvent) => {
      // Capture phase + preventDefault: while recording, this field owns every
      // keystroke. Otherwise ⌘W closes the window mid-recording.
      event.preventDefault();
      event.stopPropagation();

      const result = captureChord(event);
      switch (result.status) {
        case 'pending':
          setPreview(result.preview);
          return;
        case 'cancelled':
          messageRef.current(null);
          stop();
          return;
        case 'cleared':
          messageRef.current(null);
          stop();
          changeRef.current('');
          return;
        case 'rejected':
          messageRef.current(result.message);
          return;
        case 'captured': {
          const conflict = conflictRef.current?.(result.accelerator, event);
          if (conflict !== null && conflict !== undefined) {
            // Deliberately not saved, and deliberately not silent: two settings
            // sharing a chord means one of them is dead.
            messageRef.current(conflict);
            return;
          }
          messageRef.current(null);
          stop();
          changeRef.current(result.accelerator);
        }
      }
    };

    const onKeyUp = (event: KeyboardEvent) => {
      setPreview(formatModifiers(modifiersOf(event)));
    };

    window.addEventListener('keydown', onKeyDown, true);
    window.addEventListener('keyup', onKeyUp, true);
    return () => {
      window.removeEventListener('keydown', onKeyDown, true);
      window.removeEventListener('keyup', onKeyUp, true);
    };
  }, [recording]);

  const shown = formatAccelerator(accelerator);

  return (
    <div className="dibs-set-inline">
      <button
        type="button"
        id={id}
        className="dibs-hotkey"
        data-recording={recording || undefined}
        aria-labelledby={labelledBy}
        aria-describedby={describedBy}
        aria-invalid={invalid || undefined}
        // A real macOS shortcut field carries no visible instructions; the
        // conventions (⎋ cancels, ⌫ clears) live in the tooltip rather than in a
        // hint that reflows the row every time the field is armed.
        title="Press the chord to record it. ⌫ clears it, ⎋ cancels."
        onClick={() => {
          messageRef.current(null);
          setRecording((was) => !was);
        }}
        onBlur={stop}
      >
        {recording ? (
          <span className="dibs-hotkey-recording">{preview === '' ? 'Press a chord…' : preview}</span>
        ) : (
          <span className={shown === '' ? 'dibs-set-muted' : 'dibs-hotkey-chord'}>
            {shown === '' ? 'Not set' : shown}
          </span>
        )}
      </button>

      {!recording && shown !== '' && (
        <button
          type="button"
          className="dibs-set-ghost"
          aria-label="Clear shortcut"
          onClick={() => onChange('')}
        >
          ✕
        </button>
      )}
    </div>
  );
}
