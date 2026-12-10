//! The non-activating overlay panel — the project's gating capability.
//!
//! A plain `NSWindow` cannot take keyboard input without activating its
//! application, and activating steals focus from whatever the user was typing
//! in. That would break paste-back, which is the whole point. `NSPanel` with
//! `NSWindowStyleMaskNonactivatingPanel` is the only construction that gives us
//! key input without deactivating the frontmost app.
//!
//! API verified against tauri-nspanel 2.1.0 at rev c9ec213 (read from the
//! vendored source, not from docs — the non-activating surface is undocumented).

use crate::platform::{Panel, PanelPosition, PlatformError, Result};
use tauri::{Manager, WebviewWindow};

// The macro emits module-level `use` statements for NSWindow, NSView, NSPanel,
// NSEvent and friends, so it lives in its own module to keep those imports from
// colliding with ours.
mod class {
    // The expansion calls `window.app_handle()`, which needs the Manager trait
    // in scope here rather than at the file level.
    use tauri::Manager as _;
    use tauri_nspanel::tauri_panel;

    tauri_panel! {
        panel!(DibsNsPanel {
            config: {
                // We DO want key input — that is the point of a *non-activating*
                // panel: it becomes key without activating the application, so
                // typing goes to us while the user's app stays frontmost.
                can_become_key_window: true,
                is_floating_panel: true
            }
        })
    }
}

use class::DibsNsPanel;

/// `NSPopUpMenuWindowLevel`, which is what it takes to appear over ANOTHER app's
/// full-screen window.
///
/// This was 25 with the comment *"`NSMainMenuWindowLevel` is 24; one above keeps us
/// clear of it"*. Both halves of that were wrong. Compiled against AppKit on this
/// machine: `NSMainMenuWindowLevel` 24, **`NSStatusWindowLevel` 25**,
/// `NSPopUpMenuWindowLevel` 101, `NSScreenSaverWindowLevel` 1000. So 25 is not "one
/// above the menu bar", it is exactly the level the menu-bar extras occupy — and the
/// user reported the symptom that follows: **press the chord while something is
/// full-screen and the panel does not come to the front.**
///
/// The collection behaviour was never the problem and is unchanged: `CanJoinAllSpaces`
/// is what carries the panel into whatever Space is active, including another app's
/// full-screen Space. (`FullScreenAuxiliary` does nothing for this case — it lets a
/// window join its OWN app's full-screen space, and Dibs is not the full-screen app.
/// It is kept because it is correct for the case where Dibs itself is.)
///
/// The cause is the interaction with `NonactivatingPanel` in the style mask below. That
/// bit is load-bearing — it is what preserves the previously-focused application, which
/// is the whole point of a paste-back tool — but it means Dibs never becomes frontmost
/// to claim the front. In an ordinary Space there is no full-screen window competing; in
/// a full-screen Space there is, and a non-activating window at 25 loses. Raising the
/// level is the fix that keeps the non-activating behaviour.
///
/// **Not 1000.** `NSScreenSaverWindowLevel` would also float the panel over screen
/// savers and the login window, which is a different and worse bug.
pub(super) const PANEL_LEVEL: i64 = 101;

/// The panel's window number, as its last show found it: how the step aside finds the panel again
/// at any level, hidden or not (`native::eventkit::AppKitLevel`). `0` before the first show.
pub(super) static PANEL_WINDOW: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// The level a show sets: [`PANEL_LEVEL`] — or, while another process's dialog may be up (a
/// shortcut's question, macOS's permission prompt), below it. A show used to put the panel back at
/// 101 over a dialog that was still open; a hide and a show mid-run did exactly that, and the next
/// run's question opened behind the panel (bug hunt 030, mini #4 and I8).
fn show_level() -> isize {
    super::native::eventkit::level_for_show()
}

