/**
 * The tour: first a card, "Turn on what you use" (`FirstRunChoices`) — the clipboard, and a switch
 * each for launching apps, Ask AI, files and Stickies — then eleven chords, and you press them.
 * ⌘5, Ask, is one of them whether or not Ask AI is on — with it off, the tab opens the card that
 * turns it on, so the step can always be ticked.
 *
 * ## Why it is not a carousel
 *
 * The thing being taught is muscle memory. A slideshow of screenshots with dots at
 * the bottom teaches recognition — you can finish one and still not know how to open
 * the app — and it is also the single most-copied onboarding pattern there is. So this
 * is a **list of chords you actually press**, and pressing one ticks it off. That is
 * the whole mechanic: the tour is complete when your fingers have done it once.
 *
 * It is honest about what the presses do, which matters more than it sounds: ⌘3 here
 * does *not* switch to the Launcher, because a pane is over the modes and the hub's chords
 * stand down while it is open. Claiming otherwise would teach the chord and then
 * appear to break it. The copy says so in one line rather than pretending.
 *
 * ## Where the chords come from
 *
 * The rebindable ones are read from settings, not written here: pin, name, preview and
 * the global hotkey are all preferences, and a tour that taught ⌥P to someone who had
 * rebound it would be teaching them wrong. ⌘1–⌘5 come from `TABS`, the strip's own
 * order. The fixed ones (→, ⎋) are written out because they are genuinely fixed.
 *
 * ⌘Q is deliberately **not** a step. Quit is not something to practise.
 */
import { useEffect, useMemo, useRef, useState } from 'react';
import { TABS, TAB_LABELS, type Mode } from '../clipboard/modes';
import { CHIP_LABELS } from '../clipboard/prefix';
import { modifiersOf, parseAccelerator, formatAccelerator, type Chord } from './hotkey';
import { isImeKeystroke } from '../clipboard/accelerator';
import { OnDeviceStatusPanel } from '../ask/OnDeviceStatus';
import { FirstRunChoices, type FirstRunChoicesProps } from './FirstRunChoices';
import { tourSyncLine } from '../sync/syncText';
import { useSyncStatus } from '../sync/useSyncStatus';

export interface TourPaneProps {
  /** The live settings map, for the four chords that are preferences. */
  readonly values: Readonly<Record<string, unknown>>;
  /** Leave the tour. */
  readonly onDone: () => void;
  /** Go to Permissions, which is where the tour sends you next. */
  readonly onShowPermissions: () => void;
  /** Told once, after the pane has mounted — see `SettingsSurface.onTourShown`. */
  readonly onShown?: () => void;
  /** The first-run card's switches and their one setter (`FirstRunChoices`); no card without it. */
  readonly choices?: FirstRunChoicesProps;
}

interface Step {
  readonly id: string;
  /** An accelerator string, in Tauri/Electron syntax. */
  readonly accelerator: string;
  readonly label: string;
}

interface Group {
  readonly title: string;
  readonly steps: readonly Step[];
}

/**
 * What each scope is for, in the tour's voice. Keyed by `Scope` so a scope added to the
 * strip does not type-check until the tour can teach it.
 */
const TAB_LESSONS: Record<Mode, string> = {
  all: 'Everything you have kept, in one list — type to find or launch anything, or ? for help.',
  clips: 'Everything you have copied.',
  apps: 'Start typing to launch an application.',
  notes: 'Write something down. It saves itself.',
  // True whether or not Ask AI is on: with it off, ⌘5 opens the card that turns it on. How it
  // stands on this Mac — Apple's model answering, or what is in the way — is drawn from Rust's own
  // words (`OnDeviceStatusPanel`) under the first-run card's Ask AI switch, or under this step when
  // no card is drawn; "using your own key" stopped being the whole truth when Apple's on-device
  // model arrived in 0.3.0.
  ask: 'An AI, in the same field.',
};

function asAccelerator(value: unknown, fallback: string): string {
  return typeof value === 'string' && value.trim() !== '' ? value : fallback;
}

