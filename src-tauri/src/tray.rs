//! Menu bar presence.
//!
//! Dibs is an accessory app: no Dock icon, a tray icon, and windows that only
//! appear on a hotkey. The tray is the only always-visible affordance, so it
//! carries the escape hatches — pause, clear, quit — that a user reaches for when
//! something is wrong and the hotkey is exactly what they distrust.

use crate::contracts::SurfaceId;
use crate::settings::Settings;
use crate::surfaces::{self, Surfaces};
use crate::tray_icon;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tauri::tray::{TrayIcon, TrayIconBuilder};
use tauri::AppHandle;

/// The preference that holds the pause across launches.
///
/// `true` means paused. Declared here rather than in the caller because this
/// file is the only writer, and `capture/filter.rs` sets the precedent of the
/// module that honours a key owning its name.
pub const KEY_CAPTURE_PAUSED: &str = "clipboard.capturePaused";

/// Whether capture is paused — the in-process mirror of [`KEY_CAPTURE_PAUSED`].
///
/// [`paused_in`] is the answer. This flag is what [`is_paused`] can return with
/// no `Settings` in hand, and it is refreshed from the key by [`refresh_paused`]
/// on every poller tick, so it converges within one interval rather than
/// standing on whatever the last writer happened to store.
///
/// A global rather than a field because every writer is in this file — the
/// tray's pause item, the startup restore, that per-tick refresh, and this
/// file's own tests — and threading a handle to each of them buys
/// nothing. Those four are the whole list, and `rg -n 'set_paused'` over
/// `src-tauri/` and `src/` is how to check it: a name here without a call site
/// there is the defect DIBS-051 criterion 6 exists to catch, and the wording this
/// replaced had two. The settings pane is not among them — it moves
/// [`KEY_CAPTURE_PAUSED`], which is the state, rather than this mirror of it.
static PAUSED: AtomicBool = AtomicBool::new(false);

/// The mirror. Correct to within one poller tick; see [`paused_in`] for the
/// answer that is correct now.
pub fn is_paused() -> bool {
    PAUSED.load(Ordering::Relaxed)
}

/// Move the mirror without persisting. Every caller that means "the user asked
/// for this" wants [`set_paused_persisted`] instead — a pause that is only in
/// memory is the defect TKT-004 is about.
pub fn set_paused(paused: bool) {
    PAUSED.store(paused, Ordering::Relaxed);
}

/// Whether capture is paused, according to the stored preference.
///
/// A plain read, so the Privacy pane and the tray reach the poller through the
/// same place and neither needs the other to have run.
pub fn paused_in(settings: &Settings) -> bool {
    settings.get_bool(KEY_CAPTURE_PAUSED).unwrap_or(false)
}

/// The poller's pause predicate: the stored preference, read fresh every tick,
/// with [`is_paused`]'s mirror brought along.
///
/// Reading the key per tick rather than caching it is what makes the Privacy
/// checkbox work while the app is running. The alternative — a cached flag that
/// only the tray updates — is a control whose effect waits for a relaunch, which
/// is `AGENTS.md` §1.1's first named example.
pub fn refresh_paused(settings: &Settings) -> bool {
    let paused = paused_in(settings);
    set_paused(paused);
    paused
}

/// Adopt the stored pause at startup, before the tray or the poller exist.
///
/// Returns the value so the caller can log it: Dibs launching paused
/// must say so somewhere, and until the panel does (`DIBS-051` criterion 7) the
/// tray label and this line are the only places it is said.
pub fn restore_paused(settings: &Settings) -> bool {
    let paused = paused_in(settings);
    set_paused(paused);
    paused
}

/// Pause or resume, and remember it.
///
/// Writes the mirror first so an in-process reader is never behind the user, and
/// treats a failed write as non-fatal: a disk that cannot take the preference is
/// no reason to refuse the pause the user just asked for. It is logged at `warn`
/// because the cost is silent — the pause works now and is gone after a quit,
/// which is exactly the defect this key exists to fix. "Works now" outlasts the
/// mirror only because `Settings::set` publishes the key before persisting it: the
/// poller re-reads the key every tick (`refresh_paused`), and
/// `a_pause_the_disk_refused_to_save_still_pauses_capture_on_the_next_tick` pins it.
pub fn set_paused_persisted(settings: &Settings, paused: bool) {
    set_paused(paused);
    if let Err(e) = settings.set(KEY_CAPTURE_PAUSED, paused.into()) {
        tracing::warn!("could not remember that capture is {paused}: {e}");
    }
}

