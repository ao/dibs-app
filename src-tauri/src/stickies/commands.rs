//! The stickies' windows, their commands, the menu bar item and the optional global shortcut.
//!
//! The decisions are in `super` and asserted there; this is the shell over Tauri and AppKit.
//!
//! ## One window per note, made off the main thread
//!
//! A sticky is a window labelled `sticky-<note id>` loading the same bundle as the hub at
//! `index.html?surface=sticky&note=<id>` (`src/surfaces/stickies/`). Windows are built from async
//! commands and from a task at launch — never on the main thread, where `build` would wait on the
//! event loop it is blocking — and their AppKit flags are then set on the main thread
//! (`platform::macos::stickies`).
//!
//! ## Never the keyboard by surprise
//!
//! A sticky reopened at launch, or shown again from the menu bar, comes front without becoming key
//! and without activating Dibs (`order_front`): the app the user is typing in keeps the caret.
//! Only a sticky the user has just asked for — *New sticky*, *Make sticky*, opening a stickied note
//! from the hub — takes the keyboard. *Make a sticky* on a clip (`note_from_clip`) does not, nor
//! *Make a sticky from image text* (`note_from_image`): the hub that asked stays in front with the
//! toast that names it and offers Undo.
//!
//! ## Closing is un-sticking, and it saves first
//!
//! The × on the header and ⌘W are the page's own; a close from outside it reaches the page first
//! (`sticky:close-requested`). Either way the page writes what is pending and then calls
//! [`sticky_close`] — and stays, saying why, when it cannot write. Rust closes a sticky without
//! its page only on the way out (`stickies::on_close`), which nothing may hold.
//!
//! ## A note that goes, and a quit, ask the page first
//!
//! A sticky's note deleted here, on another Mac or by the Undo of "Make a sticky" is told to its
//! page ([`NOTE_GONE`]): one holding nothing closes, one holding typing stays and offers to keep it
//! as a new note ([`note_gone`]). A user's quit asks every sticky to write what it holds
//! ([`hold_quit_for_stickies`]); one that cannot keeps Dibs running and says why. A quit no one can
//! refuse — a logout, an update — asks unwaited, and what a sticky held unwritten is said at the
//! next launch (`super::HeldRecord`).

use super::{
    default_frame, is_note_id, label_for, note_for_label, place_on_screen, Change, Layout,
    Stickies, StickyError,
};
use crate::ipc::answered::answered;
use crate::ipc::commands::AppState;
use serde::Serialize;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

/// The setting for the optional global shortcut that shows or hides every sticky. Unbound by
/// default (`settings/schema.rs`).
pub const HOTKEY_KEY: &str = "hotkey.stickies.toggle";

/// The id the shortcut is registered under, beside the surfaces' own.
const HOTKEY_ID: &str = "stickies";
/// The switch for every door in Dibs that makes a sticky (`settings/schema.rs`; spec 0.5.0 §6
/// item 5, first run's "turn on what you use"). Off, none does — the menu bar item, New sticky,
/// ⌥⌘S, Make a sticky, the chord — and the stickies already open stay until closed: off means
/// "make no new one", not "take mine away".
pub const ENABLED_KEY: &str = "stickies.enabled";
/// What a door says while the switch is off: the error toast of the door that asked, or the
/// menu bar's alert. It names the switch, so the way back is in the sentence.
pub const OFF: &str = "Stickies are off — Settings › General › Keep notes on screen as stickies turns them on.";

/// Sent to one sticky's page: write what is pending, then close (`sticky_close`).
pub const CLOSE_REQUESTED: &str = "sticky:close-requested";

/// Sent to one sticky's page when sync rewrote its note on another Mac: read it again
/// ([`notes_synced`], `StickySurface`).
pub const NOTE_CHANGED: &str = "sticky:note-changed";

/// Sent to every sticky's page when the user quits: write what you hold, and answer
/// ([`sticky_quit_answer`]) — a sticky that cannot write keeps Dibs running and says why.
pub const QUIT_REQUESTED: &str = "sticky:quit-requested";

/// Sent to one sticky's page when its note was deleted — here, on another Mac, or by Undo of
/// "Make a sticky": a page holding nothing closes; one holding typing stays, offering to keep it
/// as a new note ([`note_gone`]).
pub const NOTE_GONE: &str = "sticky:note-gone";

/// Sent to one sticky's page when the hub's Undo of "Make a sticky" asks to take it back: the
/// page writes what it holds first, and answers ([`sticky_undo_answer`]).
pub const UNDO_REQUESTED: &str = "sticky:undo-requested";

/// How long a user's quit waits for the stickies' answers before going on without those that did
/// not answer: a page that cannot answer cannot write either.
const QUIT_WAIT: std::time::Duration = std::time::Duration::from_secs(4);

/// How long an Undo of "Make a sticky" waits for the sticky's answer before leaving the note.
const UNDO_WAIT: std::time::Duration = std::time::Duration::from_secs(4);

/// How long a sticky whose note is gone is left for its page to choose before it is closed: a
/// page that does not answer is not there to hold anything.
const GONE_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// What the toggle says when there is nothing to show or hide.
pub const NONE_YET: &str =
    "No stickies yet. Make one with ⌥⌘S on a note, or “New sticky” from the menu bar or the > commands.";

/// The menu bar item's id (`tray.rs`).
pub const TRAY_ID: &str = "tray.stickies";

/// Every sticky window's title — `platform::macos::stickies::STICKY_TITLE`, which must match it
/// (`the_window_title_is_the_one_the_panel_reads`).
pub const STICKY_TITLE: &str = "Dibs sticky";

/// Everything the stickies need at run time. Managed by [`install`].
pub struct Service {
    pub stickies: Arc<Stickies>,
    /// Pinged on every move or resize; the writer thread saves after half a second of quiet.
    /// Only AppKit reports a sticky's frame (`watch`), so elsewhere nothing sends.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    dirty: mpsc::Sender<()>,
    /// Whether frames have moved since the last write — what [`save_now`] checks at exit.
    unsaved: Arc<AtomicBool>,
    /// "Hide stickies" is in force: none is on screen until shown again.
    hidden: AtomicBool,
    /// Dibs is on its way out ([`exiting`]): no sticky's close is held for its page any more.
    exiting: AtomicBool,
    /// Notes whose window is being built, so a double press cannot build two for one note.
    opening: Mutex<HashSet<String>>,
    /// The menu bar item, once the tray has drawn it.
    tray_item: Mutex<Option<tauri::menu::MenuItem<tauri::Wry>>>,
    /// The optional global shortcut: its backend, and the chord the OS accepted.
    chord: Chord,
    /// Notes whose sticky holds typing it could not write ([`sticky_held`]): what a quit that
    /// cannot ask names at the next launch ([`super::HeldRecord`]).
    held: Mutex<HashSet<String>>,
    /// A user's quit asking the stickies, and their answers ([`hold_quit_for_stickies`]).
    quit: super::QuitAnswers,
    /// The stickies answered and the quit goes on: the next `quit_by_user` is that quit.
    quit_cleared: AtomicBool,
    /// Undos of "Make a sticky" waiting for their sticky: request → (note, as made, the waiter).
    undoing: Mutex<std::collections::HashMap<u64, UndoWaiter>>,
    /// Stickies whose note is gone, waiting for their page to close or keep them ([`note_gone`]).
    gone: Mutex<HashSet<String>>,
    /// "New sticky" is on its way: a second press while it is makes nothing more.
    making_new: AtomicBool,
    /// The sticky that had the keyboard last while Dibs stayed in front — kept when the hub takes
    /// the keyboard from it, let go when anything else does: where a paste from the hub goes
    /// (re-check #9, [`paste_into_sticky`]).
    key_sticky: Mutex<Option<String>>,
    /// The directory of `stickies.json`, for the held record.
    dir: std::path::PathBuf,
    next_request: std::sync::atomic::AtomicU64,
}

/// The stickies' global shortcut. A press is matched against the chord the OS **accepted**, never
/// the stored setting: one refused because the hub already holds it (⌃⌘V, say) would otherwise
/// take every press of the hub's own chord, since one handler hears every registered shortcut.
#[derive(Default)]
struct Chord {
    backend: Mutex<Option<Arc<dyn crate::platform::Hotkeys>>>,
    bound: Mutex<Option<tauri_plugin_global_shortcut::Shortcut>>,
}

impl Chord {
    /// Register `accelerator` in place of the last (empty: none). `None` when there is no backend;
    /// else the OS's refusal, if it refused.
    fn bind(&self, accelerator: &str) -> Option<Result<(), String>> {
        let backend = lock(&self.backend).clone()?;
        backend.unregister(HOTKEY_ID);
        *lock(&self.bound) = None;
        if accelerator.trim().is_empty() {
            return Some(Ok(()));
        }
        if let Err(e) = backend.register(HOTKEY_ID, accelerator) {
            return Some(Err(e.to_string()));
        }
        *lock(&self.bound) = accelerator.parse().ok();
        Some(Ok(()))
    }

    /// Register what `read` says the setting holds now, in the hotkey registry's turn — the read,
    /// the release and the registration as one, so they never interleave with another rebind of
    /// this chord or with a surface's (`HotkeyRegistry::in_turn`, final hunt 040 #8). What was
    /// read, and [`Self::bind`]'s answer.
    fn bind_configured(
        &self,
        turn: &crate::hotkeys::registry::HotkeyRegistry,
        read: impl FnOnce() -> String,
    ) -> Option<(String, Result<(), String>)> {
        turn.in_turn(|| {
            let accelerator = read();
            let outcome = self.bind(&accelerator)?;
            Some((accelerator, outcome))
        })
    }

