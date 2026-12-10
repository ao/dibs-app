//! Tap ⌘ twice to open Dibs — the rules for what counts as a double-tap.
//!
//! The comfortable way in. A chord was always going to cost a stretch or a clash: the
//! families that are easy to press (⌘⇧, ⌥⌘) are where every application puts its own
//! shortcuts, and the ones that are free (⌃⌥, ⌃⌘) are free because they are awkward. A
//! modifier tapped twice takes no stretch and is no application's shortcut.
//!
//! It is in addition to the chord, never instead of it. The taps are seen through
//! AppKit's event monitors (`platform::macos::double_tap`), which need Accessibility and
//! which secure keyboard entry — a password field, a terminal's "Secure Keyboard Entry" —
//! can blind. The chord is a Carbon hotkey and works in both cases.
//!
//! This file is the part that decides, and it is platform-free on purpose: it is where
//! the mistakes would be (a ⌘C followed by a ⌘V is two ⌘ presses in quick succession),
//! and here it is tested against timestamps rather than against a keyboard.
//!
//! ## Keys the monitors never see
//!
//! A ⌘ press only counts if no key went down with it, and the monitors cannot see every key.
//! The system takes some chords before any application does — ⌘Tab, ⌘Space for Spotlight, ⌘`,
//! another app's global hotkey — so ⌘Tab pressed twice reached the rules as two clean ⌘ taps and
//! opened Dibs. So every modifier change comes with what the system says about the keyboard
//! ([`Keyboard`]), counted where the hardware's events enter, before anything takes them: how
//! many keys have gone down, and when the newest did.
//!
//! **The time is what places a key inside the pair or not.** Both facts are read when the
//! monitor's callback runs, which on a busy main thread is well after the event — so a count
//! alone cancelled a real ⌘⌘ when the user typed straight after it (the count had moved by the
//! late release), and missed a ⌘Tab whose Tab landed before a late first callback (the count was
//! taken with it already in). Placed by time, a key-down between the first press and this change
//! is a chord; one after this change is not, yet. Only the newest key-down has a time, so two or
//! more since the pair began — or any, when the system gave no time — count against it.
//!
//! **Secure keyboard entry** hides key-downs from observers while modifier changes may still
//! arrive, so ⌘C⌘V in a secure terminal could look like a double-tap. A pair that saw the shield
//! is therefore reported as [`Tapped::Shielded`] and not acted on — which switches double-tap off
//! system-wide while any app holds secure input. Whether the HID counter still moves under it is
//! not yet measured; if it does, this rule can go (the stability round's real-app checklist).

use std::time::Duration;

/// The setting that switches it on. On by default: it only acts once Dibs has
/// Accessibility, which the first run asks for anyway.
pub const SETTING_KEY: &str = "hotkey.doubleTapCommand";

/// How long ⌘ may be held for a press to count as a tap. A deliberate tap is well under
/// 200 ms; holding ⌘ longer than this is the start of something else.
pub const MAX_TAP: Duration = Duration::from_millis(350);

/// From the first tap's release to the second tap's press.
pub const MAX_GAP: Duration = Duration::from_millis(400);

/// What the system says about the keyboard when the modifiers change — the facts no event
/// monitor can see.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Keyboard {
    /// Keys gone down since the system started, counted where the hardware's events enter
    /// (on macOS the HID system's key-down counter) — so including the ones a system shortcut
    /// or another app's hotkey took before any monitor saw them. Only its changes matter.
    pub key_downs: u64,
    /// When the newest of those went down, on the clock the inputs' `at` is on. `None` when the
    /// system did not say, and then any key-down since a pair began counts against it.
    pub last_key_down: Option<Duration>,
    /// Whether some application has secure keyboard entry on, hiding key-downs from observers.
    pub shielded: bool,
}

/// What the keyboard and mouse did, reduced to what the rules need.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    /// The modifier keys changed. `command` is whether either ⌘ is down now; `others`
    /// whether ⇧, ⌃, ⌥ or fn is. Caps Lock is a state, not a key being held, so it is in
    /// neither. `keyboard` is read at the same moment.
    Modifiers {
        command: bool,
        others: bool,
        keyboard: Keyboard,
    },
    /// Any key went down, or a mouse button, or the scroll wheel moved: the ⌘ press was
    /// part of a chord (⌘C) or a gesture (⌘-click, ⌘-scroll), not a tap.
    Other,
}