/// The pause item's title, derived from state rather than toggled in place.
///
/// Named so that the launch-after-a-paused-quit case is assertable without a
/// window server: `a_pause_survives_a_relaunch` reads this through the same
/// expression `build` uses.
fn pause_label(paused: bool) -> &'static str {
    if paused {
        "Resume capturing"
    } else {
        "Pause capturing"
    }
}

const ID_OPEN: &str = "tray.open";
const ID_ASK: &str = "tray.ask";
const ID_SETTINGS: &str = "tray.settings";
const ID_PAUSE: &str = "tray.pause";
const ID_CLEAR: &str = "tray.clear";
const ID_QUIT: &str = "tray.quit";

/// The live pause item, so any writer of the key can retitle it.
///
/// In Tauri's managed state rather than a `static` or a global: `TrayIcon` exposes no
/// `menu()` getter in 2.11.5, so the item cannot be looked up by id after the fact, and
/// `app.manage` is the framework's own answer for "one handle, reachable from a command".
struct TrayPauseItem(MenuItem<tauri::Wry>);

/// Retitle the pause item from the current state.
///
/// `pub` because the key has **two** production writers and only one of them is in this
/// file. The tray's own click arm is one; the Privacy pane is the other, and it reaches
/// the store through `ipc::commands::set_setting` with no handle to this menu. Until
/// this existed, a pause toggled from the pane left the menu bar reading the opposite of
/// the truth — and after `build` began reading the stored key, "the opposite of the
/// truth" includes **"Resume capturing" while capture is recording**, which is the one
/// direction a privacy control's label must never fail in.
///
/// Silent when there is no tray item: running without a menu bar icon is a supported
/// configuration (`build` returns `None` for it, before it manages anything), so an
/// absent handle is not an error. A `set_text` failure is logged and swallowed — the
/// state is already persisted by the time this runs, and unwinding a pause because the
/// menu bar refused a string would be the worse outcome.
pub fn retitle_pause_item(app: &AppHandle, paused: bool) {
    use tauri::Manager as _;
    let Some(item) = app.try_state::<TrayPauseItem>() else { return };
    if let Err(err) = item.0.set_text(pause_label(paused)) {
        tracing::warn!("tray pause item kept its old title: {err}");
    }
}

/// The menu and its "Ask AI" item, so the `ai.enabled` switch can add or remove it.
///
/// Managed state for the same reason as [`TrayPauseItem`]: `TrayIcon` has no `menu()`
/// getter, so the handles have to be kept from the moment they are built. `shown` is
/// tracked here rather than asked of the menu, because `remove` of an item that is not
/// present is an error and `insert` of one that is would draw it twice.
struct TrayAskItem {
    menu: Menu<tauri::Wry>,
    item: MenuItem<tauri::Wry>,
    shown: std::sync::Mutex<bool>,
}

/// Where "Ask AI" sits when it is shown: directly under "Clipboard history".
const ASK_ITEM_POSITION: usize = 1;

/// Draw the status item's "Ask AI" entry, or take it away.
///
/// Called by `set_setting` when `ai.enabled` moves. Removed rather than disabled: a
/// greyed "Ask AI" is still a control for a surface that is off, and AGENTS.md §1.1 asks
/// for it not to be drawn. `insert`/`remove` mutate the one existing menu rather than
/// replacing it with `set_menu`, which is the call this file's pause item avoids for
/// fear of a vanished menu — and they are unverified without a window server all the
/// same, which is why the click handler re-checks the switch through [`mode_for_item`]
/// and does not depend on this having worked. A failure is logged and swallowed: the
/// switch is already persisted, and the click path is the guard.
pub fn show_ask_item(app: &AppHandle, on: bool) {
    use tauri::Manager as _;
    let Some(ask) = app.try_state::<TrayAskItem>() else { return };
    let mut shown = ask.shown.lock().unwrap();
    if *shown == on {
        return;
    }
    let result = if on {
        ask.menu.insert(&ask.item, ASK_ITEM_POSITION)
    } else {
        ask.menu.remove(&ask.item)
    };
    match result {
        Ok(()) => *shown = on,
        Err(err) => tracing::warn!("tray: could not {} Ask AI: {err}", if on { "add" } else { "remove" }),
    }
}