    /// Whether `fired` is the stickies' chord. Never waits for a rebind's turn: the handler that
    /// asks runs on the main thread, which a parked registration is waiting for.
    fn claims(&self, fired: &tauri_plugin_global_shortcut::Shortcut) -> bool {
        lock(&self.bound).as_ref() == Some(fired)
    }
}

/// An Undo of "Make a sticky" waiting for its sticky: the note, its `updatedAt` as made, and where
/// the answer goes.
type UndoWaiter = (String, String, mpsc::Sender<Result<bool, String>>);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Load `stickies.json` and manage the service. Before the tray is built, which asks for its label.
/// Does no window work; [`restore_at_launch`] does that, later and off the main thread.
pub fn install(app: &AppHandle, config_dir: &std::path::Path) {
    let stickies = Arc::new(Stickies::load(config_dir));
    let unsaved = Arc::new(AtomicBool::new(false));
    let dirty = start_saver(stickies.clone(), unsaved.clone());
    app.manage(Service {
        stickies,
        dirty,
        unsaved,
        hidden: AtomicBool::new(false),
        exiting: AtomicBool::new(false),
        opening: Mutex::new(HashSet::new()),
        tray_item: Mutex::new(None),
        chord: Chord::default(),
        held: Mutex::new(HashSet::new()),
        quit: super::QuitAnswers::default(),
        quit_cleared: AtomicBool::new(false),
        undoing: Mutex::new(std::collections::HashMap::new()),
        gone: Mutex::new(HashSet::new()),
        making_new: AtomicBool::new(false),
        key_sticky: Mutex::new(None),
        dir: config_dir.to_path_buf(),
        next_request: std::sync::atomic::AtomicU64::new(1),
    });
}

/// The debounced frame writer: a drag reports a frame per display refresh, and each write is a
/// flushed file plus a rename, so it waits for half a second without one.
fn start_saver(stickies: Arc<Stickies>, unsaved: Arc<AtomicBool>) -> mpsc::Sender<()> {
    let (tx, rx) = mpsc::channel::<()>();
    let spawned = std::thread::Builder::new().name("dibs-stickies".into()).spawn(move || {
        while rx.recv().is_ok() {
            while rx.recv_timeout(std::time::Duration::from_millis(500)).is_ok() {}
            if unsaved.swap(false, Ordering::SeqCst) {
                if let Err(e) = stickies.save() {
                    tracing::warn!("stickies: {e}");
                }
            }
        }
    });
    if let Err(e) = spawned {
        tracing::error!("stickies: could not start the frame writer ({e}); places are saved at quit only");
    }
    tx
}

/// Dibs is quitting (`lib.rs`, `RunEvent::ExitRequested`): from now on a sticky's close is never
/// held for its page (`stickies::on_close`) — nothing may hold the way out.
pub fn exiting(app: &AppHandle) {
    if let Some(service) = app.try_state::<Service>() {
        service.exiting.store(true, Ordering::SeqCst);
        // A quit no one could refuse — a logout, an update, a handover — still asks each sticky to
        // write what it holds, best effort and unwaited: the main thread is on its way out, and a
        // page's answer would need it. What a page could not write is in `held`, and `save_now`
        // leaves it for the next launch to say.
        if !sticky_windows(app).is_empty() {
            let request = service.next_request.fetch_add(1, Ordering::SeqCst);
            let _ = app.emit(QUIT_REQUESTED, serde_json::json!({ "request": request }));
        }
    }
}

/// The way out (`lib.rs::on_exit`): write the frames — always, not only when a move is pending,
/// because the frame writer may have taken the pending move and not yet written it (re-check #17)
/// — and leave the next launch a note of the stickies that held typing they could not write.
pub fn save_now(app: &AppHandle) {
    let Some(service) = app.try_state::<Service>() else { return };
    service.unsaved.store(false, Ordering::SeqCst);
    if let Err(e) = service.stickies.save() {
        tracing::warn!("stickies: {e}");
    }
    let held: Vec<String> = lock(&service.held).iter().cloned().collect();
    if let Err(e) = super::HeldRecord::write(&service.dir, &held) {
        tracing::warn!("stickies: could not note which stickies held unsaved typing: {e}");
    }
}

/// Reopen every sticky where it was left, at launch, on a task of its own: the first window the
/// user sees is never waiting on these. A sticky whose note is gone is dropped first.
pub fn restore_at_launch(app: &AppHandle) {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let Some(service) = handle.try_state::<Service>() else { return };
        if let Some(said) = service.stickies.take_notice() {
            crate::startup::warn(crate::startup::Alert {
                title: "Dibs could not reopen your stickies".into(),
                message: said,
                reveal: None,
            });
        }
        if let Some(state) = handle.try_state::<AppState>() {
            // What the last quit could not ask a sticky about, said now (re-check #3).
            let lost = super::HeldRecord::take(&service.dir);
            if !lost.is_empty() {
                // Named by their titles alone: the alert is logged too (`startup::warn`), and no line of
                // a note's body goes into a log.
                let titled: Vec<String> = lost
                    .iter()
                    .filter_map(|id| crate::store::notes::get(&state.store, id).ok().flatten())
                    .map(|note| note.title.trim().to_owned())
                    .filter(|title| !title.is_empty())
                    .map(|title| format!("“{title}”"))
                    .collect();
                let which = match (lost.len(), titled.len()) {
                    (1, 1) => format!("the sticky of {}", titled[0]),
                    (n, t) if n == t => format!("the stickies of {}", titled.join(", ")),
                    (1, _) => "a sticky".to_owned(),
                    (n, _) => format!("{n} stickies"),
                };
                crate::startup::warn(crate::startup::Alert {
                    title: "Typing in a sticky was not kept".into(),
                    message: format!(
                        "When Dibs last quit, {which} held typing it could not save — the note had been \
                         changed somewhere else, or the save failed — and that typing was not kept. The notes \
                         themselves are in Notes."
                    ),
                    reveal: None,
                });
            }
            let store = state.store.clone();
            let dropped = service
                .stickies
                .retain_existing(|id| crate::store::notes::get(&store, id).ok().map(|note| note.is_some()));
            if !dropped.is_empty() {
                tracing::info!("stickies: {} whose notes were deleted were not reopened", dropped.len());
            }
        }
        let screens = on_main(&handle, screens_now).unwrap_or_default();
        for entry in service.stickies.entries() {
            let mut layout = entry.layout.clone();
            layout.frame = place_on_screen(layout.frame, &screens);
            if let Err(e) = open_window(&handle, &service, &entry.note_id, &layout, false) {
                tracing::warn!("stickies: could not reopen one: {e}");
            }
        }
        #[cfg(target_os = "macos")]
        {
            let follower = handle.clone();
            let _ = handle.run_on_main_thread(move || follow_display_changes(follower));
        }
        bind_hotkey_at_launch(&handle);
        retitle_tray(&handle);
        tracing::info!("stickies: {} reopened", service.stickies.count());
    });
}

/// Close a sticky's window on the next turn of the main thread's loop, never inside the call that
/// asked: `delete_note` from the sticky's own page runs in that page's IPC handler, and a webview
/// torn down inside its own callback is a crash waiting for the wrong timing.
fn destroy_later(app: &AppHandle, note_id: &str) {
    let handle = app.clone();
    let label = label_for(note_id);
    let scheduled = app.run_on_main_thread(move || {
        if let Some(window) = handle.get_webview_window(&label) {
            let _ = window.destroy();
        }
    });
    if let Err(e) = scheduled {
        tracing::warn!("stickies: could not close one: {e}");
    }
}

/// Every sticky on screen back onto a display that exists, whenever the displays change: where it
/// was if that is still on one, else the display holding most of it (`place_on_screen`). On the
/// main thread, called by AppKit's notification.
#[cfg(target_os = "macos")]
fn follow_display_changes(app: AppHandle) {
    crate::platform::macos::stickies::on_display_change(move || {
        use crate::platform::macos::stickies as native;
        let Some(service) = app.try_state::<Service>() else { return };
        let screens = native::screens();
        for window in sticky_windows(&app) {
            let Some(id) = note_for_label(window.label()).map(str::to_owned) else { continue };
            let (Some(layout), Some(now)) = (service.stickies.get(&id), native::frame_of(&window)) else { continue };
            let wanted = super::Frame { height: layout.frame.height, ..super::Frame::from_rect(now) };
            let placed = place_on_screen(wanted, &screens);
            if placed == wanted {
                continue;
            }
            native::set_frame(&window, crate::platform::geometry::Rect::new(placed.x, placed.y, placed.width, layout.drawn_height()));
            if service.stickies.moved(&id, placed) {
                service.unsaved.store(true, Ordering::SeqCst);
                let _ = service.dirty.send(());
            }
        }
    });
}

#[cfg(target_os = "macos")]
fn screens_now() -> Vec<(crate::platform::geometry::Rect, crate::platform::geometry::Rect)> {
    crate::platform::macos::stickies::screens()
}

#[cfg(not(target_os = "macos"))]
fn screens_now() -> Vec<(crate::platform::geometry::Rect, crate::platform::geometry::Rect)> {
    Vec::new()
}