export function TourPane({ values, onDone, onShowPermissions, onShown, choices }: TourPaneProps) {
  /** Step ids the user has pressed. */
  const [done, setDone] = useState<ReadonlySet<string>>(new Set());
  // Read for the sync line only: what sync is on this Mac — Ready, off, sending, or too old a macOS
  // (providers.md R7).
  const [syncStatus] = useSyncStatus();
  const syncLine = tourSyncLine(syncStatus);

  // NOTE: this pane deliberately writes **no** setting.
  //
  // `general.showTourOnLaunch` is spent by the code that acts on it — `lib.rs`, at the
  // moment it decides to put the tour in front of someone unasked. Two earlier
  // arrangements were wrong:
  //
  // 1. Clearing it from the *button* left it set when the user pressed ⎋, which is the
  //    gesture this very pane teaches under "Getting out". The tour then reappeared on
  //    every launch forever.
  // 2. Clearing it on *mount* here looked right and was worse: the sidebar's first
  //    section is Tour, so opening Settings to any pane mounts this component for one
  //    render before the requested pane resolves — silently disabling the tour for
  //    someone who only wanted to change a preference.
  //
  // The launch flag belongs to the launch path, so this pane no longer takes a `set`
  // prop at all — the type is now what stops the mistake from being made a third time.
  // What it does take is `onShown`, which the hub passes only while the first-run Tour it
  // took from Rust is waiting to be acknowledged: telling the hub "I am on screen" is not
  // a write, and the hub's `tour_shown` is where the flag is spent.
  //
  // The first-run card (`choices`) does write — but only on a press of one of its switches,
  // through a setter whose key is a `FirstRunKey`, so it cannot write on mount and cannot be
  // handed this pane's own flag.
  const shownRef = useRef(onShown);
  useEffect(() => {
    shownRef.current?.();
  }, []);

  const groups = useMemo<readonly Group[]>(() => {
    const openHub = asAccelerator(values['hotkey.surface.clipboard'], 'CmdOrCtrl+Ctrl+V');
    // On unless switched off — the setting ships on, and an install that has never
    // stored it is on.
    const doubleTap = values['hotkey.doubleTapCommand'] !== false;
    const pin = asAccelerator(values['hotkey.pin'], 'Alt+P');
    // Settings can fail before its effective defaults arrive, but the Tour still draws behind the
    // error. Its fallback must therefore match the shipped ⌥R, not the old ⌥N dead key, or the
    // recovery screen teaches a chord the hub does not bind.
    const name = asAccelerator(values['hotkey.rename'], 'Alt+R');
    const preview = asAccelerator(values['hotkey.togglePreview'], 'Ctrl+Space');
    const tabsShown = values['ui.showTabs'] === true;

    return [
      {
        title: 'Getting in',
        steps: [
          {
            id: 'open',
            accelerator: openHub,
            // The habit worth forming is the double-tap: no stretch, and no application's
            // shortcut. The chord is named as the way that always works — before
            // Accessibility is granted, and in a password field, where the taps are not
            // seen. Ticking the step still means pressing the chord: a tour step is ticked
            // by a keydown inside the window, and a tap of ⌘ alone is not one.
            label: doubleTap
              ? 'Tap ⌘ twice to open Dibs from wherever you are, or press this. This is the only one you have to remember.'
              : 'Open Dibs from wherever you are. This is the only one you have to remember.',
          },
        ],
      },
      {
        // With the strip hidden (`ui.showTabs` off, the default from 0.2.0) there are no tabs
        // to be "ways in": ⌘2–⌘5 narrow the one field, and each scope is named as its chip
        // names it ("Apps", not the strip's "Launcher").
        title: tabsShown ? 'Five ways in, one window' : 'One field, narrowed when you want',
        // From `TABS`, which is the strip's own order and therefore its chords. These were
        // once written out for a strip that no longer existed (⌘1 Clips, ⌘2 Apps, ⌘3 Ask), so
        // the tour taught ⌘2 as "launch an application" while ⌘2 showed clipboard history.
        //
        // Ask is ⌘5 for everyone. It used to be a separate step drawn only while Ask AI was on,
        // because nothing then opened Ask with it off; the tab now opens the card that turns
        // it on, so the step is true — and can be ticked — on every install.
        steps: TABS.map((tab, index) => ({
          id: tab,
          accelerator: `Cmd+${index + 1}`,
          label: `${tabsShown || tab === 'all' ? TAB_LABELS[tab] : CHIP_LABELS[tab]}. ${TAB_LESSONS[tab]}`,
        })),
      },
      {
        title: 'Doing something with a clip',
        steps: [
          {
            id: 'actions',
            accelerator: 'Right',
            // No count. This said "Twenty-three" — the built-in transforms when it was
            // written — and was wrong by 0.1.9 twice over: the registry had 28 clip verbs, and
            // `→` never shows them all, because each applies to some kinds of clip and not
            // others (fifteen for a URL, twelve for plain text). A number here is a number
            // that goes stale with the next verb, and nothing would fail when it did.
            label: 'What you can do to the selected clip — change its case, format JSON, base64, open a link, save an image or copy the text in it.',
          },
          {
            id: 'pin',
            accelerator: pin,
            label: 'Pin it. Pinned clips sit at the top and are never thrown away to make room.',
          },
          {
            id: 'name',
            accelerator: name,
            label: 'Name it, so a saved token reads “Prod deploy token” instead of its contents. Naming pins it too.',
          },
          {
            id: 'preview',
            accelerator: preview,
            label: 'See the whole clip, not just the first line.',
          },
        ],
      },
      {
        title: 'Getting out',
        steps: [
          {
            id: 'escape',
            accelerator: 'Escape',
            label: 'Out of the way, instantly. Dibs stays in the menu bar.',
          },
        ],
      },
    ];
  }, [values]);

  const allSteps = useMemo(() => groups.flatMap((group) => group.steps), [groups]);

  /**
   * Every step's chord, parsed once.
   *
   * Parsed rather than compared as strings, and matched on `event.code`, so ⌥P and ⌥N
   * are recognised at all: on macOS those are dead keys that compose, and `event.key`
   * for ⌥N is a combining tilde. That is the same bug that made the rename chord type
   * a `˜` into the search field.
   */
  const chords = useMemo(
    () =>
      allSteps
        .map((step) => ({ id: step.id, chord: parseAccelerator(step.accelerator) }))
        .filter((entry): entry is { id: string; chord: Chord } => entry.chord !== null),
    [allSteps],
  );

  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      // A composition owns the bare keys but not a ⌘ or ⌥ chord — the same rule the
      // panel's keymaps follow, and the reason ⌥N registers here. The shared predicate
      // rather than a copy of it: the copy that lived here read only `isComposing`, so the
      // ⎋ WebKit delivers after `compositionend` ticked the ⎋ row.
      if (isImeKeystroke(event)) return;
      const mods = modifiersOf(event);

      const hit = chords.find(
        ({ chord }) =>
          chord.code === event.code &&
          chord.meta === mods.meta &&
          chord.ctrl === mods.ctrl &&
          chord.alt === mods.alt &&
          chord.shift === mods.shift,
      );
      if (hit === undefined) return;

      // Claimed for most chords, so practising one does not also fire whatever else
      // listens for it.
      //
      // **⎋ is the exception, and deliberately so.** It is a tour step *and* the way out
      // of Settings, and swallowing it would trap the reader on the page teaching them
      // how to leave. So ⎋ ticks its row and keeps travelling: the tick appears as the
      // pane closes, which is exactly what the step claims the key does.
      if (event.key !== 'Escape') {
        event.preventDefault();
        event.stopPropagation();
      }
      setDone((current) => {
        if (current.has(hit.id)) return current;
        const next = new Set(current);
        next.add(hit.id);
        return next;
      });
    }

    // Capture, so this runs before the hub's own capture-phase listener and before
    // anything in the tree. The tour is modal over the window while it is open.
    document.addEventListener('keydown', onKeyDown, true);
    return () => document.removeEventListener('keydown', onKeyDown, true);
  }, [chords]);

  // Just closes. The flag was spent on mount — see above — so this button no longer has
  // to be the one route out for the setting to be written.
  const finish = onDone;

  const tried = allSteps.filter((step) => done.has(step.id)).length;
  const complete = tried === allSteps.length;

  return (
    <section className="dibs-set-section dibs-tour">
      <h2 className="dibs-set-section-title">Tour</h2>

      {/* First, above the chords, so the lede's "Everything below is a chord" stays true. */}
      {choices !== undefined && <FirstRunChoices {...choices} />}

      <p className="dibs-tour-lede">
        Everything below is a chord — press each one here to get it under your fingers.
        Nothing happens yet; they do their real work behind this panel.
      </p>

      {groups.map((group) => (
        <div key={group.title} className="dibs-tour-group">
          <h3 className="dibs-tour-group-title">{group.title}</h3>
          <div className="dibs-settings-card">
            {group.steps.map((step) => (
              <div
                key={step.id}
                className="dibs-tour-step"
                data-step={step.id}
                data-tried={done.has(step.id) || undefined}
              >
                <kbd className="dibs-tour-chord">{formatAccelerator(step.accelerator)}</kbd>
                {step.id === 'ask' && choices === undefined ? (
                  // The real state under the lesson, read from Rust (`OnDeviceStatusPanel`) —
                  // here only when the card, which draws it under its Ask AI switch, is not.
                  <div className="dibs-tour-label">
                    <span>{step.label}</span>
                    <OnDeviceStatusPanel variant="tour" />
                  </div>
                ) : (
                  <p className="dibs-tour-label">{step.label}</p>
                )}
                {/* Text, not only a colour: a tick that is nothing but green is a tick
                    some users cannot see. */}
                <span className="dibs-tour-tick" aria-hidden={!done.has(step.id)}>
                  {done.has(step.id) ? 'tried' : ''}
                </span>
              </div>
            ))}
          </div>
        </div>
      ))}

      {/* The one iridescent thing in the app, and it is here because it is the one
          place collecting is the literal subject: the bar fills as you collect the
          chords. Used once, on purpose. */}
      <div className="dibs-tour-progress">
        <div
          className="dibs-tour-progress-fill"
          style={{ inlineSize: `${(tried / allSteps.length) * 100}%` }}
        />
      </div>

      {/* `aria-live` rather than `role="status"`: the progress is worth announcing, but
          claiming the `status` role would make this the surface's status region — and
          the one that matters is the "could not load settings" message, which a reader
          must not have to hunt for behind a tour's progress count. */}
      <p className="dibs-tour-count" aria-live="polite">
        {complete
          ? 'That is all of them.'
          : `${tried} of ${allSteps.length} tried — the rest are waiting.`}
      </p>

      <div className="dibs-tour-actions">
        <button type="button" className="dibs-perm-primary" onClick={finish}>
          {complete ? 'Done' : 'Skip the rest'}
        </button>
        <button type="button" className="dibs-perm-secondary" onClick={onShowPermissions}>
          Check permissions
        </button>
      </div>

      <p className="dibs-set-status">
        One thing worth doing before you start: without Accessibility, Dibs can copy
        but cannot paste for you. Permissions has the switch.
      </p>

      {/* The owner's ruling 1: sync is on and ready, and says what that means before anything
          could leave the Mac (FX-S2), and which way the code goes (the final hunt's item 15). Not
          a step — nothing to press. On macOS 13 sync stays off (providers.md R7); off, or already
          sending, it says that instead: the tour opens again long after the first run; and
          nothing until the status is read (`tourSyncLine`). */}
      {syncLine !== null && (
        <p className="dibs-set-status" data-tour="sync">
          {syncLine}
        </p>
      )}
    </section>
  );
}