/// The stickies' item, kept so `show_stickies_item` can put it back — the "Ask AI" pattern.
struct TrayStickiesItem {
    menu: Menu<tauri::Wry>,
    item: MenuItem<tauri::Wry>,
    shown: std::sync::Mutex<bool>,
}

/// Whether the stickies' item is drawn: while Stickies are on (`stickies.enabled`). It is the door
/// that makes a new sticky when there are none, and with the switch off nothing may make one.
fn stickies_item_wanted(settings: &Settings) -> bool {
    crate::stickies::commands::stickies_on(settings)
}

/// Where the stickies' item goes: under "Clipboard history", and under "Ask AI" when that is drawn.
fn stickies_item_position(ask_shown: bool) -> usize {
    ASK_ITEM_POSITION + usize::from(ask_shown)
}

/// Draw the stickies' item, or take it away — removed rather than disabled, as [`show_ask_item`]
/// does, for the same reason. Called by `stickies::commands::switched` when `stickies.enabled`
/// moves. "Ask AI"'s lock is held across the insert, so it cannot move between the position read
/// and the insert (`show_ask_item` takes only its own). A failure is logged: the click path
/// (`tray_clicked`) re-checks the switch and says why, so a stale item never silently does nothing.
pub fn show_stickies_item(app: &AppHandle, on: bool) {
    use tauri::Manager as _;
    let Some(stickies) = app.try_state::<TrayStickiesItem>() else { return };
    let mut shown = stickies.shown.lock().unwrap();
    if *shown == on {
        return;
    }
    let result = if on {
        let ask = app.try_state::<TrayAskItem>();
        let ask_shown = ask.as_ref().map(|ask| ask.shown.lock().unwrap());
        stickies.menu.insert(&stickies.item, stickies_item_position(ask_shown.as_deref().copied().unwrap_or(false)))
    } else {
        stickies.menu.remove(&stickies.item)
    };
    match result {
        Ok(()) => *shown = on,
        Err(err) => tracing::warn!("tray: could not {} the stickies item: {err}", if on { "add" } else { "remove" }),
    }
}

/// The hub mode a click on tray item `id` asks for, if any.
///
/// "Ask AI" asks for Ask only while Ask AI is on. With it off the item is not drawn,
/// so reaching this means [`show_ask_item`] did not take — and the honest answer is to
/// open the hub as "Clipboard history" does, not to open a surface that is switched off.
fn mode_for_item(id: &str, settings: &Settings) -> Option<&'static str> {
    (id == ID_ASK && crate::ai::enabled(settings)).then_some("ask")
}