/// Run `work` on the main thread and wait for its answer — from a command or a task, never from
/// the main thread itself. `None` when the main thread did not answer within five seconds, which
/// is a hung app rather than a busy one.
fn on_main<T: Send + 'static>(app: &AppHandle, work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = mpsc::channel();
    app.run_on_main_thread(move || {
        let _ = tx.send(work());
    })
    .ok()?;
    rx.recv_timeout(std::time::Duration::from_secs(5)).ok()
}

/// Open note `note_id`'s sticky at `layout`, or bring up the one that is open. `focus`: take the
/// keyboard (a sticky the user just asked for) or not (one reopened at launch).
fn open_window(
    app: &AppHandle,
    service: &Service,
    note_id: &str,
    layout: &Layout,
    focus: bool,
) -> Result<(), String> {
    if !is_note_id(note_id) {
        return Err(StickyError::BadId.to_string());
    }
    let label = label_for(note_id);
    if let Some(window) = app.get_webview_window(&label) {
        bring_up(&window, layout, focus, false);
        return Ok(());
    }
    // A second press while the first is still building: the first will show it.
    if !lock(&service.opening).insert(note_id.to_owned()) {
        return Ok(());
    }
    let built = build_window(app, &label, note_id, layout);
    lock(&service.opening).remove(note_id);
    let window = built.map_err(|e| format!("Could not open the sticky: {e}"))?;
    watch(app, &window, note_id);
    let hidden = service.hidden.load(Ordering::SeqCst) && !focus;
    bring_up(&window, layout, focus, hidden);
    Ok(())
}

fn build_window(app: &AppHandle, label: &str, note_id: &str, layout: &Layout) -> tauri::Result<WebviewWindow> {
    let url = WebviewUrl::App(format!("index.html?surface=sticky&note={note_id}").into());
    let frame = layout.frame;
    WebviewWindowBuilder::new(app, label, url)
        // Never drawn; the hub's panel reads it to tell a sticky's keyboard from its own
        // (`platform::macos::stickies::is_sticky`).
        .title(STICKY_TITLE)
        .inner_size(frame.width, layout.drawn_height())
        .position(frame.x, frame.y)
        // The smallest a sticky can be: its header alone while folded, room to read unfolded
        // (re-check #11 — it was the header's height either way).
        .min_inner_size(super::MIN_SIZE.0, super::min_height(layout.collapsed))
        .decorations(false)
        .transparent(true)
        .shadow(true)
        .resizable(!layout.collapsed)
        .maximizable(false)
        .minimizable(false)
        .skip_taskbar(true)
        // Built hidden and unfocused, then placed and ordered front by `bring_up` without the
        // keyboard: built visible, tao would order it front at the frame its queue has not set yet.
        .visible(false)
        .focused(false)
        .always_on_top(layout.on_top)
        .visible_on_all_workspaces(layout.all_spaces)
        .accept_first_mouse(true)
        .build()
}

/// Place a sticky, set its flags and put it on screen, on the main thread.
fn bring_up(window: &WebviewWindow, layout: &Layout, focus: bool, hidden: bool) {
    let window = window.clone();
    let layout = layout.clone();
    let scheduled = window.clone().run_on_main_thread(move || {
        #[cfg(target_os = "macos")]
        {
            use crate::platform::macos::stickies as native;
            // Onto a screen that exists now, every time it comes up — not only at launch: a display
            // unplugged while a sticky was hidden would otherwise bring it back nowhere (#10).
            let frame = place_on_screen(layout.frame, &native::screens());
            if !native::is_visible(&window) {
                native::set_frame(
                    &window,
                    crate::platform::geometry::Rect::new(frame.x, frame.y, frame.width, layout.drawn_height()),
                );
            }
            native::apply_flags(&window, layout.on_top, layout.all_spaces);
            if !hidden {
                native::order_front(&window);
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = &layout;
            if !hidden {
                let _ = window.show();
            }
        }
        if focus {
            // The one route that activates Dibs: the user asked for this sticky to type in.
            let _ = window.set_focus();
        }
    });
    if let Err(e) = scheduled {
        tracing::warn!("stickies: could not show one: {e}");
    }
}

/// Follow a sticky's window: record its frame as it moves, and hand a close to its page.
fn watch(app: &AppHandle, window: &WebviewWindow, note_id: &str) {
    let app = app.clone();
    let id = note_id.to_owned();
    let label = window.label().to_owned();
    window.on_window_event(move |event| match event {
        tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_) => {
            #[cfg(target_os = "macos")]
            {
                let Some(window) = app.get_webview_window(&label) else { return };
                let Some(service) = app.try_state::<Service>() else { return };
                if let Some(rect) = crate::platform::macos::stickies::frame_of(&window) {
                    if service.stickies.moved(&id, super::Frame::from_rect(rect)) {
                        service.unsaved.store(true, Ordering::SeqCst);
                        let _ = service.dirty.send(());
                    }
                }
            }
            #[cfg(not(target_os = "macos"))]
            let _ = (&app, &id, &label);
        }
        tauri::WindowEvent::Focused(true) => {
            if let Some(service) = app.try_state::<Service>() {
                *lock(&service.key_sticky) = Some(id.clone());
            }
        }
        tauri::WindowEvent::Focused(false) => {
            // Kept when the hub took the keyboard — the user summoned it to paste here — and let
            // go when anything else did: Settings, or another app. Asked on the next turn of the
            // main thread, once AppKit has named the new key window.
            #[cfg(target_os = "macos")]
            {
                let handle = app.clone();
                let id = id.clone();
                let _ = app.run_on_main_thread(move || {
                    if crate::platform::macos::stickies::key_window_is_panel() {
                        return;
                    }
                    if let Some(service) = handle.try_state::<Service>() {
                        let mut key = lock(&service.key_sticky);
                        if key.as_deref() == Some(id.as_str()) {
                            *key = None;
                        }
                    }
                });
            }
        }
        tauri::WindowEvent::CloseRequested { api, .. } => {
            // ⌘W, or a close from outside the page: the page saves first, then asks — unless
            // Dibs is quitting or the note is no sticky any more (`stickies::on_close`). To every
            // window, with the id, and the sticky that holds it answers: a listener's target is
            // the page's to choose, so an `emit_to` could miss one that chose "any".
            let Some(service) = app.try_state::<Service>() else { return };
            let exiting = service.exiting.load(Ordering::SeqCst);
            if super::on_close(exiting, service.stickies.get(&id).is_some()) == super::OnClose::Let {
                return;
            }
            api.prevent_close();
            if let Err(e) = app.emit(CLOSE_REQUESTED, id.clone()) {
                tracing::warn!("stickies: could not ask a sticky to close: {e}");
            }
        }
        _ => {}
    });
}

/// What a sticky's page needs when it opens: how it sits, and its note.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StickyView {
    pub layout: Layout,
    /// `None` when the note is gone; the page then closes itself.
    pub note: Option<crate::store::notes::Note>,
}

/// After a header switch: the layout as it is now, and a warning when it could not be saved.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StickyChanged {
    pub layout: Layout,
    pub warning: Option<String>,
}

/// Whether Stickies are on. A settings file that never stored the key reads on, as shipped.
pub fn stickies_on(settings: &crate::settings::Settings) -> bool {
    settings.get_bool(ENABLED_KEY).unwrap_or(true)
}

/// The choke point every command that makes a sticky asks first ([`OFF`] while the switch is off).
/// The front end draws no door while off; this is the one a door it forgot would reach.
pub fn refuse_unless_on(settings: &crate::settings::Settings) -> Result<(), String> {
    if stickies_on(settings) {
        Ok(())
    } else {
        Err(OFF.into())
    }
}

/// [`refuse_unless_on`] with the app's settings.
fn refuse_while_off(app: &AppHandle) -> Result<(), String> {
    let state = app.try_state::<AppState>().ok_or("Notes are not available in this build.")?;
    refuse_unless_on(&state.settings)
}

/// Whether the app's settings have Stickies on, for the switch's own arm ([`switched`]). On with
/// no settings to read: the shipped value.
fn on_in(app: &AppHandle) -> bool {
    app.try_state::<AppState>().is_none_or(|state| stickies_on(&state.settings))
}

fn service(app: &AppHandle) -> Result<tauri::State<'_, Service>, String> {
    app.try_state::<Service>().ok_or_else(|| "Stickies are not available in this build.".to_owned())
}

fn note_exists(app: &AppHandle, note_id: &str) -> Result<Option<crate::store::notes::Note>, String> {
    let state = app.try_state::<AppState>().ok_or("Notes are not available in this build.")?;
    crate::store::notes::get(&state.store, note_id).map_err(|e| e.to_string())
}

/// The sticky page's first question.
#[tauri::command(async)]
pub fn sticky_view(app: AppHandle, note_id: String) -> Result<StickyView, String> {
    answered("sticky_view", || {
        let service = service(&app)?;
        let layout = service.stickies.get(&note_id).ok_or("This note is no longer a sticky.")?;
        let note = note_exists(&app, &note_id)?;
        Ok(StickyView { layout, note })
    })
}

/// Make note `note_id` a sticky, or bring up the one it is. Takes the keyboard. `Some(warning)`
/// when it is on screen but its place could not be saved — said, and not a failure: the sticky
/// is there (re-check #14).
#[tauri::command(async)]
pub fn sticky_make(app: AppHandle, note_id: String) -> Result<Option<String>, String> {
    answered("sticky_make", || {
        refuse_while_off(&app)?;
        if !is_note_id(&note_id) {
            return Err(StickyError::BadId.to_string());
        }
        if note_exists(&app, &note_id)?.is_none() {
            return Err("That note is no longer there.".into());
        }
        make_with(&app, &note_id, true)
    })
}