/// What one input completed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tapped {
    /// Nothing.
    No,
    /// A double-tap: open Dibs.
    Twice,
    /// A double-tap the keyboard's shield was up for at some point, so not one to act on — told
    /// apart so the shell can say, once, why ⌘⌘ did nothing.
    Shielded,
}

/// A pair in progress: when its first press went down, and what the keyboard said then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pair {
    started: Duration,
    key_downs: u64,
    /// Whether the keyboard was shielded at any change in the pair.
    shielded: bool,
}

impl Pair {
    fn starting(at: Duration, keyboard: Keyboard) -> Self {
        Self {
            started: at,
            key_downs: keyboard.key_downs,
            shielded: keyboard.shielded,
        }
    }

    /// The pair, having seen this change.
    fn seen(self, keyboard: Keyboard) -> Self {
        Self {
            shielded: self.shielded || keyboard.shielded,
            ..self
        }
    }

    /// Whether a key went down inside the pair, as of the change at `at` (module docs).
    fn interrupted_by(self, keyboard: Keyboard, at: Duration) -> bool {
        let since = keyboard.key_downs.wrapping_sub(self.key_downs);
        match keyboard.last_key_down {
            Some(last) if last > self.started && last <= at => true,
            Some(_) => since >= 2,
            None => since >= 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    /// ⌘ alone went down at `pressed`, from nothing held.
    FirstDown { pair: Pair, pressed: Duration },
    /// The first tap ended at `released`.
    FirstUp { pair: Pair, released: Duration },
    /// ⌘ alone went down again at `pressed`, inside the gap.
    SecondDown { pair: Pair, pressed: Duration },
}

impl State {
    fn pair(self) -> Option<Pair> {
        match self {
            State::Idle => None,
            State::FirstDown { pair, .. }
            | State::FirstUp { pair, .. }
            | State::SecondDown { pair, .. } => Some(pair),
        }
    }
}

/// Feeds on [`Input`]s and says when one completes a double-tap.
#[derive(Debug)]
pub struct DoubleTap {
    state: State,
    /// Whether any modifier was held at the last change. A tap has to start from nothing
    /// held, or ⌘⇧ with the ⇧ let go first would read as ⌘ pressed alone.
    held: bool,
}

impl Default for DoubleTap {
    fn default() -> Self {
        Self::new()
    }
}

impl DoubleTap {
    pub fn new() -> Self {
        Self {
            state: State::Idle,
            held: false,
        }
    }

    /// Feed one input observed at `at`, on any clock that only moves forward. Says what it
    /// completed: a double-tap completes on the second release, so one that turns into
    /// ⌘-something on the second press never does.
    pub fn feed(&mut self, input: Input, at: Duration) -> Tapped {
        let (command, others, keyboard) = match input {
            Input::Other => {
                self.state = State::Idle;
                return Tapped::No;
            }
            Input::Modifiers {
                command,
                others,
                keyboard,
            } => (command, others, keyboard),
        };
        let from_nothing = !self.held;
        self.held = command || others;

        // A key that went down inside the pair — one the system took before any monitor saw
        // it — makes the pair a chord. It ends the pair; this change may still begin the next.
        if self
            .state
            .pair()
            .is_some_and(|pair| pair.interrupted_by(keyboard, at))
        {
            self.state = State::Idle;
        }

        if others {
            self.state = State::Idle;
            return Tapped::No;
        }

        if command {
            self.state = match self.state {
                // A press only counts from nothing held: not ⌘ left over from ⌘⇧, and not
                // the second ⌘ key joining the first.
                _ if !from_nothing => State::Idle,
                State::FirstUp { pair, released } if at.saturating_sub(released) <= MAX_GAP => {
                    State::SecondDown {
                        pair: pair.seen(keyboard),
                        pressed: at,
                    }
                }
                // Idle, or a first tap released too long ago to pair with: this press can
                // still be the first of a new pair.
                _ => State::FirstDown {
                    pair: Pair::starting(at, keyboard),
                    pressed: at,
                },
            };
            return Tapped::No;
        }

        // Everything released.
        let (next, tapped) = match self.state {
            State::FirstDown { pair, pressed } if at.saturating_sub(pressed) <= MAX_TAP => (
                State::FirstUp {
                    pair: pair.seen(keyboard),
                    released: at,
                },
                Tapped::No,
            ),
            State::SecondDown { pair, pressed } if at.saturating_sub(pressed) <= MAX_TAP => {
                let tapped = if pair.seen(keyboard).shielded {
                    Tapped::Shielded
                } else {
                    Tapped::Twice
                };
                (State::Idle, tapped)
            }
            _ => (State::Idle, Tapped::No),
        };
        self.state = next;
        tapped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A keyboard on which no key the monitors missed has gone down, and nothing is shielded.
    const QUIET: Keyboard = Keyboard {
        key_downs: 0,
        last_key_down: None,
        shielded: false,
    };

    const fn modifiers(command: bool, others: bool, keyboard: Keyboard) -> Input {
        Input::Modifiers {
            command,
            others,
            keyboard,
        }
    }

    const DOWN: Input = modifiers(true, false, QUIET);
    const UP: Input = modifiers(false, false, QUIET);
    const SHIFT_TOO: Input = modifiers(true, true, QUIET);
    const SHIFT_ALONE: Input = modifiers(false, true, QUIET);

    /// ⌘ down or up with `keys` key-downs counted so far — the ones the monitors did not see —
    /// and no time for the newest.
    const fn down_after(keys: u64) -> Input {
        modifiers(true, false, counted(keys, None))
    }
    const fn up_after(keys: u64) -> Input {
        modifiers(false, false, counted(keys, None))
    }

    /// The keyboard as a callback reads it: `keys` counted, the newest at `last` ms.
    const fn counted(keys: u64, last: Option<u64>) -> Keyboard {
        Keyboard {
            key_downs: keys,
            last_key_down: match last {
                Some(at) => Some(Duration::from_millis(at)),
                None => None,
            },
            shielded: false,
        }
    }

    const SHIELDED: Keyboard = Keyboard {
        key_downs: 0,
        last_key_down: None,
        shielded: true,
    };

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn the_setting_exists_and_is_on_by_default() {
        let def = crate::settings::schema::SCHEMA
            .iter()
            .find(|def| def.key == SETTING_KEY)
            .expect("the schema declares the double-tap setting under this key");
        assert_eq!(def.default, serde_json::json!(true));
        assert_eq!(def.section, "Hotkeys");
    }

    /// Feeds `(input, at_ms)` in order and returns the indices that fired.
    fn fired(steps: &[(Input, u64)]) -> Vec<usize> {
        let mut tap = DoubleTap::new();
        steps
            .iter()
            .enumerate()
            .filter_map(|(i, (input, at))| {
                (tap.feed(*input, ms(*at)) == Tapped::Twice).then_some(i)
            })
            .collect()
    }

    #[test]
    fn two_quick_taps_fire_on_the_second_release() {
        assert_eq!(fired(&[(DOWN, 0), (UP, 90), (DOWN, 250), (UP, 330)]), vec![3]);
    }

    #[test]
    fn one_tap_does_nothing() {
        assert!(fired(&[(DOWN, 0), (UP, 90)]).is_empty());
    }

    #[test]
    fn a_copy_then_a_paste_is_not_a_double_tap() {
        // ⌘C then ⌘V, fast: two ⌘ presses inside the windows, each with a key in it.
        let steps = [
            (DOWN, 0),
            (Input::Other, 40),
            (UP, 110),
            (DOWN, 200),
            (Input::Other, 230),
            (UP, 300),
        ];
        assert!(fired(&steps).is_empty());
    }

    #[test]
    fn a_key_between_the_taps_cancels() {
        let steps = [(DOWN, 0), (UP, 90), (Input::Other, 150), (DOWN, 250), (UP, 330)];
        assert!(fired(&steps).is_empty());
    }

    #[test]
    fn a_key_during_the_second_press_cancels() {
        // Double-tap that becomes ⌘-something on the second press: never fires.
        let steps = [(DOWN, 0), (UP, 90), (DOWN, 250), (Input::Other, 280), (UP, 330)];
        assert!(fired(&steps).is_empty());
    }

    #[test]
    fn command_clicking_twice_is_not_a_double_tap() {
        let steps = [
            (DOWN, 0),
            (Input::Other, 50),
            (UP, 120),
            (DOWN, 220),
            (Input::Other, 260),
            (UP, 320),
        ];
        assert!(fired(&steps).is_empty());
    }

    #[test]
    fn a_held_command_is_not_a_tap() {
        let steps = [(DOWN, 0), (UP, 400), (DOWN, 500), (UP, 580)];
        assert!(fired(&steps).is_empty(), "the first press was held 400 ms");
        let steps = [(DOWN, 0), (UP, 90), (DOWN, 200), (UP, 600)];
        assert!(fired(&steps).is_empty(), "the second press was held 400 ms");
    }

    #[test]
    fn taps_too_far_apart_do_not_fire() {
        assert!(fired(&[(DOWN, 0), (UP, 90), (DOWN, 600), (UP, 680)]).is_empty());
    }

    #[test]
    fn a_late_second_tap_starts_a_new_pair() {
        // Too slow to pair with the first, but it can be the first of the next pair.
        let steps = [
            (DOWN, 0),
            (UP, 90),
            (DOWN, 600),
            (UP, 680),
            (DOWN, 800),
            (UP, 870),
        ];
        assert_eq!(fired(&steps), vec![5]);
    }

    #[test]
    fn the_limits_themselves_still_count() {
        let tap = MAX_TAP.as_millis() as u64;
        let gap = MAX_GAP.as_millis() as u64;
        let steps = [(DOWN, 0), (UP, tap), (DOWN, tap + gap), (UP, 2 * tap + gap)];
        assert_eq!(fired(&steps), vec![3]);
    }

    #[test]
    fn another_modifier_cancels() {
        // ⌘⇧ pressed twice, as for a ⇧⌘ shortcut fumbled.
        let steps = [
            (DOWN, 0),
            (SHIFT_TOO, 30),
            (UP, 90),
            (DOWN, 200),
            (SHIFT_TOO, 220),
            (UP, 300),
        ];
        assert!(fired(&steps).is_empty());
    }

    #[test]
    fn a_tap_must_start_from_nothing_held() {
        // ⇧ held, ⌘ tapped, ⇧ let go, ⌘ tapped: the first ⌘ was not pressed alone.
        let steps = [
            (SHIFT_ALONE, 0),
            (SHIFT_TOO, 50),
            (DOWN, 100),
            (UP, 150),
            (DOWN, 300),
            (UP, 370),
        ];
        assert!(fired(&steps).is_empty());
    }

    #[test]
    fn three_taps_fire_once_and_the_fourth_fires_again() {
        // Taps 1–2 fire; tap 3 starts a new pair, which tap 4 completes.
        let steps = [
            (DOWN, 0),
            (UP, 80),
            (DOWN, 200),
            (UP, 280),
            (DOWN, 400),
            (UP, 480),
            (DOWN, 600),
            (UP, 680),
        ];
        assert_eq!(fired(&steps), vec![3, 7]);
    }

    #[test]
    fn both_command_keys_held_together_is_not_a_tap() {
        // Left ⌘ down, right ⌘ down (still "command"), both up: a second change while
        // already down is not a clean tap.
        let steps = [(DOWN, 0), (DOWN, 40), (UP, 90), (DOWN, 250), (UP, 330)];
        assert!(fired(&steps).is_empty());
    }

    /// ⌘Tab ⌘Tab, quickly: the Tabs go to the app switcher before any monitor sees them, so the
    /// rules used to get two clean ⌘ taps and open Dibs over the switcher.
    #[test]
    fn a_key_the_system_took_inside_each_tap_cancels_the_pair() {
        let steps = [
            (down_after(0), 0),
            (up_after(1), 90),
            (down_after(1), 250),
            (up_after(2), 330),
        ];
        assert!(fired(&steps).is_empty(), "⌘Tab twice opened Dibs");
    }

    #[test]
    fn a_key_the_system_took_during_the_second_tap_alone_cancels_it() {
        // ⌘ tapped, then ⌘Space for Spotlight.
        let steps = [
            (down_after(5), 0),
            (up_after(5), 90),
            (down_after(5), 250),
            (up_after(6), 330),
        ];
        assert!(fired(&steps).is_empty());
    }

    #[test]
    fn a_key_the_system_took_between_the_taps_cancels_them() {
        let steps = [
            (down_after(5), 0),
            (up_after(5), 90),
            (down_after(6), 250),
            (up_after(6), 330),
        ];
        assert!(fired(&steps).is_empty());
    }

    #[test]
    fn a_clean_pair_after_a_swallowed_key_still_fires() {
        // The count moving cancels the pair it moved inside, not the next one: a real
        // double-tap straight after ⌘Tab must still open Dibs.
        let steps = [
            (down_after(0), 0),
            (up_after(1), 90),
            (down_after(1), 600),
            (up_after(1), 680),
            (down_after(1), 800),
            (up_after(1), 870),
        ];
        assert_eq!(fired(&steps), vec![5]);
    }

    /// ⌘C⌘V in a terminal with Secure Keyboard Entry on: the C and the V are hidden from the
    /// monitors, and only the ⌘ changes arrive.
    #[test]
    fn nothing_fires_while_the_keyboard_is_shielded() {
        let down = modifiers(true, false, SHIELDED);
        let up = modifiers(false, false, SHIELDED);
        let steps = [(down, 0), (up, 90), (down, 250), (up, 330)];
        assert!(fired(&steps).is_empty(), "⌘C⌘V in a secure terminal opened Dibs");
    }

    #[test]
    fn a_pair_the_shield_came_down_in_the_middle_of_does_not_fire() {
        let steps = [
            (modifiers(true, false, SHIELDED), 0),
            (modifiers(false, false, SHIELDED), 90),
            (DOWN, 250),
            (UP, 330),
        ];
        assert!(fired(&steps).is_empty(), "half a pair was seen through the shield");

        // And once it is down, a whole pair works again.
        let steps = [
            (modifiers(true, false, SHIELDED), 0),
            (modifiers(false, false, SHIELDED), 90),
            (DOWN, 500),
            (UP, 570),
            (DOWN, 700),
            (UP, 770),
        ];
        assert_eq!(fired(&steps), vec![5]);
    }

    /// The monitors' callbacks run late on a busy main thread, and the keyboard is read when
    /// they run. ⌘⌘ and then a letter typed straight after: by the late release the count had
    /// moved, and a count alone cancelled a real double-tap. Its time puts the letter after.
    #[test]
    fn typing_straight_after_a_double_tap_read_late_still_opens_dibs() {
        let steps = [
            (modifiers(true, false, counted(0, None)), 0),
            (modifiers(false, false, counted(0, None)), 90),
            (modifiers(true, false, counted(1, Some(360))), 250),
            (modifiers(false, false, counted(1, Some(360))), 330),
        ];
        assert_eq!(fired(&steps), vec![3], "a letter typed after ⌘⌘ cancelled it");
    }

    /// The other way round: ⌘Tab whose first callback ran after the Tab, so the count was
    /// taken with the Tab already in it and never moved. Its time puts the Tab inside.
    #[test]
    fn a_key_that_landed_before_a_late_first_callback_still_cancels() {
        let tab_read_late = counted(1, Some(40));
        let steps = [
            (modifiers(true, false, tab_read_late), 0),
            (modifiers(false, false, tab_read_late), 90),
            (modifiers(true, false, tab_read_late), 250),
            (modifiers(false, false, tab_read_late), 330),
        ];
        assert!(fired(&steps).is_empty(), "⌘Tab then ⌘ opened Dibs");
    }

    #[test]
    fn two_unseen_keys_since_the_pair_began_cancel_it_even_when_the_newest_is_after() {
        // Only the newest key-down has a time; the other could have been inside the pair.
        let steps = [
            (modifiers(true, false, counted(0, None)), 0),
            (modifiers(false, false, counted(0, None)), 90),
            (modifiers(true, false, counted(2, Some(360))), 250),
            (modifiers(false, false, counted(2, Some(360))), 330),
        ];
        assert!(fired(&steps).is_empty());
    }

    /// A double-tap the shield was up for is not acted on — but it is told apart from nothing,
    /// so the shell can say once why ⌘⌘ did nothing.
    #[test]
    fn a_double_tap_seen_through_the_shield_is_reported_not_acted_on() {
        let mut tap = DoubleTap::new();
        let down = modifiers(true, false, SHIELDED);
        let up = modifiers(false, false, SHIELDED);
        let outcomes: Vec<Tapped> = [(down, 0), (up, 90), (down, 250), (up, 330)]
            .iter()
            .map(|(input, at)| tap.feed(*input, ms(*at)))
            .collect();
        assert_eq!(outcomes, [Tapped::No, Tapped::No, Tapped::No, Tapped::Shielded]);
    }
}
