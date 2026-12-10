//! Verbs about the machine and its windows.
//!
//! Two families in one table, because they are one family from the palette's point of view:
//! things you do that are not about a clip. *Lock Screen*, *Mute*, *Empty Trash*, *Left
//! Half*. Every one is [`ActionKind::Global`] — it needs no noun, which is exactly why it
//! could not be a `Transform` and why it is not an [`AppVerb`](super::appverbs::AppVerb)
//! either.
//!
//! ## Why they hold platform handles
//!
//! Every row makes a native call, so like the app verbs these cannot be a table of pure
//! functions: each carries an `Arc<dyn SystemControls>` and an `Arc<dyn Windows>`, bundled at
//! call time into a [`Machine`]. That is also what makes them testable — [`fake::FakeSystem`]
//! and [`fake::FakeWindows`] record what was asked of them, so
//! `muting_a_muted_mac_unmutes_it` asserts on the *decision* rather than on the machine the
//! test happens to run on.
//!
//! ## Why some of them declare `Permission::Shell` and what that costs
//!
//! Seven of the sixteen system verbs spawn exactly one process with a fixed argument vector
//! — `osascript`, `screencapture`, `shortcuts`. There is no public API for restarting a Mac,
//! for setting the system appearance, or for Focus; `platform::macos::system`'s header has
//! the table of what each alternative would have cost. Spawning is the same thing
//! `apps::AppAction` does for `/usr/bin/open`, so these declare the same
//! [`Permission::Shell`], and [`SHELL`] is the one place that list lives.
//!
//! **This is not free.** `actions::resolve` hands every *registry* action
//! [`Grants::none`](super::Grants::none), so a `Shell` verb reached that way refuses itself
//! with a `PermissionDenied` naming the permission — visibly, not silently, but it refuses.
//! [`grants`] is what a caller passes on the run path to make those seven work; see its docs.
//! The nine native verbs and all twelve window verbs declare nothing and work either way.
//!
//! Window management needs the Accessibility permission, which is not a `Permission` at all —
//! it is granted by the OS rather than by Dibs, so it cannot be declared here. It is
//! checked before every placement and reported as [`ACCESSIBILITY_HINT`]. A window verb that
//! silently did nothing is the bug class this codebase has shipped twice in a week.
//!
//! ## Why the geometry is in this file and not next to the AX calls
//!
//! "Left half", "cycle to a third", "the next display" and "never off screen" are arithmetic
//! over a screen's visible frame, and `platform::geometry`'s module docs give the reason they
//! live away from the native call: geometry that sits beside an `NSScreen` call can only be
//! asserted on the machine the test runs on. So [`place_slot`], [`fit_actual`] and
//! [`next_display`] take numbers and return numbers, and a test can hand them a display
//! above the primary one with a negative origin, a Dock, a notch, and an application that
//! refuses to be resized.
//!
//! Nothing here writes its own clamp: [`clamp_into`] already fits a frame inside a visible
//! frame and already shrinks one that cannot fit, and a second copy of that would be a
//! second thing to get wrong.

use super::{Action, ActionContext, ActionError, Grants, Result};
use crate::contracts::{ActionKind, ActionResult, Permission, ToastVariant};
use crate::platform::geometry::{clamp_into, Rect};
use crate::platform::{PlatformError, SystemControls, Windows};
use async_trait::async_trait;
use std::sync::Arc;

/// What a verb is told about the machine it is running on.
///
/// One bundle rather than two tables, so adding a verb is one row whether it is about the
/// speakers or about a window.
pub struct Machine<'a> {
    pub controls: &'a dyn SystemControls,
    pub windows: &'a dyn Windows,
}

/// One verb about the machine.
pub struct SystemVerb {
    id: &'static str,
    title: &'static str,
    keywords: &'static [&'static str],
    icon: Option<&'static str>,
    destructive: bool,
    needs: &'static [Permission],
    run: fn(&Machine<'_>) -> Result<ActionResult>,
    controls: Arc<dyn SystemControls>,
    windows: Arc<dyn Windows>,
}

#[async_trait]
impl Action for SystemVerb {
    fn id(&self) -> &str {
        self.id
    }

    fn title(&self) -> &str {
        self.title
    }

    fn keywords(&self) -> Vec<&str> {
        self.keywords.to_vec()
    }

    fn icon(&self) -> Option<&str> {
        self.icon
    }

    fn kind(&self) -> ActionKind {
        ActionKind::Global
    }

    fn needs(&self) -> &[Permission] {
        self.needs
    }

    fn destructive(&self) -> bool {
        self.destructive
    }

    /// Runs the verb on a blocking thread rather than on the runtime worker that called it.
    ///
    /// Not ceremony. These are the only actions in Dibs whose work is *waiting*: an
    /// Accessibility read blocks until the target application answers (up to
    /// `platform::macos::windows::AX_TIMEOUT`), the screen list waits on the main thread, and
    /// `osascript` is a process. Every one of those on a runtime worker is a worker the
    /// clipboard poller and the AI stream cannot have.
    async fn run(&self, _ctx: &ActionContext) -> Result<ActionResult> {
        let controls = self.controls.clone();
        let windows = self.windows.clone();
        let run = self.run;

        tokio::task::spawn_blocking(move || {
            run(&Machine {
                controls: controls.as_ref(),
                windows: windows.as_ref(),
            })
        })
        .await
        // A `JoinError` here means the verb panicked. Reported rather than unwrapped: a
        // panic in one verb must not take the IPC command with it.
        .map_err(|err| ActionError::Failed(format!("the verb did not finish: {err}")))?
    }
}

/// Every system and window verb, bound to one pair of platform handles.
pub fn all(controls: Arc<dyn SystemControls>, windows: Arc<dyn Windows>) -> Vec<Arc<dyn Action>> {
    VERBS
        .iter()
        .map(|spec| {
            Arc::new(SystemVerb {
                id: spec.id,
                title: spec.title,
                keywords: spec.keywords,
                icon: spec.icon,
                destructive: spec.destructive,
                needs: spec.needs,
                run: spec.run,
                controls: controls.clone(),
                windows: windows.clone(),
            }) as Arc<dyn Action>
        })
        .collect()
}

/// The capabilities the seven spawning verbs need, for whoever owns the run path.
///
/// `Grants::none().grant(Permission::Shell)` — nothing more. Deliberately a function here
/// rather than a `Grants` built at the call site, so that the set is defined next to the
/// [`SHELL`] table it has to match and an audit has one name to grep for.
///
/// **Scoped to this namespace and no wider.** `ipc::commands::run_action` takes its grants
/// from whichever *source* produced the action precisely so that permitting one thing does
/// not permit another: a future `json.jq` runs an arbitrary binary over clipboard content and
/// must stay refused. Handing this to every registry action would undo that, and there is a
/// test in `actions::mod` named for it —
/// `a_registry_action_never_inherits_a_capability_granted_for_a_source`.
pub fn grants() -> Grants {
    Grants::none().grant(Permission::Shell)
}

/// What a verb needs when it makes only framework calls.
static NOTHING: &[Permission] = &[];

/// What a verb needs when it spawns a process.
///
/// The same declaration `apps::AppAction` makes for `/usr/bin/open`. Seven verbs share this
/// one slice, so "which verbs spawn?" has a single answer and
/// `only_the_verbs_that_spawn_a_process_declare_the_shell_permission` can check it.
static SHELL: &[Permission] = &[Permission::Shell];

/// The message a window verb gives when Accessibility has not been granted.
///
/// It names the pane, because "accessibility permission not granted" — [`PlatformError`]'s
/// own wording — does not tell anyone what to do, and an unhelpful message is only marginally
/// better than the silent no-op it replaced.
pub const ACCESSIBILITY_HINT: &str = "Dibs needs the Accessibility permission to move \
     another application's window. Grant it in System Settings → Privacy & Security → \
     Accessibility, then try this again.";

/// How much one press of Volume Up or Volume Down moves the slider.
///
/// A sixteenth, which is what the keyboard's own volume keys do — so holding ⌘K's verb and
/// holding F12 feel like the same control rather than two.
pub const VOLUME_STEP: f64 = 1.0 / 16.0;

/// The table, so adding a verb is one row.
struct Spec {
    id: &'static str,
    title: &'static str,
    keywords: &'static [&'static str],
    icon: Option<&'static str>,
    destructive: bool,
    needs: &'static [Permission],
    run: fn(&Machine<'_>) -> Result<ActionResult>,
}