/// Make note `note_id` a sticky and put it on screen — with the keyboard (`focus`) or without.
/// `Ok(Some(warning))` when it is on screen but its place could not be saved for the next launch.
fn make_with(app: &AppHandle, note_id: &str, focus: bool) -> Result<Option<String>, String> {
    let service = service(app)?;
    let visible = {
        #[cfg(target_os = "macos")]
        {
            on_main(app, crate::platform::macos::stickies::screen_for_new).flatten()
        }
        #[cfg(not(target_os = "macos"))]
        {
            None::<crate::platform::geometry::Rect>
        }
    }
    .unwrap_or(crate::platform::geometry::Rect::new(0.0, 25.0, 1440.0, 875.0));
    let frame = default_frame(service.stickies.count(), visible);
    let (layout, warning) = match service.stickies.add(note_id, frame) {
        Ok((layout, _)) => (layout, None),
        Err(StickyError::NotSaved(e)) => (
            service.stickies.get(note_id).unwrap_or_else(|| Layout::new(frame)),
            Some(StickyError::NotSaved(e).to_string()),
        ),
        Err(e) => return Err(e.to_string()),
    };
    // A sticky asked for while the rest are hidden brings them all back: "hidden" means none on
    // screen, and one showing would make the menu bar's word for it false.
    if service.hidden.swap(false, Ordering::SeqCst) {
        show_all(app, &service);
    }
    open_window(app, &service, note_id, &layout, focus)?;
    retitle_tray(app);
    Ok(warning)
}

/// What "Make a note" / "Make a sticky" made (`note_from_clip`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MadeFromClip {
    pub note: crate::store::notes::Note,
    /// The sticky is on screen, but its place could not be saved for the next launch.
    pub warning: Option<String>,
}

/// "Make a note" and "Make a sticky" (`super::from_clip`): the clip, read here by id, made a note
/// — refused for a hidden clip, and one a note cannot hold. With `sticky` its sticky opens at
/// once, on top as every new sticky is, **without** the keyboard: the panel that asked stays in
/// front with the toast that names the note and offers Undo. A sticky that cannot open takes its
/// note with it, so nothing is left half-made; at the bound, nothing is made at all.
#[tauri::command(async)]
pub fn note_from_clip(app: AppHandle, webview: tauri::Webview, clip_id: String, sticky: bool) -> Result<MadeFromClip, String> {
    answered("note_from_clip", || {
        crate::ipc::commands::require_panel(webview.label())?;
        let state = app.try_state::<AppState>().ok_or("Notes are not available in this build.")?;
        // Before the note is made, so "Make a sticky" with Stickies off leaves no note behind.
        if sticky {
            refuse_while_off(&app)?;
        }
        if sticky && service(&app)?.stickies.count() >= super::MAX_STICKIES {
            return Err(super::LIMIT_MESSAGE.into());
        }
        let note = super::from_clip::make_note(&state.store, &state.settings, &clip_id)?;
        made_from_clip(&app, &state, note, sticky)
    })
}

/// A note just made of a clip — its text, or a picture's — told to sync; with `sticky`, its sticky
/// opened without the keyboard. A sticky that cannot open takes its note with it, so nothing is
/// left half-made.
fn made_from_clip(app: &AppHandle, state: &AppState, note: crate::store::notes::Note, sticky: bool) -> Result<MadeFromClip, String> {
    crate::sync::service::tell(app, || Some(crate::sync::service::note_saved(&note)));
    let warning = if sticky {
        match make_with(app, &note.id, false) {
            Ok(warning) => warning,
            Err(said) => {
                // Nothing half-made: no place kept for a sticky that never opened (#15).
                if let Ok(service) = service(app) {
                    let _ = service.stickies.remove(&note.id);
                    retitle_tray(app);
                }
                if crate::store::notes::delete(&state.store, &note.id).unwrap_or(false) {
                    let id = note.id.clone();
                    crate::sync::service::tell(app, || Some(crate::sync::local::LocalChange::NoteRemoved { id }));
                }
                return Err(said);
            }
        }
    } else {
        None
    };
    Ok(MadeFromClip { note, warning })
}

