//! Window lifecycle, one entry per surface.
//!
//! Every surface's window is created at startup and kept warm; showing one is a
//! `Panel::show`, never a construction. That is what buys the sub-300ms
//! keypress-to-cursor budget for Ask (spec §8.1) — building a webview on demand
//! could never hit it.

use crate::contracts::SurfaceId;
use crate::platform::{Panel, PanelPosition};
use crate::settings::Settings;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::AppHandle;

/// How soon after a show a second press of the chord closes a panel that holds the keyboard
/// where the user cannot see it (`Surfaces::toggle`). Two seconds covers the Space repair's own
/// wait (a second) and a person's "it did not come up, press again".
const SECOND_PRESS: Duration = Duration::from_secs(2);

/// Which hub mode a surface's hotkey should land in.
///
/// The clipboard window is the hub; Ask and the launcher are modes inside it. So
/// the three surface hotkeys are three doors into one room, which is how Tuna
/// describes its own modes — *"not four separate apps, four ways into the same
/// command system"*.
///
/// `Clipboard` returns `None` rather than `Some("clips")` on purpose: its hotkey
/// means "show the hub", not "show the hub and reset it". Pressing ⌘⇧M twice must
/// not throw away a mode the user switched to with ⌘2.
///
/// `Settings` returns `None` because it is not a *mode* — it is a pane over the
/// modes, requested through the payload's `pane` field instead. The distinction is
/// the hub's information architecture: the mode tabs are the four places your
/// **content** lives, and Settings, Permissions, Tour and About are screens about
/// the **application**. Making Settings a fifth tab would also have cost another
/// ⌘<digit> from the numeric paste range, which is down to five already.
pub fn hub_mode_for(surface: SurfaceId) -> Option<&'static str> {
    match surface {
        SurfaceId::Clipboard | SurfaceId::Settings => None,
        SurfaceId::Ask => Some("ask"),
    }
}

/// Show the hub with its Settings pane open.
///
/// **There is no settings window any more.** It was an ordinary decorated window,
/// and it is gone because the user asked for the simpler thing: "it would be more
/// ideal if it opened in the same window that we do everything else in. we should
/// never have it more complex or less UX than we need to." Everything that was in it
/// is a pane of the hub now, alongside the Tour and Permissions screens.
///
/// That retires a bug *class*, not a bug. A separate window had to become the
/// frontmost window of an app that deliberately never activates, and it failed at
/// that twice for unrelated reasons:
///
/// 1. Under `ActivationPolicy::Accessory` the app cannot become active, so a window
///    it ordered front still sat below the frontmost application's, and `set_focus`
///    could not lift it past them.
/// 2. With that fixed, the window opened *underneath the panel it was launched
///    from*: the panel is `alwaysOnTop` and 860×800, a floating panel outranks any
///    ordinary window, and it covered all but a margin of the 900×700 window.
///
/// Both produced the identical symptom — "when we click 'settings', nothing opens" —
/// and in both cases nothing had failed, so nothing was logged. A pane inside the
/// panel cannot be behind the panel, and needs no activation policy at all.
///
/// The status-item route is the one that must keep working whatever else breaks: a
/// status item can be invisible for at least three reasons the app cannot detect —
/// under a MacBook's notch on a crowded menu bar (macOS does not reflow items around
/// it), swallowed by a menu-bar manager, or `general.showInStatusBar` simply off —
/// and each left the user unable to reach the setting that would have fixed it.
///
/// `pane` names the screen to land on (`"permissions"`, `"tour"`, or a settings
/// section name); `None` lets the hub choose, which on a first run is the Tour.
pub fn open_settings(
    app: &AppHandle,
    panels: &Surfaces,
    settings: &Settings,
    pane: Option<&str>,
) {
    // `show`, never `toggle`: "open settings" must not mean "close the window" when
    // the panel already happens to be up.
    let newly_shown = panels.show(SurfaceId::Clipboard, position_from_settings(settings));

    // Emitted unconditionally, because the pane request *is* the message and a panel
    // that was already visible still has to hear it. This is the same shape as the
    // mode requests — one event, one payload, and the webview decides what to render.
    crate::ipc::events::emit_surface_shown_with_pane(
        app,
        SurfaceId::Clipboard.label(),
        None,
        Some(pane.unwrap_or("settings")),
    );

    tracing::info!(
        pane = pane.unwrap_or("settings"),
        newly_shown,
        "settings pane requested"
    );
}