static VERBS: &[Spec] = &[
    // ── The machine ──────────────────────────────────────────────────────
    Spec {
        id: "system.lock",
        title: "Lock Screen",
        keywords: &["lock", "screen", "secure", "away", "afk", "screensaver"],
        icon: Some("🔒"),
        destructive: false,
        needs: NOTHING,
        run: |m| {
            m.controls.lock_screen().map_err(platform_error)?;
            // `Close`, not a toast: the login window is about to cover everything, and a
            // toast nobody can read is worse than nothing.
            Ok(ActionResult::Close)
        },
    },
    Spec {
        id: "system.sleep",
        title: "Sleep",
        keywords: &["sleep", "suspend", "standby", "nap", "power"],
        icon: Some("😴"),
        destructive: false,
        needs: SHELL,
        run: |m| {
            m.controls.sleep_system().map_err(platform_error)?;
            Ok(ActionResult::Close)
        },
    },
    Spec {
        id: "system.displaysleep",
        title: "Sleep Displays",
        keywords: &[
            "display",
            "monitor",
            "screen off",
            "blank",
            "dim",
            "backlight",
        ],
        icon: Some("🌙"),
        destructive: false,
        needs: NOTHING,
        run: |m| {
            m.controls.sleep_displays().map_err(platform_error)?;
            Ok(ActionResult::Close)
        },
    },
    Spec {
        id: "system.emptytrash",
        title: "Empty Trash — cannot be undone",
        keywords: &["trash", "empty", "bin", "delete", "clean", "purge"],
        icon: Some("🗑"),
        // Unrecoverable, which is the whole test for this flag: the Trash is where
        // recoverable deletions already went, so emptying it is the end of the line.
        destructive: true,
        needs: NOTHING,
        run: |m| {
            let removed = m.controls.empty_trash().map_err(platform_error)?;
            toast(match removed {
                // "Emptied the Trash" on an empty Trash is indistinguishable from a verb
                // that failed quietly, and this is the one verb where the user most wants
                // to know whether anything happened.
                0 => "The Trash was already empty.".to_owned(),
                1 => "The Trash is empty — 1 item removed.".to_owned(),
                n => format!("The Trash is empty — {n} items removed."),
            })
        },
    },
    Spec {
        id: "system.appearance",
        title: "Toggle Dark Mode",
        keywords: &["dark", "light", "mode", "appearance", "theme", "night"],
        icon: Some("🌗"),
        destructive: false,
        needs: SHELL,
        run: |m| {
            let current = m.controls.appearance().ok_or_else(|| {
                ActionError::Failed("macOS did not say whether it is in dark mode".into())
            })?;
            let next = current.toggled();
            m.controls.set_appearance(next).map_err(platform_error)?;
            toast(format!(
                "Switched to {} appearance.",
                next.as_str().to_lowercase()
            ))
        },
    },
    Spec {
        id: "system.dnd",
        title: "Toggle Do Not Disturb",
        keywords: &[
            "dnd",
            "focus",
            "notifications",
            "quiet",
            "disturb",
            "silence",
        ],
        icon: Some("🌜"),
        destructive: false,
        needs: SHELL,
        run: |m| {
            m.controls.toggle_do_not_disturb().map_err(platform_error)?;
            // "Toggled" rather than "on"/"off": Focus cannot be *read* on any current
            // macOS, so claiming a resulting state would be a guess. See
            // `SystemControls::toggle_do_not_disturb`.
            toast("Do Not Disturb toggled.")
        },
    },
    Spec {
        id: "system.desktopicons",
        title: "Show or Hide Desktop Icons",
        keywords: &["desktop", "icons", "clean", "hide", "show", "clutter"],
        icon: Some("🖥"),
        destructive: false,
        needs: NOTHING,
        run: |m| {
            let visible = m.controls.desktop_icons_visible().ok_or_else(|| {
                ActionError::Failed("Finder did not say whether it is drawing desktop icons".into())
            })?;
            m.controls
                .set_desktop_icons_visible(!visible)
                .map_err(platform_error)?;
            // The restart is mentioned because the user is about to see the desktop flash
            // and every Finder window blink, and an unexplained flash reads as a crash.
            toast(if visible {
                "Desktop icons hidden — Finder is restarting."
            } else {
                "Desktop icons shown — Finder is restarting."
            })
        },
    },
    Spec {
        id: "system.mute",
        title: "Mute or Unmute",
        keywords: &["mute", "unmute", "silence", "sound", "audio", "volume"],
        icon: Some("🔇"),
        destructive: false,
        needs: NOTHING,
        run: |m| {
            let muted = m.controls.is_muted().ok_or_else(|| {
                ActionError::Failed(
                    "macOS did not say whether the output is muted, so there is nothing to \
                     toggle"
                        .into(),
                )
            })?;
            m.controls.set_muted(!muted).map_err(platform_error)?;
            toast(if muted { "Unmuted." } else { "Muted." })
        },
    },
    Spec {
        id: "system.volumeup",
        title: "Volume Up",
        keywords: &["volume", "louder", "up", "sound", "audio"],
        icon: Some("🔊"),
        destructive: false,
        needs: NOTHING,
        run: |m| adjust_volume(m.controls, VOLUME_STEP),
    },
    Spec {
        id: "system.volumedown",
        title: "Volume Down",
        keywords: &["volume", "quieter", "down", "sound", "audio"],
        icon: Some("🔉"),
        destructive: false,
        needs: NOTHING,
        run: |m| adjust_volume(m.controls, -VOLUME_STEP),
    },
    Spec {
        id: "system.eject",
        title: "Eject All Disks",
        keywords: &["eject", "unmount", "disk", "volume", "drive", "usb"],
        icon: Some("⏏"),
        // Destructive: a volume yanked while something is mid-write loses data, and the
        // user is the only one who knows whether Time Machine is running.
        destructive: true,
        needs: NOTHING,
        run: |m| {
            let ejected = m.controls.eject_all_disks().map_err(platform_error)?;
            if ejected.is_empty() {
                return toast("Nothing to eject — no removable volumes are mounted.");
            }
            // Named, not counted: "3 volumes ejected" leaves the user wondering which
            // three, and this is a verb they may have pressed by mistake.
            toast(format!("Ejected {}.", ejected.join(", ")))
        },
    },
    Spec {
        id: "system.restart",
        title: "Restart",
        keywords: &["restart", "reboot", "reset"],
        icon: Some("🔄"),
        destructive: true,
        needs: SHELL,
        run: |m| {
            m.controls.restart().map_err(platform_error)?;
            Ok(ActionResult::Close)
        },
    },
    Spec {
        id: "system.shutdown",
        title: "Shut Down",
        keywords: &["shut down", "shutdown", "power off", "off", "halt"],
        icon: Some("⏻"),
        destructive: true,
        needs: SHELL,
        run: |m| {
            m.controls.shut_down().map_err(platform_error)?;
            Ok(ActionResult::Close)
        },
    },
    Spec {
        id: "system.logout",
        title: "Log Out",
        keywords: &["log out", "logout", "sign out", "session", "switch user"],
        icon: Some("🚪"),
        destructive: true,
        needs: SHELL,
        run: |m| {
            m.controls.log_out().map_err(platform_error)?;
            Ok(ActionResult::Close)
        },
    },
    Spec {
        id: "system.bluetooth",
        title: "Toggle Bluetooth",
        keywords: &["bluetooth", "wireless", "radio", "headphones", "airpods"],
        icon: Some("📶"),
        destructive: false,
        needs: NOTHING,
        run: |m| {
            let on = m.controls.bluetooth_power().ok_or_else(|| {
                ActionError::Failed("this Mac did not report a Bluetooth controller".into())
            })?;
            m.controls
                .set_bluetooth_power(!on)
                .map_err(platform_error)?;
            toast(if on {
                "Bluetooth off."
            } else {
                "Bluetooth on."
            })
        },
    },
    Spec {
        id: "system.screenshot",
        title: "Screenshot Region",
        keywords: &[
            "screenshot",
            "capture",
            "region",
            "selection",
            "grab",
            "snip",
        ],
        icon: Some("📸"),
        destructive: false,
        needs: SHELL,
        run: |m| {
            m.controls.screenshot_region().map_err(platform_error)?;
            // `Close` is load-bearing here rather than tidy: the region selector is a
            // full-screen overlay, and Dibs's panel sits *above* the normal window level
            // — so a panel left open would be in the middle of the thing being framed.
            Ok(ActionResult::Close)
        },
    },
    // ── Windows ──────────────────────────────────────────────────────────
    Spec {
        id: "window.left",
        title: "Left Half",
        keywords: &["left", "half", "snap", "split", "tile", "window"],
        icon: Some("◀"),
        destructive: false,
        needs: NOTHING,
        run: |m| place_window(m.windows, Slot::LeftHalf),
    },
    Spec {
        id: "window.right",
        title: "Right Half",
        keywords: &["right", "half", "snap", "split", "tile", "window"],
        icon: Some("▶"),
        destructive: false,
        needs: NOTHING,
        run: |m| place_window(m.windows, Slot::RightHalf),
    },
    Spec {
        id: "window.top",
        title: "Top Half",
        keywords: &["top", "upper", "half", "snap", "window"],
        icon: Some("▲"),
        destructive: false,
        needs: NOTHING,
        run: |m| place_window(m.windows, Slot::TopHalf),
    },
    Spec {
        id: "window.bottom",
        title: "Bottom Half",
        keywords: &["bottom", "lower", "half", "snap", "window"],
        icon: Some("▼"),
        destructive: false,
        needs: NOTHING,
        run: |m| place_window(m.windows, Slot::BottomHalf),
    },
    Spec {
        id: "window.topleft",
        title: "Top Left Quarter",
        keywords: &["top left", "quarter", "corner", "snap", "window"],
        icon: Some("◰"),
        destructive: false,
        needs: NOTHING,
        run: |m| place_window(m.windows, Slot::TopLeftQuarter),
    },
    Spec {
        id: "window.topright",
        title: "Top Right Quarter",
        keywords: &["top right", "quarter", "corner", "snap", "window"],
        icon: Some("◳"),
        destructive: false,
        needs: NOTHING,
        run: |m| place_window(m.windows, Slot::TopRightQuarter),
    },
    Spec {
        id: "window.bottomleft",
        title: "Bottom Left Quarter",
        keywords: &["bottom left", "quarter", "corner", "snap", "window"],
        icon: Some("◱"),
        destructive: false,
        needs: NOTHING,
        run: |m| place_window(m.windows, Slot::BottomLeftQuarter),
    },
    Spec {
        id: "window.bottomright",
        title: "Bottom Right Quarter",
        keywords: &["bottom right", "quarter", "corner", "snap", "window"],
        icon: Some("◲"),
        destructive: false,
        needs: NOTHING,
        run: |m| place_window(m.windows, Slot::BottomRightQuarter),
    },
    Spec {
        id: "window.maximise",
        title: "Maximise",
        keywords: &["maximise", "maximize", "full", "fill", "zoom", "window"],
        icon: Some("⛶"),
        destructive: false,
        needs: NOTHING,
        run: |m| place_window(m.windows, Slot::Maximise),
    },
    Spec {
        id: "window.almostmaximise",
        title: "Almost Maximise",
        keywords: &["almost", "nearly", "maximise", "maximize", "big", "window"],
        icon: Some("▣"),
        destructive: false,
        needs: NOTHING,
        run: |m| place_window(m.windows, Slot::AlmostMaximise),
    },
    Spec {
        id: "window.centre",
        title: "Centre",
        keywords: &["centre", "center", "middle", "window"],
        icon: Some("⊹"),
        destructive: false,
        needs: NOTHING,
        run: |m| place_window(m.windows, Slot::Centre),
    },
    Spec {
        id: "window.nextdisplay",
        title: "Move to Next Display",
        keywords: &["next", "display", "monitor", "screen", "move", "throw"],
        icon: Some("🖧"),
        destructive: false,
        needs: NOTHING,
        run: |m| move_to_next_display(m.windows),
    },
];