/// "Make a note from image text" and "Make a sticky from image text" (`recall::image_text`): the
/// text in image `clip_id`, read here by id — by Vision now, as written — made a note
/// by Make a note's rules (`from_clip::make_note_from_image`); with `sticky` its sticky opens as
/// "Make a sticky"'s does, without the keyboard. Refused before the picture is read for a hidden
/// image and one sync keeps on this Mac, and at the stickies' bound. `Ok(None)`: the picture has no
/// text, and nothing was made.
///
/// On a blocking thread, whole: Vision can take a second on a large screenshot. Not in the notes'
/// queue (`notesIpc.ts`), so a second of reading never holds an autosave behind it; the Undo is,
/// and runs after this has answered.
#[tauri::command]
pub async fn note_from_image(app: AppHandle, webview: tauri::Webview, clip_id: String, sticky: bool) -> Result<Option<MadeFromClip>, String> {
    crate::ipc::commands::require_panel(webview.label())?;
    tauri::async_runtime::spawn_blocking(move || {
        answered("note_from_image", || {
            let state = app.try_state::<AppState>().ok_or("Notes are not available in this build.")?;
            // Before Vision reads anything, and before a note is made.
            if sticky {
                refuse_while_off(&app)?;
            }
            if sticky && service(&app)?.stickies.count() >= super::MAX_STICKIES {
                return Err(super::LIMIT_MESSAGE.into());
            }
            super::from_clip::image_may_become_note(&state.store, &state.settings, &clip_id)?;
            let Some(text) = crate::recall::image_text::read_for(&app, &state.store, &clip_id)? else {
                return Ok(None);
            };
            let note = super::from_clip::make_note_from_image(&state.store, &state.settings, &clip_id, &text)?;
            made_from_clip(&app, &state, note, sticky).map(Some)
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Undo of "Make a note" / "Make a sticky": the note it made goes, and its sticky with it —
/// unless it has been written since `made` (its `updatedAt` as made), when it is the user's words
/// now and stays, and the refusal says so (`from_clip::undo`). Whether it was deleted.
#[tauri::command(async)]
pub fn note_from_clip_undo(app: AppHandle, webview: tauri::Webview, note_id: String, made: String) -> Result<bool, String> {
    answered("note_from_clip_undo", || {
        crate::ipc::commands::require_panel(webview.label())?;
        let state = app.try_state::<AppState>().ok_or("Notes are not available in this build.")?;
        // A sticky on screen holds the note's latest words, perhaps not yet written: the Undo goes
        // through it, so it writes them first and the take-back sees them (re-check #7, #2).
        if app.get_webview_window(&label_for(&note_id)).is_some() {
            let service = service(&app)?;
            let request = service.next_request.fetch_add(1, Ordering::SeqCst);
            let (tx, rx) = mpsc::channel();
            lock(&service.undoing).insert(request, (note_id.clone(), made.clone(), tx));
            let asked = app.emit(UNDO_REQUESTED, serde_json::json!({ "noteId": note_id, "request": request }));
            let answer = match asked {
                Ok(()) => rx.recv_timeout(UNDO_WAIT).ok(),
                Err(_) => None,
            };
            lock(&service.undoing).remove(&request);
            return answer.unwrap_or_else(|| {
                let whose = match crate::store::notes::get(&state.store, &note_id).ok().flatten() {
                    Some(note) => format!("“{}”'s sticky", super::note_name(&note)),
                    None => "The note's sticky".to_owned(),
                };
                Err(format!("{whose} did not answer, so Undo left it."))
            });
        }
        undo_made(&app, &state, &note_id, &made)
    })
}

/// The take-back itself: the note it made goes — unless written since `made` — and sync and an
/// open sticky are told.
fn undo_made(app: &AppHandle, state: &AppState, note_id: &str, made: &str) -> Result<bool, String> {
    let deleted = super::from_clip::undo(&state.store, note_id, made)?;
    if deleted {
        let id = note_id.to_owned();
        crate::sync::service::tell(app, || Some(crate::sync::local::LocalChange::NoteRemoved { id }));
        note_gone(app, note_id, Gone::Undone);
    }
    Ok(deleted)
}

/// A sticky's answer to [`UNDO_REQUESTED`]: `refusal` is why it could not write what it held (the
/// note stays); `None`, it holds nothing, and the take-back runs now. What it came to goes back to
/// the hub's Undo, and to the page, which says a refusal.
#[tauri::command(async)]
pub fn sticky_undo_answer(app: AppHandle, request: u64, refusal: Option<String>) -> Result<bool, String> {
    answered("sticky_undo_answer", || {
        let service = service(&app)?;
        let Some((note_id, made, waiter)) = lock(&service.undoing).remove(&request) else {
            return Err("That Undo is no longer waiting.".into());
        };
        let result = match refusal {
            Some(why) => Err(why),
            None => {
                let state = app.try_state::<AppState>().ok_or("Notes are not available in this build.")?;
                undo_made(&app, &state, &note_id, &made)
            }
        };
        let _ = waiter.send(result.clone());
        result
    })
}

/// What "New sticky" made: the note's id — `None` when one was already on its way and this press
/// made nothing more — and a warning when its place could not be saved.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StickyMade {
    pub note_id: Option<String>,
    pub warning: Option<String>,
}

/// A new, empty note, as a sticky with the keyboard — "New sticky".
#[tauri::command(async)]
pub fn sticky_new(app: AppHandle) -> Result<StickyMade, String> {
    answered("sticky_new", || {
        refuse_while_off(&app)?;
        Ok(match new_sticky(&app)? {
            Some((note_id, warning)) => StickyMade { note_id: Some(note_id), warning },
            None => StickyMade { note_id: None, warning: None },
        })
    })
}

/// `None`: a "New sticky" from the menu bar, the chord or `>` is already on its way — a double
/// press makes one, not two (re-check #16).
fn new_sticky(app: &AppHandle) -> Result<Option<(String, Option<String>)>, String> {
    let service = service(app)?;
    if service.making_new.swap(true, Ordering::SeqCst) {
        return Ok(None);
    }
    let made = (|| {
        // Refused before a note is made, so the bound never leaves an orphan empty note behind.
        if service.stickies.count() >= super::MAX_STICKIES {
            return Err(super::LIMIT_MESSAGE.to_owned());
        }
        let state = app.try_state::<AppState>().ok_or("Notes are not available in this build.")?;
        let note = crate::store::notes::create(&state.store).map_err(|e| e.to_string())?;
        let warning = make_with(app, &note.id, true)?;
        Ok(Some((note.id, warning)))
    })();
    service.making_new.store(false, Ordering::SeqCst);
    made
}

/// A header switch: fold, float, Spaces, colour, see-through.
#[tauri::command(async)]
pub fn sticky_change(app: AppHandle, note_id: String, change: Change) -> Result<StickyChanged, String> {
    answered("sticky_change", || {
        let service = service(&app)?;
        let (layout, warning) = match service.stickies.update(&note_id, &change) {
            Ok(Some(layout)) => (layout, None),
            Ok(None) => return Err("This note is no longer a sticky.".into()),
            Err(e) => (
                service.stickies.get(&note_id).ok_or("This note is no longer a sticky.")?,
                Some(e.to_string()),
            ),
        };
        if let Some(window) = app.get_webview_window(&label_for(&note_id)) {
            apply_change(&window, &layout, &change);
        }
        Ok(StickyChanged { layout, warning })
    })
}

/// The window half of a switch, on the main thread. Folding keeps the top edge where it is.
fn apply_change(window: &WebviewWindow, layout: &Layout, change: &Change) {
    if change.collapsed.is_some() {
        let _ = window.set_resizable(!layout.collapsed);
        let _ = window.set_min_size(Some(tauri::LogicalSize::new(super::MIN_SIZE.0, super::min_height(layout.collapsed))));
    }
    let window = window.clone();
    let layout = layout.clone();
    let folded = change.collapsed.is_some();
    let flags = change.on_top.is_some() || change.all_spaces.is_some();
    let scheduled = window.clone().run_on_main_thread(move || {
        #[cfg(target_os = "macos")]
        {
            use crate::platform::macos::stickies as native;
            if folded {
                if let Some(now) = native::frame_of(&window) {
                    // Keeping the top edge — and, unfolding, the whole sticky on its screen: one
                    // folded near the bottom would otherwise open below it (re-check #21).
                    let wanted = crate::platform::geometry::Rect::new(now.x, now.y, now.width, layout.drawn_height());
                    let placed = if layout.collapsed {
                        wanted
                    } else {
                        place_on_screen(super::Frame::from_rect(wanted), &native::screens()).rect()
                    };
                    native::set_frame(&window, placed);
                }
            }
            if flags {
                native::apply_flags(&window, layout.on_top, layout.all_spaces);
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (&window, &layout, folded, flags);
    });
    if let Err(e) = scheduled {
        tracing::warn!("stickies: could not apply a change: {e}");
    }
}

/// Un-stick: the window closes and the note stays in Notes. The page has saved by now.
#[tauri::command(async)]
pub fn sticky_close(app: AppHandle, note_id: String) -> Result<(), String> {
    answered("sticky_close", || {
        let service = service(&app)?;
        lock(&service.gone).remove(&note_id);
        lock(&service.held).remove(&note_id);
        let removed = service.stickies.remove(&note_id);
        destroy_later(&app, &note_id);
        retitle_tray(&app);
        if let Err(e) = removed {
            // The window is closing either way, so its page cannot say it: in front of everything,
            // and true — the close happened, only the file is behind (re-check #14).
            crate::startup::warn(crate::startup::Alert {
                title: "A closed sticky may open again".into(),
                message: format!(
                    "The sticky closed, but stickies.json could not be updated, so it may open again at the \
                     next launch: {}",
                    match e {
                        StickyError::NotSaved(why) => why,
                        other => other.to_string(),
                    }
                ),
                reveal: None,
            });
        }
        Ok(())
    })
}

/// Bring up note `note_id`'s sticky with the keyboard, if it is one — how the hub opens a note that
/// is on screen as a sticky, so a note is never open in two editors at once. Whether it was.
#[tauri::command(async)]
pub fn sticky_focus_if_open(app: AppHandle, note_id: String) -> Result<bool, String> {
    answered("sticky_focus_if_open", || {
        let service = service(&app)?;
        let Some(layout) = service.stickies.get(&note_id) else {
            return Ok(false);
        };
        if service.hidden.swap(false, Ordering::SeqCst) {
            show_all(&app, &service);
            retitle_tray(&app);
        }
        open_window(&app, &service, &note_id, &layout, true)?;
        Ok(true)
    })
}

/// Show every sticky, or hide every sticky: what the menu bar, `>` and the shortcut do. Answers
/// what happened, for the toast. Refused while Stickies are off — from a `>` row drawn before the
/// switch moved — since stickies hidden then could not be shown again: the menu bar item, `>` and
/// the chord are all gone.
#[tauri::command(async)]
pub fn stickies_toggle(app: AppHandle) -> Result<String, String> {
    answered("stickies_toggle", || {
        refuse_while_off(&app)?;
        toggle(&app)
    })
}

fn toggle(app: &AppHandle) -> Result<String, String> {
    let service = service(app)?;
    let count = service.stickies.count();
    if count == 0 {
        return Err(NONE_YET.into());
    }
    let hide = !service.hidden.load(Ordering::SeqCst);
    service.hidden.store(hide, Ordering::SeqCst);
    if hide {
        for window in sticky_windows(app) {
            let w = window.clone();
            let _ = window.run_on_main_thread(move || {
                #[cfg(target_os = "macos")]
                crate::platform::macos::stickies::order_out(&w);
                #[cfg(not(target_os = "macos"))]
                let _ = w.hide();
            });
        }
    } else {
        show_all(app, &service);
    }
    retitle_tray(app);
    let noun = if count == 1 { "sticky" } else { "stickies" };
    Ok(if hide {
        format!("{count} {noun} hidden. Show them from the menu bar, or > Show or hide stickies.")
    } else {
        format!("{count} {noun} shown.")
    })
}

/// Every sticky back on screen, without the keyboard; one whose window was never built (it failed
/// at launch) is built now.
fn show_all(app: &AppHandle, service: &Service) {
    for entry in service.stickies.entries() {
        match app.get_webview_window(&label_for(&entry.note_id)) {
            Some(window) => bring_up(&window, &entry.layout, false, false),
            None => {
                if let Err(e) = open_window(app, service, &entry.note_id, &entry.layout, false) {
                    tracing::warn!("stickies: {e}");
                }
            }
        }
    }
}

fn sticky_windows(app: &AppHandle) -> Vec<WebviewWindow> {
    app.webview_windows()
        .into_iter()
        .filter(|(label, _)| note_for_label(label).is_some())
        .map(|(_, window)| window)
        .collect()
}

/// Why a sticky's note went ([`NOTE_GONE`]'s `reason`), for what its page says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Gone {
    /// Deleted here: the sticky's own "Delete this note?", or the notes view.
    Here,
    /// Deleted on another Mac, and applied by sync.
    Elsewhere,
    /// Taken back by the Undo of "Make a sticky".
    Undone,
}

/// A note was deleted here (`delete_note`): its sticky, if it had one, is told ([`note_gone`]).
pub fn note_deleted(app: &AppHandle, note_id: &str) {
    note_gone(app, note_id, Gone::Here);
}

/// A sticky's note is gone. Its place comes off `stickies.json` at once — it is not reopened at the
/// next launch, and a close from outside is no longer held for it (`on_close`) — and **its page is
/// told before the window goes** (re-check #2): a page holding nothing closes itself; one holding
/// typing stays, with "Keep as a new note" and "Close" ([`sticky_keep_as_new`], [`sticky_hold`]).
/// A page that answers neither within [`GONE_WAIT`] is not there to hold anything, and the window
/// is closed.
fn note_gone(app: &AppHandle, note_id: &str, why: Gone) {
    let Some(service) = app.try_state::<Service>() else { return };
    if service.stickies.get(note_id).is_none() {
        return;
    }
    lock(&service.gone).insert(note_id.to_owned());
    if let Err(e) = app.emit(NOTE_GONE, serde_json::json!({ "noteId": note_id, "reason": why })) {
        tracing::warn!("stickies: could not tell a sticky its note is gone: {e}");
    }
    let stickies = service.stickies.clone();
    let id = note_id.to_owned();
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(e) = stickies.remove(&id) {
            tracing::warn!("stickies: {e}");
        }
        retitle_tray(&handle);
        std::thread::sleep(GONE_WAIT);
        let unanswered = handle.try_state::<Service>().is_some_and(|service| lock(&service.gone).remove(&id));
        if unanswered {
            destroy_later(&handle, &id);
        }
    });
}

/// A sticky whose note is gone holds typing, and stays for the user to choose (`NOTE_GONE`).
#[tauri::command(async)]
pub fn sticky_hold(app: AppHandle, note_id: String) -> Result<(), String> {
    answered("sticky_hold", || {
        lock(&service(&app)?.gone).remove(&note_id);
        Ok(())
    })
}

/// "Keep as a new note": what a sticky held when its note went, made a note of its own, in a sticky
/// where this one was — then this one closes. Answers the new note's id.
#[tauri::command(async)]
pub fn sticky_keep_as_new(app: AppHandle, note_id: String, title: String, body: String, change: Change) -> Result<String, String> {
    answered("sticky_keep_as_new", || {
        let service = service(&app)?;
        let state = app.try_state::<AppState>().ok_or("Notes are not available in this build.")?;
        let note = crate::store::notes::create_with(&state.store, &title, &body).map_err(|e| e.to_string())?;
        crate::sync::service::tell(&app, || Some(crate::sync::service::note_saved(&note)));
        let frame = frame_now(&app, &note_id).unwrap_or_else(|| default_frame(service.stickies.count(), crate::platform::geometry::Rect::new(0.0, 25.0, 1440.0, 875.0)));
        let mut layout = match service.stickies.add(&note.id, frame) {
            Ok((layout, _)) => layout,
            Err(StickyError::NotSaved(_)) => service.stickies.get(&note.id).unwrap_or_else(|| Layout::new(frame)),
            Err(e) => return Err(e.to_string()),
        };
        if let Ok(Some(changed)) = service.stickies.update(&note.id, &change) {
            layout = changed;
        }
        lock(&service.gone).remove(&note_id);
        lock(&service.held).remove(&note_id);
        let _ = service.stickies.remove(&note_id);
        open_window(&app, &service, &note.id, &layout, true)?;
        destroy_later(&app, &note_id);
        retitle_tray(&app);
        Ok(note.id)
    })
}

/// Where a sticky's window is now, from AppKit.
#[cfg(target_os = "macos")]
fn frame_now(app: &AppHandle, note_id: &str) -> Option<super::Frame> {
    let window = app.get_webview_window(&label_for(note_id))?;
    on_main(app, move || crate::platform::macos::stickies::frame_of(&window)).flatten().map(super::Frame::from_rect)
}

#[cfg(not(target_os = "macos"))]
fn frame_now(_app: &AppHandle, _note_id: &str) -> Option<super::Frame> {
    None
}

/// The sticky's editor holds typing it could not write, or no longer does (`StickySurface`'s
/// `onHeld`): what a quit that cannot ask names at the next launch.
#[tauri::command(async)]
pub fn sticky_held(app: AppHandle, note_id: String, held: bool) -> Result<(), String> {
    answered("sticky_held", || {
        if !is_note_id(&note_id) {
            return Err(StickyError::BadId.to_string());
        }
        let service = service(&app)?;
        let mut notes = lock(&service.held);
        if held {
            notes.insert(note_id);
        } else {
            notes.remove(&note_id);
        }
        Ok(())
    })
}

// ── A user's quit asks the stickies first (re-check #3) ─────────────────────────────

/// Before a user's quit (`ipc::commands::quit_by_user`): every open sticky is asked to write what
/// it holds ([`QUIT_REQUESTED`]). `true`: asked — the quit goes on, on the main thread, once every
/// sticky has answered with nothing held (or not answered within [`QUIT_WAIT`]); a sticky that
/// could not write keeps Dibs running, comes to the front and says why. `false`: nothing to ask
/// (no sticky open), or this is the quit going on after they answered.
pub fn hold_quit_for_stickies(app: &AppHandle) -> bool {
    let Some(service) = app.try_state::<Service>() else { return false };
    if service.quit_cleared.swap(false, Ordering::SeqCst) {
        return false;
    }
    let open: Vec<String> = sticky_windows(app).iter().filter_map(|w| note_for_label(w.label()).map(str::to_owned)).collect();
    if open.is_empty() {
        return false;
    }
    let request = service.next_request.fetch_add(1, Ordering::SeqCst);
    if !service.quit.ask(super::QuitAsk::new(request, open)) {
        // A second ⌘Q while the first waits: the first's answer decides.
        return true;
    }
    if let Err(e) = app.emit(QUIT_REQUESTED, serde_json::json!({ "request": request })) {
        tracing::warn!("stickies: could not ask the stickies before quitting: {e}");
    }
    let handle = app.clone();
    std::thread::spawn(move || {
        let Some(service) = handle.try_state::<Service>() else { return };
        match service.quit.wait(QUIT_WAIT) {
            super::QuitOutcome::Refused(refused) => {
                tracing::info!("stickies: {} could not write what they held, so Dibs stays", refused.len());
                // Where the reason is: each page says it, and comes to the front to be read.
                for (note_id, _) in refused {
                    if let (Some(window), Some(layout)) = (handle.get_webview_window(&label_for(&note_id)), service.stickies.get(&note_id)) {
                        bring_up(&window, &layout, true, false);
                    }
                }
            }
            super::QuitOutcome::GoOn { unanswered } => {
                if !unanswered.is_empty() {
                    tracing::warn!("stickies: {} did not answer before quitting", unanswered.len());
                }
                service.quit_cleared.store(true, Ordering::SeqCst);
                let app = handle.clone();
                let _ = handle.run_on_main_thread(move || {
                    if let Err(said) = crate::ipc::commands::quit_by_user(&app) {
                        crate::startup::warn(crate::startup::Alert { title: "Dibs did not quit".into(), message: said, reveal: None });
                    }
                });
            }
        }
    });
    true
}

/// A sticky's answer to [`QUIT_REQUESTED`]: `unsaved` is why it could not write what it held.
#[tauri::command(async)]
pub fn sticky_quit_answer(app: AppHandle, note_id: String, request: u64, unsaved: Option<String>) -> Result<(), String> {
    answered("sticky_quit_answer", || {
        service(&app)?.quit.answer(request, &note_id, unsaved);
        Ok(())
    })
}

/// What a paste from the hub does while Dibs is in front ([`paste_target`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteTarget {
    /// Into this sticky, the one the hub was summoned from.
    Sticky(String),
    /// Nowhere Dibs can paste: the usual refusal.
    None,
}

/// Where a paste from the hub goes when Dibs itself is in front: the sticky that had the keyboard
/// when the hub took it, if it is still open; else nowhere (re-check #9). Pure.
pub fn paste_target(key_sticky: Option<&str>, open: &dyn Fn(&str) -> bool) -> PasteTarget {
    match key_sticky {
        Some(id) if open(id) => PasteTarget::Sticky(id.to_owned()),
        _ => PasteTarget::None,
    }
}

/// Sent to one sticky's page: put this text in, where the caret is (`StickySurface`).
pub const INSERT: &str = "sticky:insert";

/// A paste from the hub (`ipc::commands::paste_clip`) while Dibs is in front: into the sticky
/// the hub was summoned from, as its page's own edit — undoable, saved by the editor — instead of a
/// synthetic ⌘V Dibs would type into itself. `None`: no sticky is that target, and the paste is
/// refused as before. Never a hidden clip's text: a sticky shows a note on screen for good (bug
/// class 7), so that is refused, saying why — nor one sync keeps on this Mac, since the note syncs.
pub fn paste_into_sticky(app: &AppHandle, clip_id: &str) -> Option<Result<(), String>> {
    let service = app.try_state::<Service>()?;
    let key = lock(&service.key_sticky).clone();
    let PasteTarget::Sticky(note_id) = paste_target(key.as_deref(), &|id| app.get_webview_window(&label_for(id)).is_some()) else {
        return None;
    };
    let state = app.try_state::<AppState>()?;
    Some((|| {
        let text = super::from_clip::text_for_sticky(&state.store, &state.settings, clip_id)?;
        // To every window, with the id, as CLOSE_REQUESTED is (`watch`): the sticky that holds it
        // takes it. The clip is a shown one, and every window is Dibs's own page.
        app.emit(INSERT, serde_json::json!({ "noteId": note_id, "text": text })).map_err(|e| e.to_string())?;
        // The hub out of the way, on the main thread, where a panel is hidden.
        let panels = state.panels.clone();
        let _ = app.run_on_main_thread(move || panels.hide(crate::contracts::SurfaceId::Clipboard));
        if let (Some(window), Some(layout)) = (app.get_webview_window(&label_for(&note_id)), service.stickies.get(&note_id)) {
            bring_up(&window, &layout, true, false);
        }
        Ok(())
    })())
}

/// A note was written here by something other than its sticky — Ask's "append to a note": an open
/// sticky of it reads it again, as it does for another Mac's change ([`NOTE_CHANGED`]).
pub fn note_changed_here(app: &AppHandle, note_id: &str) {
    let Some(service) = app.try_state::<Service>() else { return };
    if service.stickies.get(note_id).is_some() {
        if let Err(e) = app.emit(NOTE_CHANGED, note_id.to_owned()) {
            tracing::warn!("stickies: could not tell a sticky its note changed: {e}");
        }
    }
}

/// A sync round wrote or removed notes (`sync::store_history::NotesChanged`, on the sync thread):
/// a sticky whose note another Mac deleted is told so, as one deleted here is ([`note_gone`]),
/// and one whose note another Mac changed is told to read it again ([`NOTE_CHANGED`]) — to every
/// window with the id, as [`CLOSE_REQUESTED`] is, and the sticky that holds it answers.
pub fn notes_synced(app: &AppHandle, applied: &[crate::sync::store_history::NoteApplied]) {
    let Some(service) = app.try_state::<Service>() else { return };
    for follow in super::follow_synced(&service.stickies, applied) {
        match follow {
            super::Follow::Close(id) => note_gone(app, &id, Gone::Elsewhere),
            super::Follow::Reread(id) => {
                if let Err(e) = app.emit(NOTE_CHANGED, id) {
                    tracing::warn!("stickies: could not tell a sticky its note changed: {e}");
                }
            }
        }
    }
}

// ── The menu bar item ────────────────────────────────────────────────────────

/// What the item says now: "New sticky" with none, else whether the next click shows or hides.
pub fn tray_label(app: &AppHandle) -> &'static str {
    match app.try_state::<Service>() {
        Some(service) if service.stickies.count() > 0 => {
            if service.hidden.load(Ordering::SeqCst) {
                "Show stickies"
            } else {
                "Hide stickies"
            }
        }
        _ => "New sticky",
    }
}

/// Keep the item `tray.rs` built, so it can be retitled.
pub fn set_tray_item(app: &AppHandle, item: tauri::menu::MenuItem<tauri::Wry>) {
    if let Some(service) = app.try_state::<Service>() {
        *lock(&service.tray_item) = Some(item);
    }
}

fn retitle_tray(app: &AppHandle) {
    let Some(service) = app.try_state::<Service>() else { return };
    let label = tray_label(app);
    let item = lock(&service.tray_item).clone();
    if let Some(item) = item {
        if let Err(e) = item.set_text(label) {
            tracing::warn!("stickies: could not retitle the menu bar item: {e}");
        }
    }
}

/// A click on the item, or the shortcut: what the item says — a new sticky when there are none,
/// else show or hide them all. Off the calling thread: making a sticky builds a window.
pub fn tray_clicked(app: &AppHandle) {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let count = handle.try_state::<Service>().map_or(0, |s| s.stickies.count());
        // Neither the menu bar nor a global chord can draw a refusal, and a failure the user can
        // act on must reach the screen (AGENTS.md §1.1): a disk that would not take the new note,
        // say. The alert startup uses, which is in front of everything.
        let say = |title: &str, message: String| {
            crate::startup::warn(crate::startup::Alert { title: title.into(), message, reveal: None });
        };
        // Off, the item is not drawn and the chord not bound ([`switched`]); a click that reaches
        // here anyway — an item the menu would not give back — says why rather than doing nothing.
        if handle.try_state::<AppState>().is_some_and(|state| !stickies_on(&state.settings)) {
            say("Stickies are off", OFF.to_owned());
            return;
        }
        if count == 0 {
            match new_sticky(&handle) {
                Ok(Some((_, Some(warning)))) => say("A new sticky's place was not saved", warning),
                Ok(_) => {}
                Err(said) => say("Dibs could not make a sticky", said),
            }
        } else if let Err(said) = toggle(&handle) {
            say("Dibs could not show or hide the stickies", said);
        }
    });
}