/// Build the tray icon, or return `None` when the user has hidden it.
///
/// Returns `Option` rather than erroring: running without a menu bar icon is a
/// supported configuration (Maccy allows it), not a failure.
pub fn build(
    app: &AppHandle,
    settings: Arc<Settings>,
    panels: Arc<Surfaces>,
) -> tauri::Result<Option<TrayIcon>> {
    if !settings.get_bool("general.showInStatusBar").unwrap_or(true) {
        tracing::info!("menu bar icon disabled by settings");
        return Ok(None);
    }

    // From the stored preference and not from the mirror, so the title is right
    // on a launch that reads a paused settings file whether or not
    // `restore_paused` has run yet — the ordering in `lib.rs` is then a
    // performance detail rather than a correctness one.
    // Held in a variable rather than built inline, because the click handler has to
    // be able to retitle it. See the `ID_PAUSE` arm: a title derived from state at
    // build time and never updated can tell the user capture is off while it is
    // recording.
    let pause_item = MenuItem::with_id(
        app,
        ID_PAUSE,
        pause_label(paused_in(&settings)),
        true,
        None::<&str>,
    )?;

    // Built whether or not it is shown, so switching Ask AI on later has an item to put
    // back. Drawn only while the switch is on — see `show_ask_item`.
    let ask_item = MenuItem::with_id(app, ID_ASK, "Ask AI", true, None::<&str>)?;
    let ask_shown = crate::ai::enabled(&settings);
    let stickies_item = MenuItem::with_id(
        app,
        crate::stickies::commands::TRAY_ID,
        crate::stickies::commands::tray_label(app),
        true,
        None::<&str>,
    )?;
    crate::stickies::commands::set_tray_item(app, stickies_item.clone());
    // Built whether or not it is shown, like "Ask AI", so switching Stickies on later has an item
    // to put back. Drawn only while the switch is on — see `show_stickies_item`.
    let stickies_shown = stickies_item_wanted(&settings);

    let menu = Menu::with_items(
        app,
        &[
            &MenuItem::with_id(app, ID_OPEN, "Clipboard history", true, None::<&str>)?,
            &PredefinedMenuItem::separator(app)?,
            // The only way in. `hotkey.surface.settings` ships unbound and should
            // stay that way — it is a *global* accelerator, and binding the
            // conventional ⌘, globally would take that chord away from every
            // other application. For a menu-bar app the tray is the entry point,
            // which is what Maccy, Rectangle and Bartender all do.
            &MenuItem::with_id(app, ID_SETTINGS, "Settings…", true, None::<&str>)?,
            &PredefinedMenuItem::separator(app)?,
            &pause_item,
            &MenuItem::with_id(app, ID_CLEAR, "Clear history…", true, None::<&str>)?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, ID_QUIT, "Quit Dibs", true, None::<&str>)?,
        ],
    )?;
    // "New sticky", "Hide stickies" or "Show stickies", retitled as they change; first, so "Ask AI"
    // goes in above it.
    if stickies_shown {
        menu.insert(&stickies_item, stickies_item_position(false))?;
    }
    if ask_shown {
        menu.insert(&ask_item, ASK_ITEM_POSITION)?;
    }

    let tray = TrayIconBuilder::with_id("dibs-tray")
        // The D tile, drawn at runtime — see `tray_icon`. Never `default_window_icon`: the
        // full-colour *app* icon, gradient and shadow included, reads as a smudge at 22 points.
        //
        // `unwrap_or_else` rather than `.expect`: this function's whole contract is that
        // running without a menu bar icon is a supported configuration, and an `.expect`
        // here aborted the process past its caller's deliberate handling of exactly that.
        // A drawn icon cannot fail anyway — it is arithmetic — but the fallback keeps the
        // promise structural rather than incidental.
        .icon(
            tauri::image::Image::new_owned(
                tray_icon::tile_rgba(tray_icon::TRAY_ICON_PX),
                tray_icon::TRAY_ICON_PX,
                tray_icon::TRAY_ICON_PX,
            ),
        )
        // Template mode makes the icon adapt to light/dark menu bars, which is
        // what distinguishes a native-feeling tray icon from a pasted bitmap. It is
        // also what lets `tray_icon` ship alpha only and no colour.
        .icon_as_template(true)
        .tooltip("Dibs")
        .menu(&menu)
        // The same menu on either button.
        //
        // It was left-click-opens / right-click-menus, on the argument that a menu would
        // put an extra keystroke in front of the app's purpose. That argument was wrong
        // twice over. The hotkey is the fast route and always was — nobody reaches for a
        // menu bar icon when they are in a hurry — so the click is the *discovery* route,
        // and hiding six commands behind the less-obvious button is the opposite of
        // discoverable. And a status item whose two buttons do unrelated things is a
        // status item you have to remember rather than read.
        .show_menu_on_left_click(true)
        .on_menu_event({
            let settings = settings.clone();
            move |app, event| {
                handle_menu_event(app, &event, &settings, &panels);
            }
        })
        .build(app)?;

    // Managed after the tray exists, so `retitle_pause_item` finding no handle means
    // "there is no menu bar icon" and not "the icon is still being built".
    {
        use tauri::Manager as _;
        app.manage(TrayPauseItem(pause_item));
        app.manage(TrayAskItem {
            menu: menu.clone(),
            item: ask_item,
            shown: std::sync::Mutex::new(ask_shown),
        });
        app.manage(TrayStickiesItem {
            menu: menu.clone(),
            item: stickies_item,
            shown: std::sync::Mutex::new(stickies_shown),
        });
    }
    // Ask can turn itself on (`ai::on_device`, whose watch starts before the tray) between the
    // read above and the line before this one, and `show_ask_item` returns quietly while there is
    // no `TrayAskItem` to find — so the item is settled against the switch now that there is. Both
    // take the item's lock, so a write after this one is drawn by its own call.
    show_ask_item(app, crate::ai::enabled(&settings));
    // And the stickies' item, for a switch moved while the tray was being built.
    show_stickies_item(app, stickies_item_wanted(&settings));

    Ok(Some(tray))
}