// ─── The verbs' bodies ───────────────────────────────────────────────────────

fn toast(message: impl Into<String>) -> Result<ActionResult> {
    Ok(ActionResult::Toast {
        message: message.into(),
        variant: ToastVariant::Info,
    })
}

/// A platform failure as something the panel can show.
///
/// Only one case is rewritten. `PlatformError::AccessibilityDenied` renders as "accessibility
/// permission not granted", which is true and useless: it names no pane, no switch and no
/// next step. See [`ACCESSIBILITY_HINT`].
fn platform_error(err: PlatformError) -> ActionError {
    match err {
        PlatformError::AccessibilityDenied => ActionError::Failed(ACCESSIBILITY_HINT.to_owned()),
        other => ActionError::Failed(other.to_string()),
    }
}

/// Move the volume by `delta`, and say where it landed.
///
/// Raising the volume also unmutes. A muted Mac whose volume goes from 40% to 46% in silence
/// is the thing people report as "volume up doesn't work" — the slider moved and nothing
/// came out. Lowering does *not* mute at zero, because a user turning the volume down has
/// not asked for the mute indicator to appear in their menu bar.
fn adjust_volume(controls: &dyn SystemControls, delta: f64) -> Result<ActionResult> {
    let current = controls.output_volume().ok_or_else(|| {
        ActionError::Failed(
            "macOS reported no output volume, so there is nothing to change — is anything \
             connected?"
                .into(),
        )
    })?;

    let next = (current + delta).clamp(0.0, 1.0);
    controls.set_output_volume(next).map_err(platform_error)?;

    if delta > 0.0 && controls.is_muted() == Some(true) {
        controls.set_muted(false).map_err(platform_error)?;
    }

    toast(format!("Volume {}%", (next * 100.0).round() as i64))
}

/// Put the focused window in `slot`.
fn place_window(windows: &dyn Windows, slot: Slot) -> Result<ActionResult> {
    let snapshot = windows.focused().map_err(platform_error)?;
    let want = place_slot(slot, snapshot.frame, snapshot.screen);
    settle(windows, want, snapshot.screen)
}

/// Throw the focused window at the next display.
fn move_to_next_display(windows: &dyn Windows) -> Result<ActionResult> {
    let snapshot = windows.focused().map_err(platform_error)?;

    let Some((screen, want)) = next_display(snapshot.frame, snapshot.screen, &snapshot.screens)
    else {
        // Said out loud rather than treated as a no-op. "Move to Next Display" on a laptop
        // with the lid open and nothing plugged in is a reasonable thing to try, and
        // nothing happening looks like a broken verb.
        return Err(ActionError::Failed(
            "there is only one display, so there is nowhere to move this window.".into(),
        ));
    };
    settle(windows, want, screen)
}

/// Place a window, then check what actually happened and correct it.
///
/// The second placement is the point. An application may refuse the size it was given —
/// Calculator has a minimum width, a terminal quantises to whole character cells — and a
/// window that came back *wider* than the right half it asked for now hangs off the edge of
/// the display, which is the one thing `geometry` exists to prevent. So the achieved size is
/// re-fitted through [`fit_actual`] and, only if that moves the origin, written again.
fn settle(windows: &dyn Windows, want: Rect, screen: Rect) -> Result<ActionResult> {
    let got = windows.place(want).map_err(platform_error)?;
    let corrected = fit_actual(want, (got.width, got.height), screen);

    if (corrected.x - got.x).abs() > SNAP_TOLERANCE || (corrected.y - got.y).abs() > SNAP_TOLERANCE
    {
        windows.place(corrected).map_err(platform_error)?;
    }

    // No toast. The user is looking at the window that just moved, and a toast per keystroke
    // on a verb people press all day is noise — `Close` gets the panel out of the way so
    // they can see the result, which is the same choice `app.reveal` makes.
    Ok(ActionResult::Close)
}

// ─── Geometry ────────────────────────────────────────────────────────────────

/// Where a window verb puts a window, as a region of the screen's visible frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    LeftHalf,
    RightHalf,
    TopHalf,
    BottomHalf,
    TopLeftQuarter,
    TopRightQuarter,
    BottomLeftQuarter,
    BottomRightQuarter,
    Maximise,
    AlmostMaximise,
    /// The window's current size, in the middle of the screen.
    Centre,
}

/// The fractions a repeated press walks through: a half, then two thirds, then a third.
///
/// A half first because that is what one press of "Left Half" has to mean. Two thirds second
/// because the common arrangement is a wide editor beside a narrow terminal, and a third
/// last because it is the other side of that same pair.
pub const CYCLE: &[f64] = &[0.5, 2.0 / 3.0, 1.0 / 3.0];

/// How far a window may be from a computed frame and still count as being in it.
///
/// Not zero, because the round trip through the Accessibility API is lossy: applications
/// round to whole points, some snap to a grid, and a comparison of `f64`s that came back
/// from another process would never match. Two points is below anything a person can see and
/// far below the gap between a half and two thirds.
pub const SNAP_TOLERANCE: f64 = 2.0;

/// How much of each edge *Almost Maximise* leaves alone.
///
/// Five per cent a side, so 90% of the visible frame. Enough to see the desktop and grab a
/// window behind, which is the entire reason to prefer it to *Maximise*.
pub const ALMOST_INSET: f64 = 0.05;

/// The frame `slot` names, at `fraction` of the screen, clamped onto it.
///
/// `window` is read only by [`Slot::Centre`], which keeps the window's size.
///
/// Everything returned goes through [`clamp_into`], so a frame is never off screen and a
/// window larger than the visible area is shrunk rather than pushed under the Dock.
pub fn slot_frame(slot: Slot, fraction: f64, window: Rect, screen: Rect) -> Rect {
    let (w, h) = (screen.width, screen.height);

    let frame = match slot {
        Slot::LeftHalf => Rect::new(screen.x, screen.y, w * fraction, h),
        Slot::RightHalf => {
            let width = w * fraction;
            Rect::new(screen.right() - width, screen.y, width, h)
        }
        Slot::TopHalf => Rect::new(screen.x, screen.y, w, h * fraction),
        Slot::BottomHalf => {
            let height = h * fraction;
            Rect::new(screen.x, screen.bottom() - height, w, height)
        }
        // The quarters do not cycle, so they ignore `fraction` — a quarter that could
        // become two thirds of a quarter is not a shape anyone asked for.
        Slot::TopLeftQuarter => Rect::new(screen.x, screen.y, w / 2.0, h / 2.0),
        Slot::TopRightQuarter => Rect::new(screen.x + w / 2.0, screen.y, w / 2.0, h / 2.0),
        Slot::BottomLeftQuarter => Rect::new(screen.x, screen.y + h / 2.0, w / 2.0, h / 2.0),
        Slot::BottomRightQuarter => {
            Rect::new(screen.x + w / 2.0, screen.y + h / 2.0, w / 2.0, h / 2.0)
        }
        Slot::Maximise => screen,
        Slot::AlmostMaximise => Rect::new(
            screen.x + w * ALMOST_INSET,
            screen.y + h * ALMOST_INSET,
            w * (1.0 - 2.0 * ALMOST_INSET),
            h * (1.0 - 2.0 * ALMOST_INSET),
        ),
        // Truly centred, unlike `geometry::centred`, which puts a *panel* a third of the
        // way down because its list grows downward. A window the user is centring wants to
        // be in the middle.
        Slot::Centre => Rect::new(
            screen.x + (w - window.width) / 2.0,
            screen.y + (h - window.height) / 2.0,
            window.width,
            window.height,
        ),
    };

    clamp_into(frame, screen)
}

/// Whether pressing this slot's verb again narrows the window.
///
/// Only the halves. A quarter is already a corner and *Maximise* has nowhere to go.
pub fn is_cyclable(slot: Slot) -> bool {
    matches!(
        slot,
        Slot::LeftHalf | Slot::RightHalf | Slot::TopHalf | Slot::BottomHalf
    )
}