// ── The global shortcut ──────────────────────────────────────────────────────

/// Hand the backend over (`lib.rs`, once the shortcut plugin is in).
pub fn set_hotkeys(app: &AppHandle, hotkeys: Arc<dyn crate::platform::Hotkeys>) {
    if let Some(service) = app.try_state::<Service>() {
        *lock(&service.chord.backend) = Some(hotkeys);
    }
}

/// Register the stored chord; the reason, when the OS refused it.
fn bind_hotkey(app: &AppHandle) -> Option<String> {
    let service = app.try_state::<Service>()?;
    let state = app.try_state::<AppState>()?;
    let (accelerator, outcome) =
        service.chord.bind_configured(&state.hotkeys, || configured_chord(&state.settings))?;
    match outcome {
        Ok(()) => {
            if !accelerator.trim().is_empty() {
                tracing::info!("global hotkey {accelerator} shows and hides the stickies");
            }
            None
        }
        Err(e) => Some(format!(
            "The shortcut for showing and hiding stickies could not be set ({e}). Another app may be \
             using it; choose another in Settings › Hotkeys."
        )),
    }
}

fn bind_hotkey_at_launch(app: &AppHandle) {
    if let Some(said) = bind_hotkey(app) {
        // A chord that silently does nothing is the bug AGENTS.md §1.1 opens with.
        crate::startup::warn(crate::startup::Alert {
            title: "A Dibs shortcut is not working".into(),
            message: said,
            reveal: None,
        });
    }
}