thread_local! {
    /// Which Space repair, if any, owns the panel's flags: bumped by every `show` and by every
    /// repair (`MacPanel::bring_to_active_space`). Main-thread only, as every caller is.
    static REPAIR_GENERATION: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// One pending Space repair: the panel, which repair this is, and when it began.
struct SpaceRepair {
    ns: objc2::rc::Retained<objc2_app_kit::NSPanel>,
    generation: u64,
    started: std::time::Instant,
}

impl SpaceRepair {
    /// Whether no show or later repair has superseded this one.
    fn is_current(&self) -> bool {
        REPAIR_GENERATION.with(|generation| generation.get() == self.generation)
    }

    /// Measured, not counted: `dispatch_after` has leeway and the main thread may be busy.
    fn waited_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

/// The panel itself. No Tauri window handle beside it: everything here reads and sets the
/// `NSPanel` directly, because Tauri's window setters go through tao's queue (`reposition`).
pub struct MacPanel {
    panel: DibsNsPanel,
    /// The user's size, apart from any a screen forced (`geometry::ChosenSize`). Shared with the
    /// display-change observer, which can move the panel too.
    size: SizeMemory,
}

type SizeMemory = std::sync::Arc<std::sync::Mutex<crate::platform::geometry::ChosenSize>>;

/// A size memory, through a poisoned lock too: it holds two sizes, and a panic elsewhere cannot
/// leave them half-written.
fn lock_size(
    size: &std::sync::Mutex<crate::platform::geometry::ChosenSize>,
) -> std::sync::MutexGuard<'_, crate::platform::geometry::ChosenSize> {
    size.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

// Send + Sync so a panel can live in Tauri's managed state — and *only* that. Nothing here is
// marshalled to the main thread: tauri-nspanel's own `Send`/`Sync` impls (c9ec213,
// src/panel.rs:214) say so — "Users must ensure actual panel operations happen on the main
// thread" — and its methods are bare `msg_send!`s. Every caller of `Panel` runs on the main
// thread (the hotkey and tray handlers, `run_on_main_thread`, sync commands); a new one that
// does not must hop there first.
unsafe impl Send for MacPanel {}
unsafe impl Sync for MacPanel {}

impl MacPanel {
    pub fn new(window: WebviewWindow) -> Result<Self> {
        let panel = DibsNsPanel::from_window(&window)
            .map_err(|e| PlatformError::Failed(format!("from_window: {e}")))?;

        Self::configure(&panel);
        let size = SizeMemory::default();
        Self::follow_display_changes(&panel, size.clone());

        Ok(Self { panel, size })
    }

    fn size_memory(&self) -> std::sync::MutexGuard<'_, crate::platform::geometry::ChosenSize> {
        lock_size(&self.size)
    }

    /// Keep an open panel on a live display when the displays change.
    ///
    /// Nothing watched for this (review, 2026-10-26). A display unplugged — or rearranged, or
    /// dropped to a lower resolution — while the panel was open could leave it off every screen
    /// or hanging off one, and still key: a borderless window holding the keyboard where nobody
    /// can see it or click it away. `NSApplicationDidChangeScreenParametersNotification` is
    /// AppKit's word that the displays changed, and on it a visible panel goes back inside the
    /// display holding most of it, or the primary when it is on none
    /// (`geometry::after_screens_changed`). A hidden panel is left alone: its next show places
    /// it.
    ///
    /// Observed for the life of the process, like `double_tap`'s monitors; the panel is never
    /// released either.
    fn follow_display_changes(panel: &DibsNsPanel, size: SizeMemory) {
        use block2::RcBlock;
        use objc2::Message as _;
        use objc2_app_kit::NSApplicationDidChangeScreenParametersNotification;
        use objc2_foundation::{NSNotification, NSNotificationCenter, NSOperationQueue};
        use std::ptr::NonNull;
        use tauri_nspanel::Panel as _;

        let ns = panel.as_panel().retain();
        let block = RcBlock::new(move |_: NonNull<NSNotification>| {
            Self::back_onto_a_display(&ns, &size);
        });
        // SAFETY: the name is AppKit's own constant and there is no object to match. The block is
        // not `Send` — it holds the panel — and needs no sending: the main queue runs it, on the
        // main thread, where the panel was made and where everything else touches it.
        let observer = unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(NSApplicationDidChangeScreenParametersNotification),
                None,
                Some(&NSOperationQueue::mainQueue()),
                &block,
            )
        };
        // Kept for the life of the process; nothing removes it.
        std::mem::forget(observer);
    }

    /// [`Self::follow_display_changes`]' work, on the main thread.
    fn back_onto_a_display(ns: &objc2_app_kit::NSPanel, size: &SizeMemory) {
        use crate::platform::geometry;

        let Some(mtm) = objc2_foundation::MainThreadMarker::new() else {
            return;
        };
        if !ns.isVisible() {
            return;
        }
        let Some(screens) = Screens::read(mtm) else {
            return;
        };
        let frame = screens.top_left_of(ns.frame());
        let Some(placed) = geometry::after_screens_changed(frame, &screens.all) else {
            return;
        };
        ns.setFrame_display(screens.cocoa_of(placed), true);
        // As `reposition` does: learn a resize the user made first, then record what was forced.
        let mut memory = lock_size(size);
        memory.chosen((frame.width, frame.height));
        memory.applied((placed.width, placed.height));
        tracing::info!(
            from = ?frame,
            to = ?placed,
            "the displays changed under the open panel; moved it back onto one"
        );
    }

    /// The size `window_state` should save, in points: the one the user chose, not one a small
    /// screen forced on this show (`geometry::ChosenSize`). `None` off the main thread.
    pub fn size_to_remember(&self) -> Option<(f64, f64)> {
        use tauri_nspanel::Panel as _;

        objc2_foundation::MainThreadMarker::new()?;
        let frame = self.panel.as_panel().frame();
        Some(self.size_memory().chosen((frame.size.width, frame.size.height)))
    }

    fn configure(panel: &DibsNsPanel) {
        use objc2_app_kit::NSWindowStyleMask;
        use tauri_nspanel::Panel as _;

        // Borderless because the webview draws its own chrome, and
        // NonactivatingPanel because that single bit is what preserves the
        // previously-focused application.
        //
        // Resizable because people need to resize it, and it never was: `tauri.conf.json`
        // says `"resizable": true` and sets a 420×400 minimum, and the stylesheet is written
        // for a panel dragged narrow, but this mask replaced the window's own and left the
        // bit out, so the edges did nothing. A tester found the panel at half size on
        // 2026-10-22 (`window_state`'s pixel bug) with no way to make it bigger.
        panel.set_style_mask(
            NSWindowStyleMask::Borderless
                | NSWindowStyleMask::NonactivatingPanel
                | NSWindowStyleMask::FullSizeContentView
                | NSWindowStyleMask::Resizable,
        );

        // Escape and click-away both dismiss, so the panel should not linger
        // when the app deactivates.
        panel.set_hides_on_deactivate(false);
        panel.set_floating_panel(true);

        Self::assert_space_flags(panel);
    }

    /// The two properties that decide whether the panel can appear over another
    /// application's full-screen window — **re-applied on every show, not only at
    /// construction.**
    ///
    /// # WHY THIS IS CALLED TWICE
    ///
    /// Setting these once in [`Self::configure`] was not enough, and the evidence is a
    /// user report that survived the fix that was supposed to close it. `PANEL_LEVEL` was
    /// raised from 25 to 101 in `bddc3ee` on the theory that a non-activating window at
    /// `NSStatusWindowLevel` loses to a full-screen window. **That build was verified
    /// running — binary built 19:57, commit 19:54:34, process up 18 hours — and the symptom
    /// did not change.** So the level was not the binding constraint, and the remaining
    /// candidate is that one of these two properties is not still in force at the moment
    /// the chord is pressed: `tauri-nspanel` and Tauri both touch the window after
    /// `configure` runs, and a `setStyleMask:` in particular can reset collection
    /// behaviour on some AppKit versions.
    ///
    /// Re-applying is idempotent and costs two message sends per show, against a hotkey
    /// that fires at human speed.
    ///
    /// # CONFIRMED FIXED — 2026-10-09, by the user, on this machine
    ///
    /// **This is the change that worked.** The user tested a full-screen app against build
    /// `205ea44` and the panel appeared. So the cause was never the window level and never
    /// the collection behaviour's *value* — it was that both were applied **only once at
    /// construction** and did not survive to the moment the chord fired.
    ///
    /// **Do not delete this call as redundant.** It looks redundant: `configure` already
    /// sets the same two properties, and a reader who checks them at construction will find
    /// them correct. They are not correct later, and the only way to see that is to observe
    /// the panel in a foreign full-screen Space, which no automated test on this machine
    /// can do. Two earlier rounds reasoned from the construction-time state and shipped two
    /// wrong fixes — raising the level from 25 to 101, and before that a comment claiming
    /// 25 was "one above the menu bar".
    ///
    /// **Specified since 2026-10-22 as `DIBS-M90`** in the spec suite ("the panel appears over
    /// another application's full-screen window"), marked partial: none of its criteria has an
    /// automated test, because only a foreign full-screen Space shows the behaviour.
    ///
    /// # IT REGRESSED — 2026-10-20 — and re-applying the same value was never a repair
    ///
    /// The user reported it again on 0.1.2, over a full-screen Ghostty. Measured on their Mac
    /// with the window server's own records (`CGSCopySpacesForWindows`, sampled every 200 ms
    /// by `scripts/probes/space-sampler.swift` while they pressed the chord): the panel
    /// belonged to **one** Space, the desktop's, and showing it switched the user *out* of
    /// the full-screen Space to that desktop. A window that can join all Spaces is listed in
    /// every one — another app's overlay on the same Mac read `[1,3]`, desktop and full
    /// screen; Dibs's read `[1]`.
    ///
    /// So the window server had lost the "every Space" state while AppKit's
    /// `collectionBehavior` still reported it, and the call below, which set the same value
    /// again on every show, could not put it back: **AppKit does not forward a value it thinks
    /// is unchanged.** Reproduced natively on the same machine (`scripts/probes/
    /// sticky-drift.swift`): a sticky panel read `[1,3]`; with the window server's sticky tag
    /// cleared behind AppKit's back it read `[3]`; setting the identical behaviour again left
    /// it at `[3]`; setting `Default` and then the behaviour restored `[1,3]`. What cleared
    /// the state in Dibs's process is not known — the panel code and its dependencies are
    /// unchanged since `205ea44`; the log does show a second display in use earlier that day
    /// and gone by the report — which is exactly why the repair must not depend on knowing.
    ///
    /// Hence **`Default` first, then the real value**, on every show: a genuine change each
    /// time, so AppKit always tells the window server. Two message sends at human speed.
    /// `show` then logs `on_active_space`, the public read of the same fact, so the next
    /// report can be answered from the log rather than with a probe.
    ///
    /// **Not enough on its own (2026-10-23):** the log it added showed this repair failing on
    /// every show after macOS dropped the hidden panel from a full-screen Space. That case is
    /// repaired after the show instead, by [`Self::bring_to_active_space`], which says why.
    fn assert_space_flags(panel: &DibsNsPanel) {
        use objc2_app_kit::NSWindowCollectionBehavior;
        use tauri_nspanel::Panel as _;

        panel.set_level(show_level() as i64);

        // Not redundant — see "IT REGRESSED" above. Without this the next line is a no-op
        // whenever AppKit already holds the value, which is every show after the first.
        panel.set_collection_behavior(NSWindowCollectionBehavior::Default);
        panel.set_collection_behavior(
            // Follow the user across Spaces rather than yanking them back to
            // wherever the panel was created,
            NSWindowCollectionBehavior::CanJoinAllSpaces
                // don't slide with Spaces transitions,
                | NSWindowCollectionBehavior::Stationary
                // and stay visible over full-screen apps.
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
    }

    /// Put a shown panel on the Space the user is looking at, when the window server has left it
    /// out — and leave it joining every Space again afterwards.
    ///
    /// # Why the every-Space state is not enough on its own (measured 2026-10-23)
    ///
    /// When a full-screen Space closes, macOS drops a **hidden** every-Space window from the
    /// *other* full-screen Spaces as well. A window server watcher sampling every 3 s
    /// (`scripts/probes/spacewatch.swift`) caught it twice on the user's Mac: at the moment
    /// Ghostty left full screen, the panel's Spaces went from `[1, 1288, 3]` to `[1]`, though
    /// Space 1288 still existed, and every chord pressed there after it showed the panel on a
    /// Space nobody was looking at — "the hotkeys stop working, a restart fixes it". A *visible*
    /// test panel with the same flags, on screen through the same transition, was not dropped.
    /// `assert_space_flags`' clear-then-set, which runs before every show, did not put it back:
    /// the log shows the warning on every press after the drop.
    ///
    /// So the repair works on the panel as shown: one order-front with `MoveToActiveSpace`
    /// (AppKit's own "move this window to the active Space when it comes front", with
    /// `FullScreenAuxiliary` so a full-screen Space accepts it), then back to every Space once it
    /// is there, which re-adds it to every Space — the dropped ones included.
    ///
    /// # The wait is the fix (measured 2026-10-26)
    ///
    /// 0.1.8 did the same three steps **in one turn of the run loop** — order front, read
    /// `isOnActiveSpace`, put the every-Space flags back — and the user's log showed it failing
    /// on every show ("still outside the active Space after the move"). The window server
    /// applies the move asynchronously: read at once, the answer is still `false`, and flags set
    /// back at once cancel the move before it happens. A probe (a hidden every-Space panel
    /// removed from the active full-screen Space, the state the log describes) measured both:
    /// the one-turn sequence left it out; the same sequence with the flags put back 0.3 s later
    /// put it in every Space, the active one included, and it stayed there once hidden. So the
    /// flags go back only when the window server says the panel has arrived, polled every
    /// 50 ms, or after a second regardless.
    ///
    /// # Who owns the flags while it waits (review, 2026-10-26)
    ///
    /// The wait means a repair can still be pending when the next show starts — show, ⎋, show
    /// again inside a second. Two chains putting flags back on their own clocks would recreate
    /// 0.1.8's failure: the older one, timing out, would restore the every-Space flags in the
    /// middle of the newer one's move and cancel it. So each repair takes a generation from
    /// `REPAIR_GENERATION`, every `show` bumps it, and a chain whose generation is no longer
    /// current stops without touching the flags or logging — the newer show owns them.
    ///
    /// # Without the keyboard, for `show_without_key` (2026-10-27)
    ///
    /// `make_key` false orders the panel front without making it key: the kept-open panel coming
    /// back after a paste must not take the keyboard until the ⌘V has reached the app it was for.
    fn bring_to_active_space(panel: &DibsNsPanel, make_key: bool) {
        use objc2::Message as _;
        use objc2_app_kit::NSWindowCollectionBehavior;
        use objc2_foundation::MainThreadMarker;
        use tauri_nspanel::Panel as _;

        panel.hide();
        panel.set_collection_behavior(
            NSWindowCollectionBehavior::MoveToActiveSpace
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        if make_key {
            panel.show_and_make_key();
        } else {
            panel.show();
        }

        let Some(mtm) = MainThreadMarker::new() else {
            // Not reachable from `show`, which runs on the main thread; flags back at once
            // rather than a panel left following the user from Space to Space.
            Self::assert_space_flags(panel);
            return;
        };
        let generation = REPAIR_GENERATION.with(|generation| {
            generation.set(generation.get().wrapping_add(1));
            generation.get()
        });
        let repair = SpaceRepair {
            ns: panel.as_panel().retain(),
            generation,
            started: std::time::Instant::now(),
        };
        Self::restore_flags_once_arrived(mtm, repair, 0);
    }

    /// [`Self::bring_to_active_space`]'s second half: wait for the window server, then put the
    /// panel back on every Space.
    fn restore_flags_once_arrived(
        mtm: objc2_foundation::MainThreadMarker,
        repair: SpaceRepair,
        polls: u32,
    ) {
        const POLL: std::time::Duration = std::time::Duration::from_millis(50);
        const MAX_POLLS: u32 = 20;

        if !repair.is_current() {
            return;
        }

        // Visible first. For a hidden window `isOnActiveSpace` answers whether ordering it in
        // *would* put it on the active Space — always yes with `MoveToActiveSpace` set — so a
        // panel dismissed while this waited would read as arrived.
        if !repair.ns.isVisible() {
            Self::put_back_every_space_flags(&repair.ns);
            tracing::info!(
                waited_ms = repair.waited_ms(),
                "the panel was dismissed before it reached the active Space; the next show \
                 repairs again if it has to"
            );
            return;
        }

        if repair.ns.isOnActiveSpace() {
            Self::put_back_every_space_flags(&repair.ns);
            tracing::info!(waited_ms = repair.waited_ms(), "the panel is on the active Space now");
            return;
        }

        if polls < MAX_POLLS {
            super::windows::after_on_main(mtm, POLL, move || {
                Self::restore_flags_once_arrived(mtm, repair, polls + 1)
            });
            return;
        }

        // Out of time. The flags go back regardless — a panel left with `MoveToActiveSpace`
        // would follow the user from Space to Space — and the verdict is read a moment after,
        // because putting them back on a visible panel can itself re-add every Space (the
        // 2026-10-26 probe), so a warning decided now could be false.
        Self::put_back_every_space_flags(&repair.ns);
        super::windows::after_on_main(mtm, POLL, move || {
            if !repair.is_current() {
                return;
            }
            if repair.ns.isVisible() && repair.ns.isOnActiveSpace() {
                tracing::info!(
                    waited_ms = repair.waited_ms(),
                    "the panel reached the active Space once its flags were put back"
                );
            } else {
                tracing::warn!(
                    waited_ms = repair.waited_ms(),
                    visible = repair.ns.isVisible(),
                    "the panel is still outside the active Space after the move"
                );
            }
        });
    }

    /// `assert_space_flags`, on the AppKit object directly: the repair's chain runs in
    /// `'static` closures, which cannot hold the borrowed nspanel handle `show` has.
    fn put_back_every_space_flags(ns: &objc2_app_kit::NSPanel) {
        use objc2_app_kit::NSWindowCollectionBehavior;

        ns.setLevel(show_level());
        ns.setCollectionBehavior(NSWindowCollectionBehavior::Default);
        ns.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
    }

    /// Move the panel before showing it, per the `appearance.popupAt` setting —
    /// and leave no part of it off screen, whatever that setting says.
    ///
    /// ## The rule that outranks the setting
    ///
    /// "the window should never have any part that is not visible or that is outside
    /// of the screen bounds itself. this is very important."
    ///
    /// So **every** branch below goes through `geometry::clamp_into`, including
    /// `LastPosition`, which used to return early and leave the window wherever it was.
    /// That early return was a real hole: geometry saved on a monitor that has since
    /// been unplugged, or a window dragged half off the edge before it was hidden,
    /// would come back exactly as it was left. "Leave it where the user dragged it"
    /// does not extend to leaving it somewhere they cannot see.
    ///
    /// Clamping can also *resize*, because a window taller than the visible area cannot
    /// be moved into it — see `geometry::clamp_into`. It starts from the size the user chose,
    /// not the last one a screen forced, so a panel shrunk on a small display grows back on a
    /// large one (`geometry::ChosenSize`). And a screen that cannot hold the panel at its
    /// minimum is a display mid-change, not a target: the primary display stands in, and with
    /// neither the panel stays put (`geometry::bounds_for_panel`).
    ///
    /// ## Logical points, not physical pixels
    ///
    /// All of this is in logical points against the containing screen's `visibleFrame`.
    /// The previous version worked in physical pixels and multiplied a *global* Cocoa
    /// coordinate by *one screen's* `backingScaleFactor`, which is correct only on the
    /// primary display; on a second monitor the panel landed somewhere unrelated to the
    /// pointer. Points have no scale factor to get wrong.
    ///
    /// `visibleFrame` rather than `frame` is what keeps the panel clear of the menu bar,
    /// the notch and the Dock — the fix for "i think it's being hidden behind the mac
    /// notch".
    ///
    /// ## On the `NSPanel`, at once — not through tao (review, 2026-10-26)
    ///
    /// This used to move the window with Tauri's size and position setters, and tao 0.35.3 does
    /// not apply those when asked: it queues `setContentSize:` and `setFrameTopLeftPoint:` on the
    /// main queue with `dispatch_async` (`platform_impl/macos/util/async.rs`, `window.rs:728-760`),
    /// even from the main thread. `show` orders the panel front synchronously a few lines later, so
    /// the panel came up at its *old* frame and jumped when the queue ran — onto the other display,
    /// with two — and everything `show` reads after ordering it front read the frame it was
    /// leaving: the `isOnActiveSpace` answer that decides the Space repair, and the `panel shown`
    /// line's numbers. So the frame is set here with `setFrame:display:`, in Cocoa's space, and it
    /// is the panel's frame when this returns.
    fn reposition(&self, at: PanelPosition) -> Result<()> {
        use crate::platform::geometry;
        use objc2_foundation::MainThreadMarker;
        use tauri_nspanel::Panel as _;

        let mtm = MainThreadMarker::new().ok_or_else(|| {
            PlatformError::Failed("the panel was placed off the main thread".into())
        })?;
        let screens = Screens::read(mtm)
            .ok_or_else(|| PlatformError::Failed("no screen to position against".into()))?;
        let ns = self.panel.as_panel();
        let frame = screens.top_left_of(ns.frame());
        // From the size the user chose, not one a smaller screen forced last time — so the panel
        // grows back on a screen with room (`geometry::ChosenSize`).
        let size = self.size_memory().chosen((frame.width, frame.height));

        let cursor = Self::cursor_point(&screens);

        // The screen the panel should end up on, by the setting: at the cursor, the one under
        // the pointer; where it was left, the one holding most of it — its own, not the focused
        // one (`geometry::screen_holding_most_of` says what that cost); centred, the one with the
        // keyboard focus, where the user is working. Asking for the cursor's screen in the
        // centred cases would move a centred panel to whichever display the mouse happened to be
        // resting on. Each falls back to the focused screen, then the primary.
        let frames = screens.frames();
        let own = match at {
            PanelPosition::AtCursor => {
                cursor.and_then(|(x, y)| geometry::screen_under(x, y, &frames))
            }
            PanelPosition::LastPosition => geometry::screen_holding_most_of(frame, &frames),
            _ => None,
        };
        let bounds = own
            .and_then(|index| screens.visible(index))
            .or_else(|| screens.focused(mtm))
            .or_else(|| screens.visible(0))
            .ok_or_else(|| PlatformError::Failed("no screen to position against".into()))?;
        // A display mid-change cannot hold the panel — clamping into one made it 0×0 for the
        // session — so the primary's visible frame stands in (`geometry::bounds_for_panel`). With
        // neither, the panel stays put, and the display observer moves it once the change settles.
        let bounds = geometry::bounds_for_panel(bounds, screens.visible(0)).ok_or_else(|| {
            PlatformError::Failed(format!(
                "the screen's usable area reads {:.0}×{:.0}, too small for the panel, and so does \
                 the primary's — displays mid-change; leaving the panel where it was",
                bounds.width, bounds.height
            ))
        })?;

        let desired = match at {
            PanelPosition::AtCursor => match cursor {
                Some((x, y)) => geometry::at_cursor(x, y, size, bounds),
                // No pointer to read — a hotkey pressed on a machine with no mouse
                // events yet. Centred is the honest fallback, not the origin.
                None => geometry::centred(size, bounds),
            },
            // MenuBarIcon needs the status item's frame, which the tray does not expose.
            // Centred is incomplete but correct, and it is *on screen*.
            PanelPosition::MenuBarIcon
            | PanelPosition::ScreenCenter
            | PanelPosition::WindowCenter => geometry::centred(size, bounds),
            // "Leave it where the user dragged it" — but inside the screen. The window's own
            // origin rather than an invented one, at the user's size, clamped.
            PanelPosition::LastPosition => geometry::clamp_into(
                geometry::Rect::new(frame.x, frame.y, size.0, size.1),
                bounds,
            ),
        };

        if desired.width < size.0 || desired.height < size.1 {
            tracing::debug!(
                "shrinking the panel to fit the visible area: {:.0}×{:.0} -> {:.0}×{:.0}",
                size.0,
                size.1,
                desired.width,
                desired.height
            );
        }
        // Size and origin in one call, so there is no frame in between that has one and not the
        // other — the old resize-then-move could overhang for a frame.
        ns.setFrame_display(screens.cocoa_of(desired), true);
        self.size_memory().applied((desired.width, desired.height));
        Ok(())
    }

    /// Put the panel where `window_state` remembered it, at once: `origin` in top-left points,
    /// and `size` in points when one was saved.
    ///
    /// Synchronous for the reason [`Self::reposition`] gives. A launch that is a handover, and a
    /// first run's tour, show the hub inside `setup`, before tao's queue has run — so a restore
    /// queued there was not in force when that show placed the panel.
    pub fn restore(&self, origin: (f64, f64), size: Option<(f64, f64)>) -> Result<()> {
        use crate::platform::geometry::Rect;
        use objc2_foundation::MainThreadMarker;
        use tauri_nspanel::Panel as _;

        let mtm = MainThreadMarker::new().ok_or_else(|| {
            PlatformError::Failed("the panel was restored off the main thread".into())
        })?;
        let screens = Screens::read(mtm)
            .ok_or_else(|| PlatformError::Failed("no screen to restore against".into()))?;
        let ns = self.panel.as_panel();
        let frame = screens.top_left_of(ns.frame());
        let (width, height) = size.unwrap_or((frame.width, frame.height));
        ns.setFrame_display(
            screens.cocoa_of(Rect::new(origin.0, origin.1, width, height)),
            false,
        );
        Ok(())
    }

    /// The pointer, in logical points with a top-left origin.
    ///
    /// `NSEvent::mouseLocation` is in Cocoa's bottom-left-origin points, global across
    /// every display, with the origin at the *primary* screen's bottom-left. The flip is
    /// therefore against the primary screen's height, not the containing screen's —
    /// getting that wrong is what puts the panel on the wrong display.
    fn cursor_point(screens: &Screens) -> Option<(f64, f64)> {
        use objc2_app_kit::NSEvent;

        let point = NSEvent::mouseLocation();
        Some((point.x, screens.primary_max_y - point.y))
    }
}

/// Every display, in logical points with a top-left origin (`geometry`'s space), and the flip
/// between that and Cocoa's bottom-left one.
///
/// Read once per placement, so the screen a placement is chosen from and the flip that applies it
/// come from the same moment of a display reconfiguration.
struct Screens {
    /// The primary display's top edge in Cocoa's space. `screens()[0]` is the screen carrying the
    /// menu bar, whose frame origin is (0, 0) — the anchor of the global coordinate space, and so
    /// the height every frame flips against.
    primary_max_y: f64,
    /// Each display's `(frame, visibleFrame)`, primary first.
    all: Vec<(crate::platform::geometry::Rect, crate::platform::geometry::Rect)>,
}

impl Screens {
    fn read(mtm: objc2_foundation::MainThreadMarker) -> Option<Self> {
        use objc2_app_kit::NSScreen;

        let screens = NSScreen::screens(mtm);
        let primary = screens.iter().next()?.frame();
        let primary_max_y = primary.origin.y + primary.size.height;
        let all = screens
            .iter()
            .map(|screen| {
                (
                    super::windows::flipped(screen.frame(), primary_max_y),
                    super::windows::flipped(screen.visibleFrame(), primary_max_y),
                )
            })
            .collect();
        Some(Self { primary_max_y, all })
    }

    /// A Cocoa rect, in top-left points.
    fn top_left_of(&self, rect: objc2_foundation::NSRect) -> crate::platform::geometry::Rect {
        super::windows::flipped(rect, self.primary_max_y)
    }

    /// A top-left rect, in Cocoa's space: the same flip, which is its own inverse.
    fn cocoa_of(&self, rect: crate::platform::geometry::Rect) -> objc2_foundation::NSRect {
        use objc2_foundation::{NSPoint, NSRect, NSSize};

        NSRect::new(
            NSPoint::new(rect.x, self.primary_max_y - (rect.y + rect.height)),
            NSSize::new(rect.width, rect.height),
        )
    }

    /// Each display's full frame — what a point or a window is *on*.
    fn frames(&self) -> Vec<crate::platform::geometry::Rect> {
        self.all.iter().map(|(frame, _)| *frame).collect()
    }

    /// The usable area of display `index`.
    ///
    /// `visibleFrame` excludes the menu bar and the Dock — and on a notched display the
    /// menu bar is what the notch lives in, so excluding one excludes the other. `frame`
    /// includes both, which is how the panel ended up under the notch.
    fn visible(&self, index: usize) -> Option<crate::platform::geometry::Rect> {
        self.all.get(index).map(|(_, visible)| *visible)
    }

    /// The usable area of the screen with the keyboard focus (`mainScreen`).
    fn focused(
        &self,
        mtm: objc2_foundation::MainThreadMarker,
    ) -> Option<crate::platform::geometry::Rect> {
        objc2_app_kit::NSScreen::mainScreen(mtm)
            .map(|screen| self.top_left_of(screen.visibleFrame()))
    }
}

impl Panel for MacPanel {
    fn show(&self, at: PanelPosition) {
        use tauri_nspanel::Panel as _;

        // **Already up where the user is looking: only the keyboard.** `Surfaces` shows a visible
        // panel that is not in use — the user clicked into another app — and everything below was
        // measured on a panel going from hidden to shown: the clear-then-set of the Space flags,
        // `makeFirstResponder:contentView` (which would pull focus out of a field the user was in,
        // a rename say), and a placement that would move the panel out from under them. A panel
        // already on screen on the active Space needs none of it, so it is ordered front and made
        // key, and nothing else (re-check, 2026-10-26).
        let ns = self.panel.as_panel();
        if ns.isVisible() {
            if ns.isOnActiveSpace() && ns.screen().is_some() {
                ns.orderFrontRegardless();
                ns.makeKeyWindow();
                if super::save_dialog::keep_in_front() {
                    tracing::info!("a save dialog is open; put it back in front of the panel");
                }
                tracing::info!("panel already on screen on the active Space: made key, not moved");
                return;
            }
            // Up, but off the active Space or off every display: taken down first, so what follows
            // is the hidden-to-shown path the measurements below were made on.
            self.panel.hide();
        }

        if let Err(e) = self.reposition(at) {
            // A repositioning failure must not stop the panel appearing —
            // showing in the wrong place beats not showing.
            tracing::warn!("panel reposition failed, showing anyway: {e}");
        }

        // `show_and_make_key`, NOT `show`.
        //
        // This line was the opposite way round, with a comment claiming
        // `show_and_make_key` "activates the application and would defeat the
        // non-activating style mask". That is wrong, and it made the panel
        // unusable: it appeared, and then swallowed every keystroke because it
        // was never the key window. You could see your clipboard history and not
        // arrow through it.
        //
        // What the two actually do, read from tauri-nspanel c9ec213
        // (src/panel.rs:242 and :409):
        //
        //   show()              -> orderFrontRegardless
        //   show_and_make_key() -> makeFirstResponder:contentView
        //                          orderFrontRegardless
        //                          makeKeyWindow
        //
        // Neither calls `NSApp activate`, so neither can activate the app. Key
        // status and application activation are separate things, and keeping them
        // separate is the entire purpose of `NonactivatingPanel` (set in `build`):
        // the panel becomes key, takes the keyboard, and the app you were typing
        // in stays frontmost with its caret untouched. That is how Spotlight and
        // Raycast behave.
        //
        // `makeFirstResponder:contentView` is the half that matters for a webview
        // — without it the panel could be key while the WKWebView still saw
        // nothing.
        //
        // The automated gate could not catch this. It asserted the panel was
        // visible and that the frontmost app had not changed — both true of a
        // panel that ignores the keyboard. Proving the panel *accepts* keys needs
        // a human at a real keyboard, which is why STATUS.md's "what needs you"
        // asked for it and why the gate should not have been called retired.

        // Any show supersedes a Space repair still waiting from an earlier one: this show sets
        // the flags itself, on the next line, and owns them from here (`REPAIR_GENERATION`).
        REPAIR_GENERATION.with(|generation| generation.set(generation.get().wrapping_add(1)));

        // Re-assert the level and the collection behaviour immediately before ordering
        // the panel front. See `assert_space_flags` for why once is not enough.
        Self::assert_space_flags(&self.panel);

        self.panel.show_and_make_key();
        PANEL_WINDOW.store(ns.windowNumber(), std::sync::atomic::Ordering::SeqCst);

        // THE MEASUREMENT, and it exists because two guesses have now been wrong.
        //
        // `PANEL_LEVEL` 25 → 101 was the first, and it shipped and did not change the
        // symptom. The next guess should not be a third blind change: this line splits the
        // remaining causes into two that look identical to a user and completely different
        // in a log.
        //
        //   * `visible=true` and a frame inside the active screen's bounds → the panel IS
        //     on screen somewhere the user is looking, so it is BEHIND the full-screen
        //     window. That is z-order or Space membership, and since the level is 101 and
        //     the behaviour is re-asserted one line above, it means `CanJoinAllSpaces` does
        //     not reach a foreign full-screen Space at all. The fix then is not a window
        //     property — it is asking the window server for the Space, or accepting that a
        //     non-activating accessory window cannot enter one and activating briefly.
        //
        //   * `visible=false`, or a frame outside the active screen → the panel never
        //     appeared, or appeared somewhere invisible. Then the cause is upstream of
        //     z-order entirely: the hotkey, or `reposition` choosing a screen that is not
        //     the one hosting the full-screen app. Multi-display makes the second real —
        //     `reposition` picks the cursor's screen for `AtCursor`, and the pointer can
        //     easily be on a different display from the full-screen window.
        //
        // Logged at `info` so it reaches a shipped build's log without a debug flag,
        // because the only machine that can reproduce this is the user's.
        //
        // **WHAT IT ACTUALLY MEASURED, 2026-10-09.** Four shows against build `205ea44`,
        // all reading `visible=true level=101` with a stable frame, and the user confirmed
        // the panel appeared over a full-screen app. So the re-assert above is the fix and
        // this line is now a regression probe rather than a diagnosis: if the symptom ever
        // returns, the first question is whether these numbers still look like this.
        //
        // Where to read it: `~/Library/Logs/Dibs/dibs.log` (`diagnostics.rs`). Until that
        // file existed, `tracing` wrote only to stdout and every real launch discards stdout,
        // so this line went nowhere and the 2026-10-09 numbers above were captured by running
        // the bundle executable by hand with its output redirected. A diagnostic nobody can
        // read is worse than none, because it reads as covered.
        //
        // **The frame is the one it was shown at, since 2026-10-26.** Until then `reposition` went
        // through tao, which applies a move a moment *after* this line (see `reposition`), so the
        // numbers here — `on_active_space` included — described the frame the panel was leaving.
        // Read the 2026-10-22 report's (invisible on two 1× screens) with that in mind. Now in
        // points, top-left origin, beside the visible frame of the screen AppKit puts it on.
        let visible = ns.isVisible();
        // Whether the panel is in the Space the user is looking at. `false` here, with
        // `visible=true`, is the 2026-10-20 regression exactly: shown, but in another Space.
        let on_active_space = ns.isOnActiveSpace();
        // The display's scale: 1 on a standard-resolution screen, 2 on Retina. A panel
        // reported invisible on two 1× screens (2026-10-22) is why this is in the line.
        let scale = ns.backingScaleFactor();
        if !on_active_space {
            tracing::warn!(
                "panel shown outside the active Space — moving it to the active Space \
                 (see `bring_to_active_space`)"
            );
            // The outcome is logged when the window server answers, a moment later.
            Self::bring_to_active_space(&self.panel, true);
        }
        // Last, after any repair's own order-front: a save dialog open over the panel stays over
        // it (`save_dialog`, "In front of the panel").
        if super::save_dialog::keep_in_front() {
            tracing::info!("a save dialog is open; put it back in front of the panel");
        }
        match objc2_foundation::MainThreadMarker::new().and_then(Screens::read) {
            Some(screens) => {
                let frame = screens.top_left_of(ns.frame());
                let screen = ns
                    .screen()
                    .map(|screen| screens.top_left_of(screen.visibleFrame()));
                tracing::info!(
                    visible,
                    on_active_space,
                    scale,
                    level = ns.level(),
                    x = frame.x,
                    y = frame.y,
                    w = frame.width,
                    h = frame.height,
                    screen = ?screen,
                    "panel shown: if the user reports it hidden behind a full-screen app, \
                     these are the numbers that say which cause it is"
                )
            }
            None => tracing::info!(
                visible,
                on_active_space,
                scale,
                level = ns.level(),
                "panel shown, but its frame could not be read"
            ),
        }
    }

    fn hide(&self) {
        use tauri_nspanel::Panel as _;
        self.panel.hide();
    }

    fn is_visible(&self) -> bool {
        use tauri_nspanel::Panel as _;
        self.panel.is_visible()
    }

    /// Visible, on the active Space, on a screen, and Dibs holding the keyboard. A panel on a
    /// Space nobody is looking at, or off every display, cannot be typed into, so the chord shows
    /// it rather than hiding it. `screen` is `nil` for a window that is on no display.
    fn is_in_use(&self) -> bool {
        use tauri_nspanel::Panel as _;
        let ns = self.panel.as_panel();
        ns.isVisible() && ns.isOnActiveSpace() && ns.screen().is_some() && self.has_keyboard()
    }

    /// `NSApp.keyWindow` is one of Dibs's: the panel, or the save dialog or colour panel it
    /// opened. Not `isKeyWindow` on the panel alone — with either of those up, the chord then
    /// re-showed the panel instead of closing it.
    fn has_keyboard(&self) -> bool {
        objc2_foundation::MainThreadMarker::new().is_some_and(|mtm| {
            objc2_app_kit::NSApplication::sharedApplication(mtm)
                .keyWindow()
                // A sticky with the keyboard is not the hub in use (`stickies.rs`): the chord pressed
                // from one brings the hub back rather than hiding it.
                .is_some_and(|window| !super::stickies::is_sticky(&window))
        })
    }

    fn set_excluded_from_capture(&self, excluded: bool) {
        use objc2_app_kit::NSWindowSharingType;
        use tauri_nspanel::Panel as _;

        // Answers Maccy #1126/#1017: a clipboard history is precisely the window
        // you do not want in a screen share. Default-on in Dibs.
        let sharing = if excluded {
            NSWindowSharingType::None
        } else {
            NSWindowSharingType::ReadOnly
        };

        self.panel.as_panel().setSharingType(sharing);
    }

    fn is_key(&self) -> bool {
        use tauri_nspanel::Panel as _;
        self.panel.as_panel().isKeyWindow()
    }

    /// `orderFrontRegardless` — `show` without its `makeKeyWindow` and without the reposition,
    /// which the panel kept from the show it is coming back from — **but with `show`'s Space flags
    /// and its Space repair.** Kept open over a full-screen app, the bare order-front brought the
    /// panel back on the desktop's Space: a hidden every-Space panel is the one macOS drops from
    /// full-screen Spaces (`bring_to_active_space`), and the clear-then-set that keeps it in them
    /// runs on a show (`assert_space_flags`). So both run here, and the repair orders it front
    /// without the keyboard too (review, 2026-10-27).
    fn show_without_key(&self) {
        use tauri_nspanel::Panel as _;

        // As in `show`: this show owns the flags from here (`REPAIR_GENERATION`).
        REPAIR_GENERATION.with(|generation| generation.set(generation.get().wrapping_add(1)));
        Self::assert_space_flags(&self.panel);
        self.panel.show();
        PANEL_WINDOW.store(self.panel.as_panel().windowNumber(), std::sync::atomic::Ordering::SeqCst);
        if !self.panel.as_panel().isOnActiveSpace() {
            tracing::warn!(
                "panel brought back without the keyboard outside the active Space — moving it to \
                 the active Space (see `bring_to_active_space`)"
            );
            Self::bring_to_active_space(&self.panel, false);
        }
    }

    /// `makeKeyWindow` alone: key status without `NSApp activate`, the half of
    /// `show_and_make_key` a panel already on screen needs (see `show` on why the two differ).
    fn make_key(&self) {
        use tauri_nspanel::Panel as _;
        self.panel.make_key_window();
    }
}

/// Convert a Tauri window into a Dibs panel, or explain why not.
///
/// Kept separate from `MacPanel::new` so the failure is reportable at startup:
/// if this cannot succeed, the runtime choice is wrong and the app should say so
/// rather than presenting a focus-stealing window.
pub fn build(app: &tauri::AppHandle, label: &str) -> Result<MacPanel> {
    let window = app
        .get_webview_window(label)
        .ok_or_else(|| PlatformError::Failed(format!("window `{label}` not found")))?;

    MacPanel::new(window)
}

// Deliberately no unit tests: every method here requires a live NSApplication
// and a main thread, so a `cargo test` process cannot exercise them. This
// module's correctness is established by the manual acceptance gate in the P0
// plan (Task 4 Step 5) — the one that checks TextEdit's caret survives.