/// The pause item is NOT threaded in. It used to be, as an `Option<&MenuItem>` the
/// builder's closure captured, and that could only ever retitle on a click from this
/// menu — which is one of the key's two writers. `retitle_pause_item` reaches the item
/// through Tauri's managed state instead, so the Privacy pane's write reaches the same
/// line of code.
fn handle_menu_event(
    app: &AppHandle,
    event: &MenuEvent,
    settings: &Arc<Settings>,
    panels: &Arc<Surfaces>,
) {
    match event.id().as_ref() {
        // Both open the hub — the clipboard window — and "Ask AI" asks for its Ask
        // mode. Same routing as the hotkeys, for the same reason: Ask is ⌘3 inside
        // this window, not a window of its own, so a tray item that opened a second
        // window would put the app back into the two-apps shape the hub exists to
        // remove.
        ID_OPEN | ID_ASK => {
            let mode = mode_for_item(event.id().as_ref(), settings);
            let shown = panels.toggle(
                SurfaceId::Clipboard,
                surfaces::position_from_settings(settings),
            );
            if shown {
                crate::ipc::events::emit_surface_shown(app, SurfaceId::Clipboard.label(), mode);
            }
        }
        // Shared with the `open_settings` command, so a user whose status item is
        // under the notch or hidden by a menu-bar manager still has a way in.
        ID_SETTINGS => surfaces::open_settings(app, panels, settings, None),
        ID_PAUSE => {
            // From the stored preference, not the mirror: the Privacy pane can
            // have moved it since this process started, and a toggle computed
            // from a stale flag makes the first click a no-op.
            let now_paused = !paused_in(settings);
            set_paused_persisted(settings, now_paused);
            tracing::info!(
                "capture {}",
                if now_paused { "paused" } else { "resumed" }
            );
            // So an open Settings window's checkbox follows the menu. The tray
            // writes `Settings` directly rather than through `set_setting`, so
            // nothing else would emit this and the pane would sit on a value
            // that is no longer true.
            crate::ipc::events::emit(
                app,
                crate::ipc::events::DibsEvent::SETTINGS_CHANGED,
                crate::ipc::events::SettingsChangedPayload {
                    key: KEY_CAPTURE_PAUSED.to_string(),
                    value: now_paused.into(),
                },
            );
            // Retitle the item, from the same `pause_label` expression `build`
            // uses. **This is the clause that keeps the error direction safe, and
            // for one commit it did not exist.**
            //
            // The menu is handed to `TrayIconBuilder::menu` once in `build` and
            // never replaced, so nothing else will ever update this title. While
            // `build` always saw `false` — which it did until the stored key
            // landed — a stale title could only read "Pause capturing" while
            // capture was paused: wrong, and wrong in the direction that
            // understates the user's protection. Once `build` reads the stored
            // key, a launch after a paused quit builds "Resume capturing", and one
            // click then resumes capture and leaves that word on screen. **A user
            // who paused for a screen share, quit, relaunched and clicked once
            // would read "Resume capturing" and conclude capture was off while it
            // was recording every copy.** That is the one direction a privacy
            // control's label must never fail in, and no criterion covers it:
            // `DIBS-054` criterion 8 and `DIBS-M19` criterion 6 both assert
            // Pause → click → Resume and never the reverse.
            //
            // Through `retitle_pause_item`, which the Privacy pane's write also calls,
            // so there is one line that decides this title rather than one per writer.
            //
            // `set_text` and not `set_menu`: the objection to closing this
            // in-session gap was that no test here can run a window server, so the
            // fix would ship unverified against an API that can make the menu
            // vanish. That objection is right about `set_menu` and does not reach
            // `set_text`, which replaces one string on one existing item. The
            // decision is in `pause_label`, which is pure and asserted; what ships
            // unverified is one call, and `every_tray_pause_click_retitles_the_item`
            // reads this source text so the call cannot be deleted silently.
            //
            // A failure is logged rather than propagated: the state is already
            // persisted and the event already emitted, so a title that could not be
            // set is a cosmetic loss, and unwinding the pause because the menu bar
            // refused a string would be the worse outcome.
            retitle_pause_item(app, now_paused);
        }
        ID_CLEAR => {
            // Deliberately routed through the UI rather than executed here.
            // Clearing history is destructive (recoverable only for the delete
            // window, which AGENTS.md §1.2 still counts), so it must show a
            // confirmation — and the tray has no way to ask.
            //
            // `show`, not `toggle`: with the panel already open, a toggle hid it, and the
            // confirmation the tray asked for opened inside a window nobody could see.
            //
            // And `surface:shown` when that did show it, as every other door into the hub sends:
            // it is where a reopen resets (the cursor to the top, a stale toast cleared), and a
            // hub opened from here kept both. Before the request, so the reset cannot undo it.
            if panels.show(
                SurfaceId::Clipboard,
                surfaces::position_from_settings(settings),
            ) {
                crate::ipc::events::emit_surface_shown(app, SurfaceId::Clipboard.label(), None);
            }
            crate::ipc::events::emit(
                app,
                crate::ipc::events::DibsEvent::TRAY_CLEAR_REQUESTED,
                serde_json::Value::Null,
            );
        }
        ID_QUIT => {
            // The user's quit, so `quit_by_user` erases the history first when
            // `clipboard.clearHistoryOnQuit` is on. This arm used to log "history will
            // be cleared" and clear nothing (DIBS-115).
            if let Err(reason) = crate::ipc::commands::quit_by_user(app) {
                // A refused quit must reach the screen (AGENTS.md §1.1), and the tray
                // cannot draw one: show the panel and let it say why Dibs is still here.
                // `show`, never `toggle`, which hides a panel that is already open. With
                // `surface:shown` when it showed it, before the reason — the reopen reset clears
                // toasts, and the reason is one (see `ID_CLEAR`).
                if panels.show(
                    SurfaceId::Clipboard,
                    surfaces::position_from_settings(settings),
                ) {
                    crate::ipc::events::emit_surface_shown(
                        app,
                        SurfaceId::Clipboard.label(),
                        None,
                    );
                }
                crate::ipc::events::emit(
                    app,
                    crate::ipc::events::DibsEvent::QUIT_REFUSED,
                    reason,
                );
            }
        }
        crate::stickies::commands::TRAY_ID => crate::stickies::commands::tray_clicked(app),
        other => tracing::debug!("unhandled tray menu id: {other}"),
    }
}