/// `set_setting`'s arm for [`HOTKEY_KEY`]: re-register now. The refusal, for the Settings pane.
pub fn rebind_hotkey(app: &AppHandle) -> Option<String> {
    bind_hotkey(app)
}

/// The chord to register: the stored one while Stickies are on, none while off — so the key goes
/// back to every other app, and a press cannot reach [`tray_clicked`] to make a sticky.
fn configured_chord(settings: &crate::settings::Settings) -> String {
    if stickies_on(settings) {
        settings.get_str(HOTKEY_KEY).unwrap_or_default()
    } else {
        String::new()
    }
}

/// `set_setting`'s arm for [`ENABLED_KEY`]: the menu bar item drawn or taken away (`tray.rs`), the
/// chord bound or released — and, switched off, any stickies "Hide stickies" put away shown again:
/// with the item, `>` and the chord gone, nothing else could bring them back before a relaunch,
/// and the stickies already open stay. The chord's refusal, for the Settings pane.
pub fn switched(app: &AppHandle) -> Option<String> {
    let on = on_in(app);
    crate::tray::show_stickies_item(app, on);
    if !on {
        if let Some(service) = app.try_state::<Service>() {
            if service.hidden.swap(false, Ordering::SeqCst) {
                show_all(app, &service);
            }
        }
        retitle_tray(app);
    }
    rebind_hotkey(app)
}

/// Whether `fired` is the stickies' shortcut — and if so, the stickies were shown or hidden.
/// Called first by the global shortcut handler (`lib.rs`), on the main thread, so the work goes to
/// a thread of its own.
pub fn hotkey_fired(app: &AppHandle, fired: &tauri_plugin_global_shortcut::Shortcut) -> bool {
    let Some(service) = app.try_state::<Service>() else { return false };
    let matches = service.chord.claims(fired);
    if matches {
        // The same as the menu bar item, so the chord never does nothing: with no stickies yet it
        // makes one.
        tray_clicked(app);
    }
    matches
}

#[cfg(test)]
mod tests {
    use super::Chord;
    use crate::platform::fake::FakeHotkeys;
    use crate::platform::Hotkeys as _;
    use std::sync::Arc;
    use tauri_plugin_global_shortcut::Shortcut;

    /// The stickies' chord set to ⌃⌘V, which the hub holds: the OS refuses it to the stickies, and
    /// a press of ⌃⌘V must go on opening the hub rather than showing and hiding stickies.
    #[test]
    fn a_chord_the_os_refused_to_the_stickies_never_takes_the_hubs_press() {
        let os = Arc::new(FakeHotkeys::new());
        os.register("clipboard", "CmdOrCtrl+Ctrl+V").unwrap();
        let chord = Chord::default();
        *super::lock(&chord.backend) = Some(os.clone());
        let hub: Shortcut = "CmdOrCtrl+Ctrl+V".parse().unwrap();

        assert!(chord.bind("CmdOrCtrl+Ctrl+V").unwrap().is_err(), "the hub holds it");
        assert!(!chord.claims(&hub), "refused, so the hub's press stays the hub's");

        let own: Shortcut = "Alt+CmdOrCtrl+J".parse().unwrap();
        assert!(chord.bind("Alt+CmdOrCtrl+J").unwrap().is_ok());
        assert!(chord.claims(&own) && !chord.claims(&hub));

        // Unbound again: nothing is the stickies', and the OS holds nothing for them.
        assert!(chord.bind("").unwrap().is_ok());
        assert!(!chord.claims(&own));
        assert_eq!(os.registered(), [("clipboard".to_owned(), "CmdOrCtrl+Ctrl+V".to_owned())]);
    }

    /// A register that waits, once, until the test lets it go — `MacHotkeys::register` waits for
    /// the main thread, which is where the second rebind overtakes the first.
    struct Parked {
        inner: FakeHotkeys,
        armed: std::sync::atomic::AtomicBool,
        parked: std::sync::Mutex<std::sync::mpsc::Sender<()>>,
        go: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    }

    impl crate::platform::Hotkeys for Parked {
        fn register(&self, id: &str, accelerator: &str) -> crate::platform::Result<()> {
            if self.armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
                self.parked.lock().unwrap().send(()).unwrap();
                self.go.lock().unwrap().recv().unwrap();
            }
            self.inner.register(id, accelerator)
        }