/// The setting that puts the Tour in front of the user unasked, on a first run.
pub const TOUR_ON_LAUNCH: &str = "general.showTourOnLaunch";

/// The pane name the hub reads as the Tour.
pub const TOUR_PANE: &str = "tour";

/// A pane the hub asked for before its page could listen — the first-run Tour.
///
/// Setup used to open the Tour with [`open_settings`], whose `surface:shown` is emitted while
/// setup is still running: before the webview has subscribed to anything, so the event reached
/// no listener and was dropped. And the flag was spent in the same breath, so the Tour never
/// opened on any launch at all. Rust holds the request here instead, and the page asks for it
/// when it mounts (`take_pending_pane`) — which cannot be answered before setup has returned,
/// because commands are handled on the event loop and setup runs before the loop starts.
#[derive(Debug, Default)]
pub struct PendingPane(std::sync::Mutex<Option<String>>);

impl PendingPane {
    /// Hold `pane` for the page to take, replacing any held before.
    pub fn hold(&self, pane: &str) {
        *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(pane.to_owned());
    }

    /// The held pane, once; then `None`.
    pub fn take(&self) -> Option<String> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()
    }
}

/// Whether this launch puts the first-run Tour in front of the user: [`TOUR_ON_LAUNCH`], on by
/// default.
///
/// **Not while `settings.json` could not be read** (`Settings::unreadable`). The flag then reads as
/// its default, on, so a user of weeks was shown the first-run Tour — and the Tour's
/// acknowledgement ([`spend_tour_flag`]) then wrote a new `settings.json`, which the safe mode
/// leaves to the user's first change of a setting (`settings::store`). Where stab-fix-updater's
/// safe mode and stab-fix-ui's held Tour met; the login item stands down for the same reason
/// (`login_item`).
pub fn tour_due_at_launch(settings: &Settings) -> bool {
    settings.unreadable().is_none() && settings.get_bool(TOUR_ON_LAUNCH).unwrap_or(true)
}

/// Spend the Tour's first-run flag — when the page says the Tour is on screen (`tour_shown`).
///
/// The flag means "put the tour in front of the user unasked", and only showing it pays that.
/// Clearing it when the request was *made* is what lost the Tour for good when the request was
/// dropped; clearing it when the page *took* the request would lose it to a Tour that then failed
/// to draw. So the page acknowledges it once the Tour has mounted. A failed write is not fatal —
/// the Tour appears again next launch, which is the old behaviour rather than a broken one.
pub fn spend_tour_flag(settings: &Settings) {
    if let Err(e) = settings.set(TOUR_ON_LAUNCH, false.into()) {
        tracing::warn!("could not record that the tour was shown: {e}");
    }
}

/// Told when a visible surface is hidden. `lib.rs` turns it into `surface:hidden`, which is
/// where the hub empties its search field (the user's "fresh on every reopen", 2026-10-26).
pub type HiddenListener = Arc<dyn Fn(SurfaceId) + Send + Sync>;

pub struct Surfaces {
    panels: HashMap<SurfaceId, Arc<dyn Panel>>,
    on_hidden: Option<HiddenListener>,
    /// The last surface shown here, and when.
    last_shown: Mutex<Option<(SurfaceId, Instant)>>,
}

impl Surfaces {
    pub fn new() -> Self {
        Self {
            panels: HashMap::new(),
            on_hidden: None,
            last_shown: Mutex::new(None),
        }
    }

    pub fn register(&mut self, id: SurfaceId, panel: Arc<dyn Panel>) {
        self.panels.insert(id, panel);
    }

    /// Call `listener` every time a surface that was on screen is hidden, by any route here.
    ///
    /// Here rather than at each caller because there are eight of them — the hotkey, double
    /// tap, the status item, paste, ⎋, Reveal log, the permission request — and the reset
    /// it drives has to happen on all of them. **A hide, not a show**, and that is the
    /// review's finding: `open_settings` sends `surface:shown` to a panel that is already up,
    /// so a reset on show emptied the field the user was typing in when they chose
    /// Settings… from the menu bar, and saved a half-typed rename on the way.
    pub fn on_hidden(&mut self, listener: HiddenListener) {
        self.on_hidden = Some(listener);
    }