/// The fraction the *next* press of `slot` should use.
///
/// Derived from where the window is now, and deliberately not from a counter. A counter would
/// be wrong the moment the user dragged the window, resized it, or ran a different verb in
/// between — all of which happen constantly — and it would also make two windows share one
/// cycle position. The window's own frame is the state.
pub fn next_fraction(slot: Slot, window: Rect, screen: Rect) -> f64 {
    if !is_cyclable(slot) {
        return CYCLE[0];
    }
    match CYCLE
        .iter()
        .position(|fraction| same_frame(slot_frame(slot, *fraction, window, screen), window))
    {
        Some(index) => CYCLE[(index + 1) % CYCLE.len()],
        // Not currently in the cycle at all — the window is wherever the user left it — so
        // the first press means a half.
        None => CYCLE[0],
    }
}

/// Where `slot`'s verb should put a window that is currently at `window`.
pub fn place_slot(slot: Slot, window: Rect, screen: Rect) -> Rect {
    slot_frame(slot, next_fraction(slot, window, screen), window, screen)
}

/// The frame to use once the application has had its say about the size.
///
/// `actual` is what the window really became. Keeping the requested origin and re-clamping is
/// what turns "Calculator refused to be 756 points wide" into "Calculator is 900 points wide
/// and still fully on screen", rather than a window hanging over the right edge of the
/// display.
pub fn fit_actual(requested: Rect, actual: (f64, f64), screen: Rect) -> Rect {
    clamp_into(
        Rect::new(requested.x, requested.y, actual.0, actual.1),
        screen,
    )
}

/// The next display around, and where the window should land on it.
///
/// `None` when there is only one display — the caller says so rather than doing nothing.
///
/// The window keeps its *proportions*, not its size: a window filling half of a 1512-point
/// laptop screen should fill half of the 2560-point monitor it is thrown at, and a window
/// moved by its absolute coordinates would end up a small rectangle in the corner.
pub fn next_display(window: Rect, from: Rect, screens: &[Rect]) -> Option<(Rect, Rect)> {
    if screens.len() < 2 {
        return None;
    }
    // `unwrap_or(0)` rather than a failure: the snapshot's screen list and its current
    // screen are read in one pass, but a display can be unplugged between them.
    let index = screens
        .iter()
        .position(|screen| *screen == from)
        .unwrap_or(0);
    let to = screens[(index + 1) % screens.len()];
    Some((to, proportionally(window, from, to)))
}

/// `window`'s position and size within `from`, applied to `to`.
fn proportionally(window: Rect, from: Rect, to: Rect) -> Rect {
    if from.width <= 0.0 || from.height <= 0.0 {
        // A zero-sized source has no proportions, and dividing by it would produce a frame
        // of `NaN` that every comparison downstream silently answers `false` about.
        // `visibleFrame` has been observed zero-sized during display reconfiguration.
        return clamp_into(
            Rect::new(
                to.x + (to.width - window.width) / 2.0,
                to.y + (to.height - window.height) / 2.0,
                window.width,
                window.height,
            ),
            to,
        );
    }

    clamp_into(
        Rect::new(
            to.x + (window.x - from.x) / from.width * to.width,
            to.y + (window.y - from.y) / from.height * to.height,
            window.width / from.width * to.width,
            window.height / from.height * to.height,
        ),
        to,
    )
}

/// Whether two frames are the same to within [`SNAP_TOLERANCE`].
fn same_frame(a: Rect, b: Rect) -> bool {
    (a.x - b.x).abs() <= SNAP_TOLERANCE
        && (a.y - b.y).abs() <= SNAP_TOLERANCE
        && (a.width - b.width).abs() <= SNAP_TOLERANCE
        && (a.height - b.height).abs() <= SNAP_TOLERANCE
}

// ─── Fakes ───────────────────────────────────────────────────────────────────

#[cfg(test)]
pub(crate) mod fake {
    //! Recording stand-ins for the two platform traits.
    //!
    //! In this module rather than in `platform::fake` alongside `FakeBundles`, because that
    //! file belongs to another stream this week. Moving them there is the right end state and
    //! costs nothing but a `use`.
    //!
    //! Recording, not merely answering: five of these verbs are destructive, and the property
    //! worth asserting about *Empty Trash* is not what it returned but **which calls it made**
    //! — a fake that answered `Ok(())` could not tell a refused verb from a performed one.

    use super::*;
    use crate::platform::{Appearance, Result as PlatformResult, WindowSnapshot};
    use std::sync::Mutex;

    /// Something a verb asked the machine to do.
    #[derive(Debug, Clone, PartialEq)]
    pub enum Call {
        LockScreen,
        SleepSystem,
        SleepDisplays,
        Restart,
        ShutDown,
        LogOut,
        SetAppearance(Appearance),
        ToggleDoNotDisturb,
        SetDesktopIcons(bool),
        SetVolume(f64),
        SetMuted(bool),
        EmptyTrash,
        EjectAll,
        SetBluetooth(bool),
        ScreenshotRegion,
    }

    pub struct FakeSystem {
        calls: Mutex<Vec<Call>>,
        appearance: Mutex<Option<Appearance>>,
        desktop_icons: Mutex<Option<bool>>,
        volume: Mutex<Option<f64>>,
        muted: Mutex<Option<bool>>,
        bluetooth: Mutex<Option<bool>>,
        trash_items: Mutex<usize>,
        ejectable: Mutex<Vec<String>>,
        fails_with: Mutex<Option<String>>,
    }