        fn unregister(&self, id: &str) {
            self.inner.unregister(id);
        }
    }

    /// `set_setting` runs off the main thread in 0.4.0, so two edits of the stickies' chord can be
    /// in flight at once — set, then cleared at once. Unturned, the clear read "none", released a
    /// chord the OS did not hold yet and finished; then the set's registration landed, and the
    /// chord was taken from every app with the setting empty. The stickies bind in the hotkey
    /// registry's turn (final hunt 040 #8's), the read of the setting inside it, so the one that
    /// reads last binds last. A bounded count of yields, never a time.
    #[test]
    fn two_rebinds_at_once_leave_what_the_setting_says_last() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let (parked_tx, parked_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel();
        let os = Arc::new(Parked {
            inner: FakeHotkeys::new(),
            armed: AtomicBool::new(true),
            parked: std::sync::Mutex::new(parked_tx),
            go: std::sync::Mutex::new(go_rx),
        });
        let registry = crate::hotkeys::registry::HotkeyRegistry::new(os.clone());
        let chord = Chord::default();
        *super::lock(&chord.backend) = Some(os.clone());
        let stored = std::sync::Mutex::new("Alt+CmdOrCtrl+J".to_owned());
        let cleared = AtomicBool::new(false);

        std::thread::scope(|scope| {
            let set = scope.spawn(|| chord.bind_configured(&registry, || super::lock(&stored).clone()));
            parked_rx.recv().unwrap();
            *super::lock(&stored) = String::new();
            let clear = scope.spawn(|| {
                let done = chord.bind_configured(&registry, || super::lock(&stored).clone());
                cleared.store(true, Ordering::SeqCst);
                done
            });
            // A deadline, not a count of yields: under the whole suite's load (the container release gate,
            // 2026-12-07) a count ran out in milliseconds, before the thread or task it waits for was scheduled.
            let give_up_at = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while std::time::Instant::now() < give_up_at {
                if cleared.load(Ordering::SeqCst) {
                    break;
                }
                std::thread::yield_now();
            }
            go_tx.send(()).unwrap();
            assert!(set.join().unwrap().unwrap().1.is_ok());
            assert!(clear.join().unwrap().unwrap().1.is_ok());
        });

        assert!(os.inner.registered().is_empty(), "{:?}", os.inner.registered());
        assert!(!chord.claims(&"Alt+CmdOrCtrl+J".parse().unwrap()));
    }

    /// The re-check of st040 (#9): a paste from the hub while Dibs is in front goes into the
    /// sticky the hub was summoned from — if it is still open — and otherwise is refused as before.
    #[test]
    fn a_paste_from_the_hub_goes_into_the_sticky_it_was_summoned_from() {
        use super::{paste_target, PasteTarget};
        let open = |id: &str| id == "a";
        assert_eq!(paste_target(Some("a"), &open), PasteTarget::Sticky("a".into()));
        assert_eq!(paste_target(Some("b"), &open), PasteTarget::None, "closed since");
        assert_eq!(paste_target(None, &open), PasteTarget::None, "no sticky had the keyboard");
    }

    /// `fn_name`'s body in `src`, whitespace-flattened, bounded to the next ` fn ` after its own
    /// signature so the literals in these tests cannot satisfy a probe.
    fn body_of<'a>(flat: &'a str, signature: &str) -> &'a str {
        let start = flat.find(signature).unwrap_or_else(|| panic!("{signature} is gone"));
        let rest = &flat[start..];
        let end = rest[signature.len()..].find(" fn ").map_or(rest.len(), |i| i + signature.len());
        &rest[..end]
    }

    fn flat_source() -> String {
        include_str!("commands.rs").split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// Review focus 5: a door Task 3's front end forgets still reaches Rust, so each command that
    /// makes a sticky asks the switch before it makes anything — the note included, so "Make a
    /// sticky" off leaves no orphan note behind. The menu bar and the chord share `tray_clicked`,
    /// which asks it before `new_sticky`; the toggle makes nothing (and asks for its own reason,
    /// `a_stale_show_or_hide_is_refused_while_stickies_are_off`).
    #[test]
    fn every_command_that_makes_a_sticky_asks_the_switch_first() {
        let flat = flat_source();
        for (signature, guard, maker) in [
            ("pub fn sticky_make(", "refuse_while_off(&app)?;", "make_with("),
            ("pub fn sticky_new(", "refuse_while_off(&app)?;", "new_sticky("),
            ("pub fn note_from_clip(", "refuse_while_off(&app)?;", "make_note("),
            ("pub async fn note_from_image(", "refuse_while_off(&app)?;", "read_for("),
            ("pub fn tray_clicked(", "stickies_on(", "new_sticky("),
        ] {
            let body = body_of(&flat, signature);
            let check = body.find(guard).unwrap_or_else(|| panic!("{signature} does not ask the switch"));
            let made = body.find(maker).unwrap_or_else(|| panic!("{signature} no longer calls {maker}"));
            assert!(check < made, "{signature} asks the switch after {maker}");
        }
        // The chord reaches a sticky only through `tray_clicked`, and the toggle never makes one.
        for signature in ["pub fn hotkey_fired(", "pub fn stickies_toggle(", "fn toggle("] {
            let body = body_of(&flat, signature);
            assert!(!body.contains("new_sticky(") && !body.contains("make_with("), "{signature} makes a sticky");
        }
        assert!(body_of(&flat, "pub fn hotkey_fired(").contains("tray_clicked(app)"));
    }

    /// Review focus 4: "Show or hide stickies" from a `>` row drawn before Stickies went off. The
    /// toggle makes nothing, but hiding is as bad: with the menu bar item, `>` and the chord gone,
    /// stickies hidden then could not be shown again before a relaunch. So it is refused with the
    /// sentence, before it hides anything.
    #[test]
    fn a_stale_show_or_hide_is_refused_while_stickies_are_off() {
        let flat = flat_source();
        let body = body_of(&flat, "pub fn stickies_toggle(");
        let check = body.find("refuse_while_off(&app)?;").expect("stickies_toggle does not ask the switch");
        let toggled = body.find("toggle(&app)").expect("stickies_toggle no longer toggles");
        assert!(check < toggled, "the switch is asked after the stickies are hidden");
    }

    /// Each refusal names the switch, so the way back is in the sentence — it is what the door's
    /// own error toast says (AGENTS.md §1.1: a failure the user can act on reaches the screen).
    #[test]
    fn the_switch_refuses_with_a_way_back() {
        let dir = tempfile::tempdir().unwrap();
        let settings = crate::settings::Settings::load(dir.path());
        assert!(super::stickies_on(&settings), "Stickies ship on");
        assert!(super::refuse_unless_on(&settings).is_ok());
        settings.set(super::ENABLED_KEY, serde_json::json!(false)).unwrap();
        assert!(!super::stickies_on(&settings));
        let refused = super::refuse_unless_on(&settings).expect_err("off is refused");
        let label = crate::settings::schema::SCHEMA
            .iter()
            .find(|d| d.key == super::ENABLED_KEY)
            .expect("stickies.enabled is in the schema")
            .label;
        assert!(refused.contains(label) && refused.contains("Settings › General"), "{refused}");
    }

    /// Review focus 4: Stickies switched off with stickies on screen. They stay — reopened at the
    /// next launch, closable with their own ✕, their switches still working, a deleted note's typing
    /// still kept — because off means "make no new one", not "take mine away". None of these asks
    /// the switch.
    #[test]
    fn turning_stickies_off_leaves_open_stickies_alone_and_makes_no_new_one() {
        let flat = flat_source();
        for signature in [
            "pub fn restore_at_launch(",
            "pub fn sticky_view(",
            "pub fn sticky_close(",
            "pub fn sticky_change(",
            "pub fn sticky_focus_if_open(",
            "pub fn sticky_keep_as_new(",
            "pub fn sticky_quit_answer(",
        ] {
            let body = body_of(&flat, signature);
            assert!(
                !body.contains("refuse_while_off(") && !body.contains("stickies_on("),
                "{signature} asks the switch, so an open sticky stops working when it is off"
            );
        }
        // And the switch's own arm brings back stickies "Hide stickies" put away: with the menu bar
        // item, `>` and the chord gone, nothing else could show them again until a relaunch.
        let switched = body_of(&flat, "pub fn switched(");
        assert!(switched.contains("show_all("), "hidden stickies stay hidden with no way to show them");
        assert!(switched.contains("rebind_hotkey(app)") && switched.contains("show_stickies_item("));
    }

    /// The chord a Stickies switch that is off registers: none. Off, the OS holds nothing for the
    /// stickies, so the key goes back to every other app; on again, the stored chord is bound.
    #[test]
    fn the_stickies_chord_is_released_while_stickies_are_off() {
        let dir = tempfile::tempdir().unwrap();
        let settings = crate::settings::Settings::load(dir.path());
        settings.set(super::HOTKEY_KEY, serde_json::json!("Alt+CmdOrCtrl+J")).unwrap();
        let os = Arc::new(FakeHotkeys::new());
        let chord = Chord::default();
        *super::lock(&chord.backend) = Some(os.clone());

        assert_eq!(super::configured_chord(&settings), "Alt+CmdOrCtrl+J");
        assert!(chord.bind(&super::configured_chord(&settings)).unwrap().is_ok());
        assert_eq!(os.registered(), [("stickies".to_owned(), "Alt+CmdOrCtrl+J".to_owned())]);

        settings.set(super::ENABLED_KEY, serde_json::json!(false)).unwrap();
        assert_eq!(super::configured_chord(&settings), "");
        assert!(chord.bind(&super::configured_chord(&settings)).unwrap().is_ok());
        assert!(os.registered().is_empty(), "{:?}", os.registered());
        assert!(!chord.claims(&"Alt+CmdOrCtrl+J".parse().unwrap()));
        // And `bind_hotkey` reads the setting through it, inside the registry's turn.
        assert!(body_of(&flat_source(), "fn bind_hotkey(").contains("configured_chord(&state.settings)"));
    }

    /// The hub's panel tells a sticky's keyboard from its own by the window title; a title changed
    /// on one side only would make the chord hide the hub from a sticky again.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_window_title_is_the_one_the_panel_reads() {
        assert_eq!(super::STICKY_TITLE, crate::platform::macos::stickies::STICKY_TITLE);
    }
}