#[cfg(test)]
mod tests {

    /// The integration hunt's I11: Ask can turn itself on (`ai::on_device`, started before the
    /// tray in `lib.rs`) while the tray is being built — after `build` read the switch, before
    /// `TrayAskItem` was managed — and `show_ask_item` then found nothing to show and returned
    /// quietly, so "Ask AI" stayed missing until the switch next moved. Read in source, as
    /// `ipc::commands`' order tests are: no app handle exists in a unit test.
    #[test]
    fn the_ask_item_is_settled_against_the_switch_once_the_tray_can_be_found() {
        let src = include_str!("tray.rs");
        let flat = src.split_whitespace().collect::<Vec<_>>().join(" ");
        let start = flat.find("pub fn build(").expect("build is gone");
        let rest = &flat[start..];
        let end = rest["pub fn build(".len()..].find(" fn ").map_or(rest.len(), |i| i + "pub fn build(".len());
        let body = &rest[..end];
        let managed = body.find("app.manage(TrayAskItem").expect("the Ask item is managed in build");
        let settled = body
            .find("show_ask_item(app, crate::ai::enabled(&settings))")
            .expect("build never settles the item against the switch it may have missed");
        assert!(managed < settled, "settled before the item could be found");
    }
    use super::*;

    /// Serialises the tests that assert on [`PAUSED`].
    ///
    /// `cargo test` runs these in parallel in one process, and the flag is one
    /// `static` — so a test that stores `true` and then reads it back can be
    /// overwritten mid-assertion by a sibling, and the failure looks like a
    /// logic error rather than a race. A `tokio` mutex rather than a `std` one
    /// because the poller test below has to hold it across an `.await`, which
    /// `clippy::await_holding_lock` rightly refuses for `std::sync`.
    fn paused_flag_lock() -> &'static tokio::sync::Mutex<()> {
        static LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
        LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
    }

    /// A `Settings` on a fresh temporary directory, plus the directory, so a
    /// test can reload from the same file and see what was persisted.
    fn settings_in_a_temp_dir() -> (tempfile::TempDir, Settings) {
        let dir = tempfile::tempdir().expect("temp dir");
        let settings = Settings::load(dir.path());
        (dir, settings)
    }

    /// A pause the disk refused to save must still pause. `set_paused_persisted`
    /// treats the failed write as non-fatal, but the poller never reads only the
    /// mirror: `refresh_paused` re-reads the stored key every 200 ms tick. So when
    /// `Settings::set` published a value only after the file took it, a refused write
    /// left the key `false` and capture resumed within one tick, under a menu that
    /// said "Resume capturing". A full disk is enough, and this machine reached
    /// 846 MB free in October 2026. A privacy control fails closed. The fixture is a
    /// settings directory its owner cannot write (0500).
    #[cfg(unix)]
    #[test]
    fn a_pause_the_disk_refused_to_save_still_pauses_capture_on_the_next_tick() {
        use std::os::unix::fs::PermissionsExt;
        let chmod = |p: &std::path::Path, m: u32| {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap()
        };
        let _guard = paused_flag_lock().blocking_lock();
        let original = is_paused();
        let (dir, settings) = settings_in_a_temp_dir();
        chmod(dir.path(), 0o500);

        set_paused_persisted(&settings, true);
        let paused_on_the_next_tick = refresh_paused(&settings);

        chmod(dir.path(), 0o700);
        set_paused(original);
        assert!(paused_on_the_next_tick, "capture resumed one tick after the user paused it");
    }

    #[test]
    fn pause_state_round_trips() {
        let _guard = paused_flag_lock().blocking_lock();
        // Global state, so leave it as we found it or later tests see the change.
        let original = is_paused();

        set_paused(true);
        assert!(is_paused());
        set_paused(false);
        assert!(!is_paused());

        set_paused(original);
    }

    #[test]
    fn a_pause_survives_a_relaunch() {
        // TKT-004's subject, and DIBS-M19 criterion 5's first clause. Two
        // assertions in one test because the defect is the *pair*: a pause that
        // is remembered but not shown, or shown but not remembered, is still the
        // privacy control that resets itself.
        let (dir, settings) = settings_in_a_temp_dir();

        // The tray path. `set_paused_persisted` is what `ID_PAUSE` calls.
        set_paused_persisted(&settings, true);

        // A different `Settings` over the same file — the next launch.
        let relaunched = Settings::load(dir.path());
        assert!(
            paused_in(&relaunched),
            "the pause did not reach {}",
            dir.path().join("settings.json").display()
        );

        // The title the menu would carry, through the same expression `build`
        // uses. This asserts the label *selection*, not that an `NSMenu` draws
        // it — that half is DIBS-M19 criterion 6 and needs a window server.
        assert_eq!(pause_label(paused_in(&relaunched)), "Resume capturing");

        // And the other direction, because a resume that is not remembered is
        // the same bug pointing the other way: the user turns capture back on,
        // quits, and is still paused.
        set_paused_persisted(&relaunched, false);
        let relaunched_again = Settings::load(dir.path());
        assert!(!paused_in(&relaunched_again));
        assert_eq!(pause_label(paused_in(&relaunched_again)), "Pause capturing");
    }

    #[test]
    fn a_paused_settings_file_is_in_force_before_any_tray_interaction() {
        // DIBS-051 criterion 5 and TKT-004 "Done when" 3's second branch: the
        // startup read is what makes the pause real, so it is asserted without
        // touching the tray at all.
        let _guard = paused_flag_lock().blocking_lock();
        let original = is_paused();

        let (_dir, settings) = settings_in_a_temp_dir();
        settings
            .set(KEY_CAPTURE_PAUSED, true.into())
            .expect("the key is in the schema and takes a bool");

        set_paused(false); // whatever a sibling left behind
        assert!(restore_paused(&settings), "restore_paused reports the state");
        assert!(is_paused(), "is_paused() before any tray interaction");

        set_paused(original);
    }

    #[tokio::test]
    async fn a_paused_settings_file_stops_the_poller_from_polling_at_all() {
        // The clause that makes "paused" an assertion rather than a claim: the
        // paused branch deliberately skips the `polls()` counter
        // (`capture/poller.rs`, "Deliberately no `change_count()` call"), so a
        // poller that kept reading the pasteboard and discarding the answer would
        // fail this where a callback count would not.
        let _guard = paused_flag_lock().lock().await;
        let original = is_paused();

        let (_dir, settings) = settings_in_a_temp_dir();
        settings
            .set(KEY_CAPTURE_PAUSED, true.into())
            .expect("the key is in the schema and takes a bool");
        let settings = Arc::new(settings);

        let clipboard = Arc::new(crate::platform::fake::FakeClipboard::new());
        let pause_settings = settings.clone();
        // The same predicate `lib.rs` installs.
        let config = crate::capture::PollerConfig::with_intervals(
            std::time::Duration::from_millis(2),
            std::time::Duration::from_millis(40),
            3,
        )
        .pause_when(move || refresh_paused(&pause_settings));

        let poller = crate::capture::poller::start(clipboard.clone(), None, config, |_, _| {});
        clipboard.set_text("copied while the settings file says paused");
        // Well past two base intervals, and past one idle interval too.
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;

        assert_eq!(poller.polls(), 0, "a poller paused by settings must not poll");
        assert!(
            is_paused(),
            "the predicate brings the in-process mirror along"
        );
        poller.stop();

        set_paused(original);
    }

    #[test]
    fn the_tray_asks_for_ask_mode_only_while_ai_is_on() {
        // The click-path half of the tray's gate. `show_ask_item` takes the entry out of
        // the menu, and needs a window server to verify; this is what holds if it did not
        // take — the click then opens the hub plainly instead of a surface that is off.
        let (_dir, settings) = settings_in_a_temp_dir();
        assert_eq!(mode_for_item(ID_ASK, &settings), None, "Ask AI ships off");
        assert_eq!(mode_for_item(ID_OPEN, &settings), None);

        settings.set(crate::ai::ENABLED_KEY, serde_json::json!(true)).unwrap();
        assert_eq!(mode_for_item(ID_ASK, &settings), Some("ask"));
        assert_eq!(mode_for_item(ID_OPEN, &settings), None, "history never asks for a mode");
    }

    /// Stickies' half of the tray's gate (`show_stickies_item`). Off, the item that would make a
    /// new sticky is not drawn — removed, as "Ask AI" is, rather than greyed. It goes under
    /// "Clipboard history" and "Ask AI" when that is drawn, wherever it is put back. `build` draws
    /// it only while the switch is on, and settles it against the switch once the item can be found.
    #[test]
    fn the_stickies_item_is_drawn_only_while_stickies_are_on() {
        let (_dir, settings) = settings_in_a_temp_dir();
        assert!(stickies_item_wanted(&settings), "Stickies ship on");
        settings.set(crate::stickies::commands::ENABLED_KEY, serde_json::json!(false)).unwrap();
        assert!(!stickies_item_wanted(&settings));

        assert_eq!(stickies_item_position(false), ASK_ITEM_POSITION, "right under Clipboard history");
        assert_eq!(stickies_item_position(true), ASK_ITEM_POSITION + 1, "under Ask AI");

        let src = include_str!("tray.rs");
        let flat = src.split_whitespace().collect::<Vec<_>>().join(" ");
        let start = flat.find("pub fn build(").expect("build is gone");
        let body = &flat[start..start + flat[start..].find("/// The pause item is NOT threaded in").expect("the next item")];
        let menu = body.find("Menu::with_items(").expect("the menu");
        let built = &body[menu..menu + body[menu..].find(")?;").expect("the menu's end")];
        assert!(!built.contains("&stickies_item"), "drawn whatever the switch says");
        assert!(body.contains("if stickies_shown {"), "never drawn at launch");
        let managed = body.find("app.manage(TrayStickiesItem").expect("the stickies item is managed in build");
        let settled = body.find("show_stickies_item(app, stickies_item_wanted(&settings));").expect("settled once found");
        assert!(managed < settled);
    }

    #[test]
    fn menu_ids_are_distinct() {
        // Two items sharing an id would silently route both to one handler arm.
        let ids = [ID_OPEN, ID_ASK, ID_PAUSE, ID_CLEAR, ID_QUIT, crate::stickies::commands::TRAY_ID];
        let unique: std::collections::HashSet<_> = ids.iter().collect();
        assert_eq!(unique.len(), ids.len(), "duplicate tray menu id");
    }
}