    /// Hide `panel` if it is on screen, and say so.
    fn hide_visible(&self, id: SurfaceId, panel: &Arc<dyn Panel>) {
        if !panel.is_visible() {
            return;
        }
        panel.hide();
        if let Some(listener) = &self.on_hidden {
            listener(id);
        }
    }

    pub fn get(&self, id: SurfaceId) -> Option<&Arc<dyn Panel>> {
        self.panels.get(&id)
    }

    /// Show the surface, or hide it if the user is using it — what a global hotkey should do.
    ///
    /// **In use, not merely visible** ([`Panel::is_in_use`]). The panel stays up when the user
    /// clicks into another application, and the chord used to read that as "open, so close it":
    /// the press meant to bring the panel back hid it, and a second press was needed. Only a
    /// panel with the keyboard, on the Space the user is looking at, is closed; any other is
    /// shown again, which places it and gives it the keyboard.
    ///
    /// Also hides any *other* visible surface first: two overlay panels on
    /// screen at once is never what the user meant, and the second one would
    /// steal key status from the first.
    ///
    /// **And a second press closes a panel left out of sight.** A show whose Space repair did not
    /// land leaves the panel visible and holding the keyboard on a Space the user is not looking
    /// at: not in use, so every press re-showed it and none could close it (re-check,
    /// 2026-10-26). The first press after that still tries again; a second within
    /// [`SECOND_PRESS`] of a show closes it.
    ///
    /// Returns **true when the panel is now visible**. Callers need to know which
    /// half happened, and the bug that made this a `bool` is worth recording: the
    /// hotkey handler toggled and then announced a hub mode unconditionally, so
    /// ⌥Space pressed to *dismiss* the hub still asked it to switch to Ask mode on
    /// the way out — and the next show landed in Ask rather than where the user
    /// had been. "Toggle" is two operations, and a caller that cannot tell them
    /// apart will eventually attribute a side effect to the wrong one.
    pub fn toggle(&self, id: SurfaceId, at: PanelPosition) -> bool {
        self.toggle_at(id, at, Instant::now())
    }

    /// [`Self::toggle`] at `now`, so a test can say when the presses come.
    fn toggle_at(&self, id: SurfaceId, at: PanelPosition, now: Instant) -> bool {
        let Some(panel) = self.panels.get(&id) else {
            tracing::warn!("no panel registered for {id:?}");
            return false;
        };

        if panel.is_in_use() || self.left_out_of_sight(id, panel, now) {
            self.hide_visible(id, panel);
            return false;
        }

        for (other_id, other) in &self.panels {
            if *other_id != id {
                self.hide_visible(*other_id, other);
            }
        }

        panel.show(at);
        self.shown(id, now);
        true
    }

    /// Visible and holding the keyboard but not in use, within [`SECOND_PRESS`] of being shown.
    fn left_out_of_sight(&self, id: SurfaceId, panel: &Arc<dyn Panel>, now: Instant) -> bool {
        let recent = self
            .last_shown
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some_and(|(shown, at)| {
                shown == id && now.saturating_duration_since(at) < SECOND_PRESS
            });
        recent && panel.is_visible() && panel.has_keyboard()
    }

    fn shown(&self, id: SurfaceId, now: Instant) {
        *self
            .last_shown
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((id, now));
    }

    /// Show the surface unless the user is already using it, and leave it alone if they are.
    ///
    /// Returns **true when this call showed it** — put it on screen, or brought back one that was
    /// up without the keyboard ([`Panel::is_in_use`]). Settings… from the menu bar on a panel the
    /// user had clicked away from used to send the pane to a window that could not be typed into.
    /// Distinct from [`Self::toggle`] because "open the Settings pane" must not close the window
    /// when the panel is already up — a toggle there would make the Settings button
    /// dismiss the app every second press.
    pub fn show(&self, id: SurfaceId, at: PanelPosition) -> bool {
        let Some(panel) = self.panels.get(&id) else {
            tracing::warn!("no panel registered for {id:?}");
            return false;
        };

        if panel.is_in_use() {
            return false;
        }

        // The same courtesy `toggle` extends: two overlay panels on screen at once is
        // never what the user meant, and the second steals key status from the first.
        for (other_id, other) in &self.panels {
            if *other_id != id {
                self.hide_visible(*other_id, other);
            }
        }

        panel.show(at);
        self.shown(id, Instant::now());
        true
    }