    impl FakeSystem {
        /// A Mac that answers every reader and accepts every write.
        pub fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                appearance: Mutex::new(Some(Appearance::Light)),
                desktop_icons: Mutex::new(Some(true)),
                volume: Mutex::new(Some(0.5)),
                muted: Mutex::new(Some(false)),
                bluetooth: Mutex::new(Some(true)),
                trash_items: Mutex::new(0),
                ejectable: Mutex::new(Vec::new()),
                fails_with: Mutex::new(None),
            }
        }

        /// A Mac that will not say what state it is in — no audio device, a Finder that did
        /// not answer. Every toggle has to refuse rather than guess.
        pub fn silent() -> Self {
            let fake = Self::new();
            *fake.appearance.lock().unwrap() = None;
            *fake.desktop_icons.lock().unwrap() = None;
            *fake.volume.lock().unwrap() = None;
            *fake.muted.lock().unwrap() = None;
            *fake.bluetooth.lock().unwrap() = None;
            fake
        }

        /// A Mac where every setter fails — a read-only Trash, a refused Apple event.
        pub fn failing(reason: &str) -> Self {
            let fake = Self::new();
            *fake.fails_with.lock().unwrap() = Some(reason.to_owned());
            fake
        }

        pub fn muted_already() -> Self {
            let fake = Self::new();
            *fake.muted.lock().unwrap() = Some(true);
            fake
        }

        pub fn in_dark_mode() -> Self {
            let fake = Self::new();
            *fake.appearance.lock().unwrap() = Some(Appearance::Dark);
            fake
        }

        pub fn with_volume(level: f64) -> Self {
            let fake = Self::new();
            *fake.volume.lock().unwrap() = Some(level);
            fake
        }

        pub fn with_trash(items: usize) -> Self {
            let fake = Self::new();
            *fake.trash_items.lock().unwrap() = items;
            fake
        }

        pub fn with_volumes(names: &[&str]) -> Self {
            let fake = Self::new();
            *fake.ejectable.lock().unwrap() = names.iter().map(|name| (*name).to_owned()).collect();
            fake
        }

        pub fn calls(&self) -> Vec<Call> {
            self.calls.lock().unwrap().clone()
        }

        pub fn volume(&self) -> Option<f64> {
            *self.volume.lock().unwrap()
        }

        pub fn is_muted_now(&self) -> Option<bool> {
            *self.muted.lock().unwrap()
        }

        fn record(&self, call: Call) -> PlatformResult<()> {
            // Refused *before* recording, so a failed write never looks like a performed
            // one — the same order `FakeBundles::trash` uses.
            if let Some(reason) = self.fails_with.lock().unwrap().clone() {
                return Err(PlatformError::Failed(reason));
            }
            self.calls.lock().unwrap().push(call);
            Ok(())
        }
    }

    impl SystemControls for FakeSystem {
        fn lock_screen(&self) -> PlatformResult<()> {
            self.record(Call::LockScreen)
        }

        fn sleep_system(&self) -> PlatformResult<()> {
            self.record(Call::SleepSystem)
        }

        fn sleep_displays(&self) -> PlatformResult<()> {
            self.record(Call::SleepDisplays)
        }

        fn restart(&self) -> PlatformResult<()> {
            self.record(Call::Restart)
        }

        fn shut_down(&self) -> PlatformResult<()> {
            self.record(Call::ShutDown)
        }

        fn log_out(&self) -> PlatformResult<()> {
            self.record(Call::LogOut)
        }

        fn appearance(&self) -> Option<Appearance> {
            *self.appearance.lock().unwrap()
        }

        fn set_appearance(&self, appearance: Appearance) -> PlatformResult<()> {
            self.record(Call::SetAppearance(appearance))?;
            *self.appearance.lock().unwrap() = Some(appearance);
            Ok(())
        }

        fn toggle_do_not_disturb(&self) -> PlatformResult<()> {
            self.record(Call::ToggleDoNotDisturb)
        }

        fn desktop_icons_visible(&self) -> Option<bool> {
            *self.desktop_icons.lock().unwrap()
        }

        fn set_desktop_icons_visible(&self, visible: bool) -> PlatformResult<()> {
            self.record(Call::SetDesktopIcons(visible))?;
            *self.desktop_icons.lock().unwrap() = Some(visible);
            Ok(())
        }

        fn output_volume(&self) -> Option<f64> {
            *self.volume.lock().unwrap()
        }

        fn set_output_volume(&self, level: f64) -> PlatformResult<()> {
            self.record(Call::SetVolume(level))?;
            *self.volume.lock().unwrap() = Some(level);
            Ok(())
        }

        fn is_muted(&self) -> Option<bool> {
            *self.muted.lock().unwrap()
        }

        fn set_muted(&self, muted: bool) -> PlatformResult<()> {
            self.record(Call::SetMuted(muted))?;
            *self.muted.lock().unwrap() = Some(muted);
            Ok(())
        }

        fn empty_trash(&self) -> PlatformResult<usize> {
            self.record(Call::EmptyTrash)?;
            let mut items = self.trash_items.lock().unwrap();
            let removed = *items;
            *items = 0;
            Ok(removed)
        }

        fn eject_all_disks(&self) -> PlatformResult<Vec<String>> {
            self.record(Call::EjectAll)?;
            Ok(std::mem::take(&mut *self.ejectable.lock().unwrap()))
        }

        fn bluetooth_power(&self) -> Option<bool> {
            *self.bluetooth.lock().unwrap()
        }

        fn set_bluetooth_power(&self, on: bool) -> PlatformResult<()> {
            self.record(Call::SetBluetooth(on))?;
            *self.bluetooth.lock().unwrap() = Some(on);
            Ok(())
        }

        fn screenshot_region(&self) -> PlatformResult<()> {
            self.record(Call::ScreenshotRegion)
        }
    }

    /// A desk with one or more displays and one window on it.
    pub struct FakeWindows {
        snapshot: Mutex<WindowSnapshot>,
        placements: Mutex<Vec<Rect>>,
        /// The smallest the application will allow. Modelling this is the only way to test
        /// the second half of `settle`.
        min_size: (f64, f64),
        permitted: bool,
    }

    impl FakeWindows {
        /// One display, with `window` on it.
        pub fn on(screen: Rect, window: Rect) -> Self {
            Self::across(&[screen], window)
        }

        /// Several displays, with `window` on the first.
        pub fn across(screens: &[Rect], window: Rect) -> Self {
            Self {
                snapshot: Mutex::new(WindowSnapshot {
                    frame: window,
                    screen: screens[0],
                    screens: screens.to_vec(),
                    app: Some("TextEdit".to_owned()),
                }),
                placements: Mutex::new(Vec::new()),
                min_size: (0.0, 0.0),
                permitted: true,
            }
        }

        /// An application that will not shrink past this size — Calculator, a terminal.
        pub fn refusing_to_shrink_below(mut self, width: f64, height: f64) -> Self {
            self.min_size = (width, height);
            self
        }

        /// A Mac where Accessibility has not been granted.
        pub fn denied(screen: Rect, window: Rect) -> Self {
            let mut fake = Self::on(screen, window);
            fake.permitted = false;
            fake
        }

        pub fn placements(&self) -> Vec<Rect> {
            self.placements.lock().unwrap().clone()
        }
    }

    impl Windows for FakeWindows {
        fn is_permitted(&self) -> bool {
            self.permitted
        }

        fn focused(&self) -> PlatformResult<WindowSnapshot> {
            if !self.permitted {
                return Err(PlatformError::AccessibilityDenied);
            }
            Ok(self.snapshot.lock().unwrap().clone())
        }

        fn place(&self, frame: Rect) -> PlatformResult<Rect> {
            if !self.permitted {
                return Err(PlatformError::AccessibilityDenied);
            }
            self.placements.lock().unwrap().push(frame);

            // What the application actually granted: the position always, the size only
            // down to its own minimum.
            let got = Rect::new(
                frame.x,
                frame.y,
                frame.width.max(self.min_size.0),
                frame.height.max(self.min_size.1),
            );
            self.snapshot.lock().unwrap().frame = got;
            Ok(got)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{Call, FakeSystem, FakeWindows};
    use super::*;
    use crate::actions::{is_candidate, Registry};
    use crate::contracts::ClipKind;
    use crate::platform::Appearance;

    /// This machine: a 14" MacBook Pro, menu bar and Dock removed. The same fixture
    /// `geometry`'s tests use, so a frame can be compared across both files.
    fn laptop() -> Rect {
        Rect::new(0.0, 38.0, 1512.0, 906.0)
    }

    /// A monitor above the laptop, which is where a negative y comes from.
    fn above() -> Rect {
        Rect::new(0.0, -1415.0, 2560.0, 1415.0)
    }

    fn window() -> Rect {
        Rect::new(300.0, 200.0, 800.0, 600.0)
    }

    fn registry(controls: Arc<FakeSystem>, windows: Arc<FakeWindows>) -> Registry {
        let mut registry = Registry::new();
        for verb in all(controls, windows) {
            registry
                .register(verb)
                .expect("system verbs register cleanly");
        }
        registry
    }

    /// A context that grants what the seven spawning verbs declare.
    fn granted() -> ActionContext {
        ActionContext::global().with_grants(grants())
    }

    // ── Slots ────────────────────────────────────────────────────────────

    #[test]
    fn the_left_half_starts_below_the_menu_bar_and_stops_above_the_dock() {
        // The insets are the whole reason the visible frame is what gets passed in. A
        // maximise against `frame` rather than `visibleFrame` is how the panel ended up
        // "hidden behind the mac notch" one layer down; a window has the same two edges to
        // respect, plus the Dock.
        let placed = place_slot(Slot::LeftHalf, window(), laptop());

        assert_eq!(placed.x, 0.0);
        assert_eq!(placed.y, 38.0, "it started at the top of the display");
        assert_eq!(placed.bottom(), 944.0, "it ran under the Dock");
        assert_eq!(placed.width, 756.0);
    }

    #[test]
    fn the_bottom_half_sits_on_the_dock_edge_rather_than_the_screen_edge() {
        let placed = place_slot(Slot::BottomHalf, window(), laptop());

        assert_eq!(placed.bottom(), laptop().bottom());
        assert_eq!(placed.y, 38.0 + 453.0);
        assert!(placed.is_inside(&laptop()));
    }

    #[test]
    fn maximise_is_the_visible_frame_and_not_the_whole_display() {
        let placed = place_slot(Slot::Maximise, window(), laptop());
        assert_eq!(placed, laptop());
    }

    #[test]
    fn almost_maximise_leaves_a_margin_on_every_side() {
        // The point of the verb: something to click behind. A version that returned the
        // full frame would pass a naive "is it big?" test and be useless.
        let placed = place_slot(Slot::AlmostMaximise, window(), laptop());

        assert!(placed.x > laptop().x);
        assert!(placed.y > laptop().y);
        assert!(placed.right() < laptop().right());
        assert!(placed.bottom() < laptop().bottom());
        assert!(placed.is_inside(&laptop()));
    }

    #[test]
    fn centring_keeps_the_windows_own_size() {
        // And puts it in the middle, unlike `geometry::centred`, which is the *panel*'s
        // one-third-down rule. Reusing that function here would have silently placed every
        // centred window high.
        let placed = place_slot(Slot::Centre, window(), laptop());

        assert_eq!((placed.width, placed.height), (800.0, 600.0));
        assert_eq!(placed.x, (1512.0 - 800.0) / 2.0);
        assert_eq!(placed.y, 38.0 + (906.0 - 600.0) / 2.0);
    }

    #[test]
    fn the_four_quarters_tile_the_visible_frame_exactly() {
        // A gap or an overlap here is invisible in a screenshot and infuriating in use.
        let quarters = [
            place_slot(Slot::TopLeftQuarter, window(), laptop()),
            place_slot(Slot::TopRightQuarter, window(), laptop()),
            place_slot(Slot::BottomLeftQuarter, window(), laptop()),
            place_slot(Slot::BottomRightQuarter, window(), laptop()),
        ];

        for quarter in quarters {
            assert_eq!(quarter.width, 756.0);
            assert_eq!(quarter.height, 453.0);
            assert!(quarter.is_inside(&laptop()));
        }
        assert_eq!(quarters[0].right(), quarters[1].x);
        assert_eq!(quarters[0].bottom(), quarters[2].y);
        assert_eq!(quarters[3].right(), laptop().right());
        assert_eq!(quarters[3].bottom(), laptop().bottom());
    }

    #[test]
    fn no_slot_on_any_screen_can_put_a_window_off_it() {
        // The requirement, over every slot and every screen shape at once: "the window
        // should never have any part that is not visible or that is outside of the screen
        // bounds itself. this is very important."
        let slots = [
            Slot::LeftHalf,
            Slot::RightHalf,
            Slot::TopHalf,
            Slot::BottomHalf,
            Slot::TopLeftQuarter,
            Slot::TopRightQuarter,
            Slot::BottomLeftQuarter,
            Slot::BottomRightQuarter,
            Slot::Maximise,
            Slot::AlmostMaximise,
            Slot::Centre,
        ];
        let screens = [laptop(), above(), Rect::new(1512.0, 25.0, 2560.0, 1415.0)];
        // Including a window larger than the laptop display, which is the case a clamp on
        // position alone cannot fix.
        let windows = [
            window(),
            Rect::new(0.0, 0.0, 4000.0, 3000.0),
            Rect::new(-500.0, -500.0, 200.0, 100.0),
        ];

        for screen in screens {
            for win in windows {
                for slot in slots {
                    for fraction in CYCLE {
                        let placed = slot_frame(slot, *fraction, win, screen);
                        assert!(
                            placed.is_inside(&screen),
                            "{slot:?} at {fraction} put {placed:?} outside {screen:?}"
                        );
                    }
                }
            }
        }
    }

    // ── Cycling ──────────────────────────────────────────────────────────

    #[test]
    fn pressing_left_half_again_narrows_to_two_thirds_then_a_third_then_back_to_a_half() {
        // The state is the window, not a counter — see `next_fraction`. So this walks the
        // cycle by feeding each result back in, which is exactly what a user pressing the
        // same chord four times does.
        let mut current = window();
        let widths: Vec<f64> = (0..4)
            .map(|_| {
                current = place_slot(Slot::LeftHalf, current, laptop());
                current.width
            })
            .collect();

        assert_eq!(widths[0], 1512.0 * 0.5);
        assert_eq!(widths[1], 1512.0 * 2.0 / 3.0);
        assert_eq!(widths[2], 1512.0 / 3.0);
        assert_eq!(widths[3], 1512.0 * 0.5, "the cycle should wrap");
    }

    #[test]
    fn a_window_the_user_has_dragged_starts_the_cycle_over() {
        // The failure a counter would produce: run Left Half, drag the window somewhere,
        // run Left Half again, and get two thirds instead of the half you asked for.
        let dragged = Rect::new(417.0, 233.0, 611.0, 400.0);
        assert_eq!(next_fraction(Slot::LeftHalf, dragged, laptop()), CYCLE[0]);
    }

    #[test]
    fn a_window_a_point_or_two_off_a_half_still_counts_as_being_in_the_half() {
        // The round trip through the Accessibility API is lossy: applications round to
        // whole points. Without the tolerance the cycle would never advance, because the
        // frame that came back never exactly equals the frame that was asked for.
        let half = place_slot(Slot::LeftHalf, window(), laptop());
        let rounded = Rect::new(half.x + 1.0, half.y - 1.0, half.width + 1.0, half.height);

        assert_eq!(next_fraction(Slot::LeftHalf, rounded, laptop()), CYCLE[1]);
    }

    #[test]
    fn a_quarter_never_cycles_however_many_times_it_is_pressed() {
        let mut current = window();
        for _ in 0..3 {
            current = place_slot(Slot::TopLeftQuarter, current, laptop());
            assert_eq!(current.width, 756.0);
            assert_eq!(current.height, 453.0);
        }
        assert!(!is_cyclable(Slot::Maximise));
        assert!(!is_cyclable(Slot::Centre));
    }

    // ── Windows that will not do as they are told ────────────────────────

    #[test]
    fn a_window_that_refuses_to_shrink_is_pulled_back_on_screen_instead_of_hanging_off_it() {
        // Calculator has a minimum width; a terminal quantises to character cells. Asked
        // for the right half of a laptop display, such a window comes back wider than the
        // half and its right edge is now off the display.
        let want = place_slot(Slot::RightHalf, window(), laptop());
        let fitted = fit_actual(want, (900.0, 906.0), laptop());

        assert_eq!(fitted.width, 900.0, "the app's size is respected");
        assert_eq!(fitted.right(), laptop().right());
        assert!(fitted.is_inside(&laptop()));
        assert!(fitted.x < want.x, "it had to slide left to fit");
    }

    #[test]
    fn a_window_bigger_than_the_screen_is_shrunk_rather_than_left_over_the_edge() {
        // `clamp_into` shrinks as well as slides, which is why nothing here writes a second
        // clamp. Reproduced at this layer because a window verb is the one place a frame
        // larger than the display is *routine* — an app with a 2000-point minimum width on
        // a 1512-point laptop.
        let fitted = fit_actual(laptop(), (2000.0, 1200.0), laptop());

        assert_eq!(fitted, laptop());
        assert!(fitted.is_inside(&laptop()));
    }

    // ── Displays ─────────────────────────────────────────────────────────

    #[test]
    fn a_display_above_the_primary_has_a_negative_origin_and_still_gets_correct_halves() {
        // The Accessibility API's space puts a monitor above the laptop at a negative y. A
        // `max(0.0)` anywhere in this path would drag every window on that display down
        // onto the laptop, which is the multi-display bug `geometry` records for the panel.
        let placed = place_slot(
            Slot::LeftHalf,
            Rect::new(0.0, -1000.0, 400.0, 300.0),
            above(),
        );

        assert_eq!(placed.y, -1415.0);
        assert_eq!(placed.width, 1280.0);
        assert!(placed.is_inside(&above()));
    }

    #[test]
    fn the_next_display_keeps_the_windows_proportions_rather_than_its_coordinates() {
        // Half of a 1512-point laptop should become half of a 2560-point monitor. Moving by
        // absolute coordinates would leave a small rectangle in the corner of the big
        // display.
        let half = place_slot(Slot::LeftHalf, window(), laptop());
        let screens = vec![laptop(), above()];

        let (screen, placed) = next_display(half, laptop(), &screens).expect("two displays");

        assert_eq!(screen, above());
        assert_eq!(placed.width, 1280.0, "still half the display's width");
        assert_eq!(placed.x, above().x);
        assert!(placed.is_inside(&above()));
    }

    #[test]
    fn the_next_display_wraps_around_to_the_first() {
        let screens = vec![laptop(), above()];
        let (screen, _) = next_display(window(), above(), &screens).expect("two displays");
        assert_eq!(screen, laptop());
    }

    #[test]
    fn one_display_has_no_next_one() {
        // The caller turns this into a sentence rather than a no-op.
        assert!(next_display(window(), laptop(), &[laptop()]).is_none());
        assert!(next_display(window(), laptop(), &[]).is_none());
    }

    #[test]
    fn a_zero_sized_screen_does_not_produce_a_frame_full_of_not_a_number() {
        // `visibleFrame` has been observed zero-sized during display reconfiguration — a
        // monitor waking, a resolution change. A NaN frame is worse than a wrong one: every
        // comparison against it answers `false`, so the clamp silently passes it through
        // and the window vanishes.
        let degenerate = Rect::new(0.0, 0.0, 0.0, 0.0);
        let (_, placed) =
            next_display(window(), degenerate, &[degenerate, laptop()]).expect("two displays");

        assert!(placed.x.is_finite() && placed.y.is_finite());
        assert!(placed.width.is_finite() && placed.height.is_finite());
        assert!(placed.is_inside(&laptop()) || placed.is_inside(&degenerate));
    }

    // ── Declarations ─────────────────────────────────────────────────────

    #[test]
    fn empty_trash_names_its_irreversible_consequence_in_the_confirmation_title() {
        // The panel confirms with the action title, so the relationship matters: this exact
        // unrecoverable action must both opt into confirmation and tell the user why before the
        // second press. A title-only snapshot can pass while the destructive flag is broken.
        let actions = verbs();
        let empty = actions.iter().find(|verb| verb.id() == "system.emptytrash").unwrap();
        assert!(empty.destructive(), "Empty Trash would run on one press");
        assert!(empty.title().starts_with("Empty Trash"), "the action stopped naming what it does");
        assert!(
            empty.title().contains("cannot be undone"),
            "the confirmation title does not say the action is irreversible: {}",
            empty.title()
        );
    }

    #[test]
    fn exactly_five_system_verbs_are_destructive() {
        // The panel's two-press confirmation is keyed off this flag, so a wrong value is a
        // real defect in either direction: `true` on a harmless verb trains people to click
        // through the prompt, `false` on *Shut Down* puts an unsaved-document loss one
        // mistaken `↵` away in a list the user is typing to filter.
        let destructive: Vec<String> = verbs()
            .iter()
            .filter(|verb| verb.destructive())
            .map(|verb| verb.id().to_owned())
            .collect();

        assert_eq!(
            destructive,
            [
                "system.emptytrash",
                "system.eject",
                "system.restart",
                "system.shutdown",
                "system.logout",
            ]
        );
    }

    #[test]
    fn no_window_verb_is_destructive() {
        // Moving a window takes nothing away, and a confirmation on a verb people press all
        // day is the fastest way to teach them to ignore confirmations.
        for verb in verbs() {
            if verb.id().starts_with("window.") {
                assert!(!verb.destructive(), "{} asks for a confirmation", verb.id());
            }
        }
    }

    #[test]
    fn only_the_verbs_that_spawn_a_process_declare_the_shell_permission() {
        // The honest-declaration rule: `apps::AppAction` declares `Shell` because it runs
        // `/usr/bin/open`, and these seven declare it because they run `osascript`,
        // `screencapture` or `shortcuts`. A verb that appeared here without spawning would
        // be asking for a capability it does not use; one that spawned without appearing
        // here would be using one it never declared.
        let declaring: Vec<String> = verbs()
            .iter()
            .filter(|verb| verb.needs().contains(&Permission::Shell))
            .map(|verb| verb.id().to_owned())
            .collect();

        assert_eq!(
            declaring,
            [
                "system.sleep",
                "system.appearance",
                "system.dnd",
                "system.restart",
                "system.shutdown",
                "system.logout",
                "system.screenshot",
            ]
        );
    }

    #[test]
    fn no_verb_declares_a_permission_beyond_shell() {
        // `Fs` and `Net` cannot be honest here — `needs` returns a `&'static [Permission]`
        // and an `Fs` grant would have to name a path — and nothing in this file touches the
        // network. So `Shell` is the only permission this namespace may ever want.
        for verb in verbs() {
            for permission in verb.needs() {
                assert_eq!(permission, &Permission::Shell, "{}", verb.id());
            }
        }
    }

    #[test]
    fn a_spawning_verb_is_refused_rather_than_run_when_shell_is_not_granted() {
        // What `Grants::none()` — which is what `resolve` hands a registry action — does to
        // these seven today. It is a visible refusal naming the permission, not a silent
        // no-op, and `grants()` is what makes it run.
        let controls = Arc::new(FakeSystem::new());
        let registry = registry(
            controls.clone(),
            Arc::new(FakeWindows::on(laptop(), window())),
        );

        let err = block_on(registry.run("system.restart", &ActionContext::global()))
            .expect_err("an ungranted verb must refuse");

        assert!(
            matches!(err, ActionError::PermissionDenied { ref needed, .. } if needed == "shell"),
            "{err}"
        );
        assert!(controls.calls().is_empty(), "it restarted anyway");

        // …and the same verb runs once the grant is there.
        assert!(block_on(registry.run("system.restart", &granted())).is_ok());
        assert_eq!(controls.calls(), vec![Call::Restart]);
    }

    #[test]
    fn every_verb_is_global_and_named_in_its_own_namespace() {
        for verb in verbs() {
            assert_eq!(verb.kind(), ActionKind::Global, "{}", verb.id());
            assert!(
                verb.id().starts_with("system.") || verb.id().starts_with("window."),
                "{} is in neither namespace",
                verb.id()
            );
            assert!(verb.icon().is_some(), "{} has no icon", verb.id());
        }
    }

    #[test]
    fn every_verb_is_offered_with_no_clip_no_query_and_no_application() {
        // What `Global` means, and why these could not be `AppVerb`s: *Mute* is useful when
        // nothing at all is selected, which is most of the time the palette is open.
        let registry = registry(
            Arc::new(FakeSystem::new()),
            Arc::new(FakeWindows::on(laptop(), window())),
        );

        for verb in registry.all() {
            assert!(
                is_candidate(verb.as_ref(), &ActionContext::global()),
                "{} was withheld from an empty context",
                verb.id()
            );
            // And still offered with a clip selected: one palette, not three modes.
            assert!(is_candidate(
                verb.as_ref(),
                &crate::actions::test_support::ctx(ClipKind::Text, "hello")
            ));
        }
    }

    #[test]
    fn every_verb_is_searchable_by_a_word_someone_would_type() {
        // Nobody types "system.displaysleep". They type "screen off", "reboot", "louder",
        // "snip" — and `keywords` is the only reason those find anything.
        let by_word = |word: &str| {
            verbs()
                .iter()
                .any(|verb| verb.keywords().contains(&word) || verb.title() == word)
        };

        for word in [
            "reboot",
            "power off",
            "sign out",
            "louder",
            "silence",
            "bin",
            "dnd",
            "snip",
            "screen off",
            "airpods",
            "tile",
            "monitor",
        ] {
            assert!(by_word(word), "nothing matches '{word}'");
        }
    }

    #[test]
    fn merely_offering_the_verbs_never_touches_the_machine() {
        // Ranking runs on every keystroke and reads `id`, `title`, `keywords`, `icon`,
        // `kind` and `destructive` off every candidate. If any of those read the platform,
        // opening the palette would change the volume — so the fake asserts it was not
        // called at all.
        let controls = Arc::new(FakeSystem::new());
        let windows = Arc::new(FakeWindows::on(laptop(), window()));
        let registry = registry(controls.clone(), windows.clone());

        for verb in registry.candidates(&ActionContext::global()) {
            let _ = (verb.id(), verb.title(), verb.keywords(), verb.icon());
            let _ = (verb.kind(), verb.destructive(), verb.needs());
        }

        assert!(controls.calls().is_empty());
        assert!(windows.placements().is_empty());
    }

    // ── The machine verbs ────────────────────────────────────────────────

    fn verbs() -> Vec<Arc<dyn Action>> {
        all(
            Arc::new(FakeSystem::new()),
            Arc::new(FakeWindows::on(laptop(), window())),
        )
    }

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        crate::actions::test_support::block_on(future)
    }

    /// Run one machine verb against `controls`, on a desk the verb does not care about.
    fn run(id: &str, controls: Arc<FakeSystem>) -> Result<ActionResult> {
        let registry = registry(controls, Arc::new(FakeWindows::on(laptop(), window())));
        block_on(registry.run(id, &granted()))
    }

    #[test]
    fn every_machine_verb_makes_the_native_call_its_label_names() {
        // One row per machine verb. Testing representative toggles leaves a newly miswired row
        // free to close the panel successfully while doing something else, which is a silent
        // control failure from the user's point of view.
        let cases: &[(&str, &[Call])] = &[
            ("system.lock", &[Call::LockScreen]),
            ("system.sleep", &[Call::SleepSystem]),
            ("system.displaysleep", &[Call::SleepDisplays]),
            ("system.emptytrash", &[Call::EmptyTrash]),
            ("system.appearance", &[Call::SetAppearance(Appearance::Dark)]),
            ("system.dnd", &[Call::ToggleDoNotDisturb]),
            ("system.desktopicons", &[Call::SetDesktopIcons(false)]),
            ("system.mute", &[Call::SetMuted(true)]),
            ("system.volumeup", &[Call::SetVolume(0.5 + VOLUME_STEP)]),
            ("system.volumedown", &[Call::SetVolume(0.5 - VOLUME_STEP)]),
            ("system.eject", &[Call::EjectAll]),
            ("system.restart", &[Call::Restart]),
            ("system.shutdown", &[Call::ShutDown]),
            ("system.logout", &[Call::LogOut]),
            ("system.bluetooth", &[Call::SetBluetooth(false)]),
            ("system.screenshot", &[Call::ScreenshotRegion]),
        ];

        let declared = VERBS.iter().filter(|verb| verb.id.starts_with("system.")).count();
        assert_eq!(cases.len(), declared, "a machine verb has no behavioural case");
        for (id, expected) in cases {
            let controls = Arc::new(FakeSystem::new());
            run(id, controls.clone()).unwrap_or_else(|error| panic!("{id}: {error}"));
            assert_eq!(&controls.calls(), expected, "{id}");
        }
    }

    #[test]
    fn locking_the_screen_locks_it_and_gets_the_panel_out_of_the_way() {
        let controls = Arc::new(FakeSystem::new());
        let result = run("system.lock", controls.clone());

        assert_eq!(result.unwrap(), ActionResult::Close);
        assert_eq!(controls.calls(), vec![Call::LockScreen]);
    }

    #[test]
    fn muting_a_mac_that_is_already_muted_unmutes_it() {
        // The decision a `toggle_muted()` on the trait would have hidden in native code.
        // Both directions are asserted, because a toggle that only ever set `true` would
        // pass a one-way test.
        let muted = Arc::new(FakeSystem::muted_already());
        run("system.mute", muted.clone()).expect("unmute");
        assert_eq!(muted.calls(), vec![Call::SetMuted(false)]);
        assert_eq!(muted.is_muted_now(), Some(false));

        let audible = Arc::new(FakeSystem::new());
        run("system.mute", audible.clone()).expect("mute");
        assert_eq!(audible.calls(), vec![Call::SetMuted(true)]);
    }

    #[test]
    fn turning_the_volume_up_on_a_muted_mac_unmutes_it_too() {
        // Otherwise the slider moves, nothing comes out, and the verb is reported as
        // broken. The unmute is a second call, so it is visible in the record.
        let controls = Arc::new(FakeSystem::muted_already());

        run("system.volumeup", controls.clone()).expect("volume up");

        assert_eq!(
            controls.calls(),
            vec![Call::SetVolume(0.5 + VOLUME_STEP), Call::SetMuted(false)]
        );
    }

    #[test]
    fn turning_the_volume_down_does_not_mute_at_the_bottom() {
        // Turning something down is not asking for the mute indicator in the menu bar, and
        // an unmute-on-the-way-back-up would then be needed to undo it.
        let controls = Arc::new(FakeSystem::with_volume(0.01));

        run("system.volumedown", controls.clone()).expect("down");

        assert_eq!(controls.volume(), Some(0.0));
        assert_eq!(controls.calls(), vec![Call::SetVolume(0.0)]);
    }

    #[test]
    fn the_volume_stops_at_the_ends_rather_than_running_past_them() {
        // CoreAudio accepts 1.4 and reports it back, so an unclamped verb would leave the
        // system in a state its own UI cannot represent.
        let loud = Arc::new(FakeSystem::with_volume(1.0));
        run("system.volumeup", loud.clone()).expect("up");
        assert_eq!(loud.volume(), Some(1.0));

        let quiet = Arc::new(FakeSystem::with_volume(0.0));
        run("system.volumedown", quiet.clone()).expect("down");
        assert_eq!(quiet.volume(), Some(0.0));
    }

    #[test]
    fn the_volume_toast_names_a_percentage_a_person_can_read() {
        let controls = Arc::new(FakeSystem::with_volume(0.5));
        let result = run("system.volumeup", controls.clone());

        let ActionResult::Toast { message, .. } = result.unwrap() else {
            panic!("a volume change should report where it landed");
        };
        assert_eq!(message, "Volume 56%");
    }

    #[test]
    fn a_mac_that_will_not_say_what_state_it_is_in_is_told_so_rather_than_guessed_at() {
        // Every toggle is read-decide-set, so a reader that answers `None` must produce an
        // error and *no write*. Guessing would mute a Mac the user was listening to.
        let silent = Arc::new(FakeSystem::silent());

        for id in [
            "system.mute",
            "system.volumeup",
            "system.appearance",
            "system.desktopicons",
            "system.bluetooth",
        ] {
            let err =
                run(id, silent.clone()).expect_err("a verb with no state to read must refuse");
            assert!(matches!(err, ActionError::Failed(_)), "{id}: {err}");
        }
        assert!(silent.calls().is_empty(), "it wrote something anyway");
    }

    #[test]
    fn toggling_dark_mode_asks_for_the_appearance_the_mac_is_not_in() {
        let light = Arc::new(FakeSystem::new());
        run("system.appearance", light.clone()).expect("to dark");
        assert_eq!(light.calls(), vec![Call::SetAppearance(Appearance::Dark)]);

        let dark = Arc::new(FakeSystem::in_dark_mode());
        run("system.appearance", dark.clone()).expect("to light");
        assert_eq!(dark.calls(), vec![Call::SetAppearance(Appearance::Light)]);
    }

    #[test]
    fn hiding_desktop_icons_writes_false_on_a_mac_nobody_has_changed_it_on() {
        // The regression this guards is in the reader, one layer down: `boolForKey` on an
        // absent `CreateDesktop` answers `false`, which would make the first press write
        // `true` and show icons that were already showing. The fake models the *documented*
        // default — shown — so a reader that regressed would fail here too.
        let controls = Arc::new(FakeSystem::new());

        let result = run("system.desktopicons", controls.clone());

        assert_eq!(controls.calls(), vec![Call::SetDesktopIcons(false)]);
        let ActionResult::Toast { message, .. } = result.unwrap() else {
            panic!("it should say what happened");
        };
        assert!(message.contains("hidden"), "{message}");
        assert!(
            message.contains("Finder"),
            "an unexplained desktop flash reads as a crash: {message}"
        );
    }

    #[test]
    fn emptying_the_trash_says_how_many_items_went() {
        let controls = Arc::new(FakeSystem::with_trash(42));
        let result = run("system.emptytrash", controls.clone());

        let ActionResult::Toast { message, .. } = result.unwrap() else {
            panic!("a destructive verb must report what it did");
        };
        assert_eq!(message, "The Trash is empty — 42 items removed.");
        assert_eq!(controls.calls(), vec![Call::EmptyTrash]);
    }

    #[test]
    fn emptying_an_already_empty_trash_says_that_instead_of_claiming_a_deletion() {
        // "Emptied the Trash" on an empty Trash is indistinguishable from a verb that
        // failed quietly, and this is the verb where the user most wants certainty.
        let controls = Arc::new(FakeSystem::with_trash(0));
        let result = run("system.emptytrash", controls.clone());

        let ActionResult::Toast { message, .. } = result.unwrap() else {
            panic!("expected a toast");
        };
        assert_eq!(message, "The Trash was already empty.");
    }

    #[test]
    fn ejecting_names_the_volumes_that_went() {
        let controls = Arc::new(FakeSystem::with_volumes(&["Backup", "Install macOS"]));
        let result = run("system.eject", controls.clone());

        let ActionResult::Toast { message, .. } = result.unwrap() else {
            panic!("expected a toast");
        };
        assert_eq!(message, "Ejected Backup, Install macOS.");
    }

    #[test]
    fn ejecting_with_nothing_mounted_is_a_sentence_and_not_a_failure() {
        let controls = Arc::new(FakeSystem::new());
        let result = run("system.eject", controls.clone());

        let ActionResult::Toast { message, .. } = result.unwrap() else {
            panic!("expected a toast");
        };
        assert!(message.contains("Nothing to eject"), "{message}");
    }

    #[test]
    fn a_destructive_verb_that_fails_is_an_error_and_not_a_success_toast() {
        // The worst outcome available: reporting "the Trash is empty" when nothing was
        // removed, or "shutting down" when the Apple event was refused.
        let controls = Arc::new(FakeSystem::failing("Operation not permitted"));

        for id in ["system.emptytrash", "system.eject", "system.shutdown"] {
            let err =
                run(id, controls.clone()).expect_err("a failed destructive verb must be an error");
            assert!(err.to_string().contains("not permitted"), "{id}: {err}");
        }
        assert!(controls.calls().is_empty());
    }

    #[test]
    fn taking_a_screenshot_closes_the_panel_so_it_is_not_in_the_picture() {
        // Not tidiness: the panel sits above the normal window level, so it would be in the
        // middle of whatever region the user is trying to frame.
        let controls = Arc::new(FakeSystem::new());
        let result = run("system.screenshot", controls.clone());

        assert_eq!(result.unwrap(), ActionResult::Close);
        assert_eq!(controls.calls(), vec![Call::ScreenshotRegion]);
    }

    // ── The window verbs ─────────────────────────────────────────────────

    #[test]
    fn every_placement_verb_puts_the_window_in_the_region_its_label_names() {
        let cases = [
            ("window.left", Slot::LeftHalf),
            ("window.right", Slot::RightHalf),
            ("window.top", Slot::TopHalf),
            ("window.bottom", Slot::BottomHalf),
            ("window.topleft", Slot::TopLeftQuarter),
            ("window.topright", Slot::TopRightQuarter),
            ("window.bottomleft", Slot::BottomLeftQuarter),
            ("window.bottomright", Slot::BottomRightQuarter),
            ("window.maximise", Slot::Maximise),
            ("window.almostmaximise", Slot::AlmostMaximise),
            ("window.centre", Slot::Centre),
        ];

        let declared = VERBS
            .iter()
            .filter(|verb| verb.id.starts_with("window.") && verb.id != "window.nextdisplay")
            .count();
        assert_eq!(cases.len(), declared, "a placement verb has no behavioural case");

        for (id, slot) in cases {
            let windows = Arc::new(FakeWindows::on(laptop(), window()));
            let registry = registry(Arc::new(FakeSystem::new()), windows.clone());
            block_on(registry.run(id, &granted()))
                .unwrap_or_else(|error| panic!("{id}: {error}"));
            assert_eq!(windows.placements(), vec![place_slot(slot, window(), laptop())], "{id}");
        }
    }

    #[test]
    fn left_half_places_the_window_once_and_closes_the_panel() {
        let windows = Arc::new(FakeWindows::on(laptop(), window()));
        let registry = registry(Arc::new(FakeSystem::new()), windows.clone());

        let result = block_on(registry.run("window.left", &granted())).expect("left half");

        assert_eq!(result, ActionResult::Close);
        assert_eq!(
            windows.placements(),
            vec![Rect::new(0.0, 38.0, 756.0, 906.0)]
        );
    }

    #[test]
    fn a_window_verb_without_accessibility_names_the_permission_and_moves_nothing() {
        // The bug class this file's window half exists to avoid, asserted from the top: no
        // placement, and a message that names the pane. "accessibility permission not
        // granted" — the platform's own wording — would technically be a report and would
        // still leave the user with nothing to do about it.
        let windows = Arc::new(FakeWindows::denied(laptop(), window()));
        let registry = registry(Arc::new(FakeSystem::new()), windows.clone());

        for id in ["window.left", "window.maximise", "window.nextdisplay"] {
            let err = block_on(registry.run(id, &granted()))
                .expect_err("an ungranted window verb must refuse");
            let message = err.to_string();
            assert!(message.contains("Accessibility"), "{id}: {message}");
            assert!(message.contains("System Settings"), "{id}: {message}");
        }
        assert!(windows.placements().is_empty(), "it moved a window anyway");
    }

    #[test]
    fn a_window_the_application_refused_to_shrink_is_placed_a_second_time_to_get_it_on_screen() {
        // One placement in the common case, two when the application had its own opinion.
        // The second one is what keeps the window on the display.
        let windows =
            Arc::new(FakeWindows::on(laptop(), window()).refusing_to_shrink_below(900.0, 400.0));
        let registry = registry(Arc::new(FakeSystem::new()), windows.clone());

        block_on(registry.run("window.right", &granted())).expect("right half");

        let placements = windows.placements();
        assert_eq!(placements.len(), 2, "{placements:?}");
        assert_eq!(placements[0], Rect::new(756.0, 38.0, 756.0, 906.0));
        assert_eq!(
            placements[1].x, 612.0,
            "612 + 900 is the screen's right edge"
        );
        assert!(Rect::new(placements[1].x, placements[1].y, 900.0, 906.0).is_inside(&laptop()));
    }

    #[test]
    fn a_window_that_fits_is_placed_exactly_once() {
        // The other half of the claim above: the correction must not fire on every verb, or
        // every window would be written twice and the extra round trip would show as
        // flicker.
        let windows = Arc::new(FakeWindows::on(laptop(), window()));
        let registry = registry(Arc::new(FakeSystem::new()), windows.clone());

        block_on(registry.run("window.maximise", &granted())).expect("maximise");

        assert_eq!(windows.placements().len(), 1);
    }

    #[test]
    fn moving_to_the_next_display_on_a_single_screen_mac_says_so_rather_than_doing_nothing() {
        let windows = Arc::new(FakeWindows::on(laptop(), window()));
        let registry = registry(Arc::new(FakeSystem::new()), windows.clone());

        let err = block_on(registry.run("window.nextdisplay", &granted()))
            .expect_err("there is nowhere to go");

        assert!(err.to_string().contains("only one display"), "{err}");
        assert!(windows.placements().is_empty());
    }

    #[test]
    fn moving_to_the_next_display_lands_on_the_other_screen() {
        let windows = Arc::new(FakeWindows::across(&[laptop(), above()], window()));
        let registry = registry(Arc::new(FakeSystem::new()), windows.clone());

        block_on(registry.run("window.nextdisplay", &granted())).expect("next display");

        let placed = windows.placements()[0];
        assert!(
            placed.is_inside(&above()),
            "{placed:?} is not on the monitor"
        );
    }
}