    pub fn hide(&self, id: SurfaceId) {
        if let Some(panel) = self.panels.get(&id) {
            self.hide_visible(id, panel);
        }
    }

    pub fn hide_all(&self) {
        for (id, panel) in &self.panels {
            self.hide_visible(*id, panel);
        }
    }

    /// Apply the screen-capture exclusion setting to every surface.
    ///
    /// Called at startup and whenever the setting changes, so a clipboard
    /// history never appears in a screen share by default (Maccy #1126/#1017).
    pub fn apply_capture_exclusion(&self, settings: &Settings) {
        let excluded = settings
            .get_bool("privacy.excludeFromScreenCapture")
            .unwrap_or(true);
        for panel in self.panels.values() {
            panel.set_excluded_from_capture(excluded);
        }
    }
}

impl Default for Surfaces {
    fn default() -> Self {
        Self::new()
    }
}

/// Resolve the configured popup position.
pub fn position_from_settings(settings: &Settings) -> PanelPosition {
    match settings.get_str("appearance.popupAt").as_deref() {
        Some("cursor") => PanelPosition::AtCursor,
        Some("screenCenter") => PanelPosition::ScreenCenter,
        Some("windowCenter") => PanelPosition::WindowCenter,
        Some("menuBarIcon") => PanelPosition::MenuBarIcon,
        // `lastPosition` is the shipped default: leave the panel where the user
        // dragged it.
        _ => PanelPosition::LastPosition,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::fake::FakePanel;

    fn settings_in_a_temp_dir() -> (tempfile::TempDir, Settings) {
        let dir = tempfile::tempdir().expect("temp dir");
        let settings = Settings::load(dir.path());
        (dir, settings)
    }

    /// The Tour on a first run, and not in the safe mode: there the flag reads as its default,
    /// and the Tour's acknowledgement would be the write the safe mode leaves to the user.
    #[test]
    fn the_tour_is_due_on_a_first_run_and_not_while_settings_cannot_be_read() {
        let (_dir, first_run) = settings_in_a_temp_dir();
        assert!(tour_due_at_launch(&first_run));
        spend_tour_flag(&first_run);
        assert!(!tour_due_at_launch(&first_run), "the control: a spent flag holds it back too");

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("settings.json"), b"{\"general.showTourOnLaunch\": false,}").unwrap();
        let unreadable = Settings::load(dir.path());
        assert!(unreadable.unreadable().is_some(), "the premise");
        assert_eq!(unreadable.get_bool(TOUR_ON_LAUNCH), Some(true), "the premise: it reads as its default");
        assert!(!tour_due_at_launch(&unreadable), "a user of weeks was shown the first-run Tour");
        assert!(!dir.path().join("settings.json").exists(), "nothing is written");
    }

    #[test]
    fn a_held_pane_is_handed_over_once() {
        // The page asks on every mount; a pane it has already drawn must not come back.
        let pending = PendingPane::default();
        assert_eq!(pending.take(), None);

        pending.hold(TOUR_PANE);
        assert_eq!(pending.take().as_deref(), Some(TOUR_PANE));
        assert_eq!(pending.take(), None);
    }

    #[test]
    fn the_tour_flag_outlives_the_hold_and_the_take_and_is_spent_by_the_ack() {
        // Spending it when the request was made lost the Tour for good: the request was an
        // event setup emitted before the page could listen. Spending it when the page took the
        // request would lose it to a Tour that then failed to draw. Only the ack spends it.
        let (_dir, settings) = settings_in_a_temp_dir();
        let pending = PendingPane::default();
        pending.hold(TOUR_PANE);
        assert_eq!(settings.get_bool(TOUR_ON_LAUNCH), Some(true), "the schema ships it on");

        assert_eq!(pending.take().as_deref(), Some(TOUR_PANE));
        assert_eq!(settings.get_bool(TOUR_ON_LAUNCH), Some(true), "taken, not yet shown");

        spend_tour_flag(&settings);
        assert_eq!(settings.get_bool(TOUR_ON_LAUNCH), Some(false));
    }

    fn surfaces_with_two() -> (Surfaces, Arc<FakePanel>, Arc<FakePanel>) {
        let clip = Arc::new(FakePanel::new());
        let ask = Arc::new(FakePanel::new());
        let mut s = Surfaces::new();
        s.register(SurfaceId::Clipboard, clip.clone());
        s.register(SurfaceId::Ask, ask.clone());
        (s, clip, ask)
    }

    #[test]
    fn toggle_shows_then_hides() {
        let (s, clip, _ask) = surfaces_with_two();

        s.toggle(SurfaceId::Clipboard, PanelPosition::ScreenCenter);
        assert!(clip.is_visible());

        s.toggle(SurfaceId::Clipboard, PanelPosition::ScreenCenter);
        assert!(!clip.is_visible());
    }

    #[test]
    fn showing_one_surface_hides_another_that_was_open() {
        // Two overlay panels at once is never intended, and the second would
        // take key status from the first — so typing would go to the wrong one.
        let (s, clip, ask) = surfaces_with_two();

        s.toggle(SurfaceId::Clipboard, PanelPosition::ScreenCenter);
        s.toggle(SurfaceId::Ask, PanelPosition::ScreenCenter);

        assert!(ask.is_visible());
        assert!(!clip.is_visible(), "the clipboard panel should have closed");
    }

    #[test]
    fn toggling_an_unregistered_surface_is_a_no_op_rather_than_a_panic() {
        // Settings has no panel until it is built; pressing its hotkey must not
        // take the app down.
        let (s, _clip, _ask) = surfaces_with_two();
        s.toggle(SurfaceId::Settings, PanelPosition::ScreenCenter);
    }

    /// Every route that takes a visible panel off screen is heard, once, and a hide of a
    /// panel already hidden is not — it would empty the field of a panel nobody closed.
    #[test]
    fn every_hide_of_a_visible_surface_is_announced_once() {
        let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (mut s, _clip, _ask) = surfaces_with_two();
        let sink = heard.clone();
        s.on_hidden(Arc::new(move |id| sink.lock().unwrap().push(id)));
        let take = || std::mem::take(&mut *heard.lock().unwrap());

        // The control: showing announces nothing.
        s.toggle(SurfaceId::Clipboard, PanelPosition::ScreenCenter);
        assert_eq!(take(), vec![]);

        // Toggle off.
        s.toggle(SurfaceId::Clipboard, PanelPosition::ScreenCenter);
        assert_eq!(take(), vec![SurfaceId::Clipboard]);

        // `hide` of a panel already hidden: nothing.
        s.hide(SurfaceId::Clipboard);
        assert_eq!(take(), vec![]);

        // `hide`, and `hide_all`, of a visible one.
        s.show(SurfaceId::Clipboard, PanelPosition::ScreenCenter);
        s.hide(SurfaceId::Clipboard);
        assert_eq!(take(), vec![SurfaceId::Clipboard]);
        s.show(SurfaceId::Clipboard, PanelPosition::ScreenCenter);
        s.hide_all();
        assert_eq!(take(), vec![SurfaceId::Clipboard]);

        // Showing one surface hides the other, and that is a hide too.
        s.show(SurfaceId::Clipboard, PanelPosition::ScreenCenter);
        s.toggle(SurfaceId::Ask, PanelPosition::ScreenCenter);
        assert_eq!(take(), vec![SurfaceId::Clipboard]);

        // `show` of a panel already up — `open_settings` on an open hub — hides nothing.
        s.show(SurfaceId::Ask, PanelPosition::ScreenCenter);
        assert_eq!(take(), vec![]);
    }

    /// The chord on a panel the user clicked away from brings it back rather than closing it. It
    /// used to close it — visible was read as in use — so the first press hid the panel the user
    /// was reaching for and a second was needed (review, 2026-10-26).
    #[test]
    fn the_chord_brings_back_a_panel_the_user_clicked_away_from_rather_than_hiding_it() {
        let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (mut s, clip, _ask) = surfaces_with_two();
        let sink = heard.clone();
        s.on_hidden(Arc::new(move |id| sink.lock().unwrap().push(id)));

        assert!(s.toggle(SurfaceId::Clipboard, PanelPosition::AtCursor));
        // The user clicks into another application. The panel stays on screen without the keyboard.
        clip.lose_key();
        assert!(clip.is_visible() && !clip.is_in_use());

        assert!(
            s.toggle(SurfaceId::Clipboard, PanelPosition::AtCursor),
            "the press should bring the panel back, not hide it"
        );
        assert!(clip.is_in_use());
        assert_eq!(clip.shown_at().len(), 2, "shown again, so it is placed and takes the keyboard");
        assert!(
            heard.lock().unwrap().is_empty(),
            "nothing was hidden, so nothing may announce a hide (it empties the search field)"
        );

        // With the keyboard back, the next press closes it, as it always did.
        assert!(!s.toggle(SurfaceId::Clipboard, PanelPosition::AtCursor));
        assert!(!clip.is_visible());
    }

    /// `show` is what Settings… from the menu bar uses. On a panel that is up without the keyboard
    /// it has to give the keyboard back, or the pane opens in a window nobody can type into; on a
    /// panel in use it must do nothing.
    #[test]
    fn show_gives_the_keyboard_back_to_a_panel_that_is_up_but_not_in_use() {
        let (s, clip, _ask) = surfaces_with_two();
        assert!(s.show(SurfaceId::Clipboard, PanelPosition::ScreenCenter));
        clip.lose_key();

        assert!(s.show(SurfaceId::Clipboard, PanelPosition::ScreenCenter));
        assert!(clip.is_in_use());
        assert_eq!(clip.shown_at().len(), 2);

        // The control: in use, so left alone.
        assert!(!s.show(SurfaceId::Clipboard, PanelPosition::ScreenCenter));
        assert_eq!(clip.shown_at().len(), 2);
    }

    /// A show whose Space repair did not land leaves the panel visible and holding the keyboard
    /// where the user cannot see it. Every press re-showed it and none could close it; now the
    /// first press after a while tries again, and a second soon after a show closes it.
    #[test]
    fn a_second_press_closes_a_panel_left_holding_the_keyboard_out_of_sight() {
        let (s, clip, _ask) = surfaces_with_two();
        let t0 = Instant::now();
        assert!(s.toggle_at(SurfaceId::Clipboard, PanelPosition::AtCursor, t0));
        clip.leave_the_active_space();
        assert!(clip.is_visible() && clip.has_keyboard() && !clip.is_in_use());

        // Long after: one more attempt to bring it, which is a show.
        let later = t0 + Duration::from_secs(10);
        assert!(s.toggle_at(SurfaceId::Clipboard, PanelPosition::AtCursor, later));
        clip.leave_the_active_space();

        // A second press inside the window closes it.
        let soon = later + Duration::from_secs(1);
        assert!(!s.toggle_at(SurfaceId::Clipboard, PanelPosition::AtCursor, soon));
        assert!(!clip.is_visible());
    }

    /// The control for the rule above: a panel the user clicked away from has lost the keyboard,
    /// so a quick press still brings it back rather than closing it.
    #[test]
    fn a_quick_press_after_a_click_away_still_brings_the_panel_back() {
        let (s, clip, _ask) = surfaces_with_two();
        let t0 = Instant::now();
        assert!(s.toggle_at(SurfaceId::Clipboard, PanelPosition::AtCursor, t0));
        clip.lose_key();
        let soon = t0 + Duration::from_millis(500);
        assert!(s.toggle_at(SurfaceId::Clipboard, PanelPosition::AtCursor, soon));
        assert!(clip.is_in_use());
    }

    #[test]
    fn hide_all_closes_every_surface() {
        let (s, clip, ask) = surfaces_with_two();
        s.toggle(SurfaceId::Clipboard, PanelPosition::ScreenCenter);

        s.hide_all();

        assert!(!clip.is_visible());
        assert!(!ask.is_visible());
    }

    #[test]
    fn capture_exclusion_defaults_to_on() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        let (s, clip, ask) = surfaces_with_two();

        s.apply_capture_exclusion(&settings);

        // Default-on: a clipboard history is exactly the window you do not want
        // in a screen share.
        assert!(clip.is_excluded_from_capture());
        assert!(ask.is_excluded_from_capture());
    }

    #[test]
    fn position_defaults_to_the_cursor() {
        // Maccy's default, and the user's explicit ask: "the default window location
        // should be where the mouse cursor is, like Maccy". It was `LastPosition`.
        //
        // Whatever this returns, `MacPanel::reposition` clamps the window fully inside
        // the screen's visible frame — including for `LastPosition`, which used to return
        // early and leave a window wherever it had been dragged.
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        assert_eq!(position_from_settings(&settings), PanelPosition::AtCursor);
    }

    #[test]
    fn position_reflects_the_setting() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        settings
            .set("appearance.popupAt", serde_json::json!("cursor"))
            .unwrap();
        assert_eq!(position_from_settings(&settings), PanelPosition::AtCursor);
    }
}
