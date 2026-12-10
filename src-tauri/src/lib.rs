//! Dibs — a clipboard manager and an instant-AI launcher over one Rust core.
//!
//! Architecture rule: this crate owns all state, all persistence, and every
//! native call. A webview is a view and an input handler, nothing more.
//!
//! This file is orchestrator-owned. If you are a parallel stream, append your
//! `pub mod` line and your `invoke_handler` entry — and touch nothing else.

pub mod actions;
pub mod ai;
pub mod capture;
pub mod contracts;
pub mod tray;
pub mod tray_icon;
pub mod window_state;
pub mod hotkeys;
pub mod ipc;
pub mod platform;
pub mod secrets;
pub mod self_write;
pub mod settings;
pub mod stacks;
pub mod store;
/// Sync across your Macs (0.4.0): the Nest's record framing, its shared-secret encryption, the
/// merge, the stored lattice, the engine's rounds, and the service the app runs them through.
///
/// Wired here: `SyncService` is managed state, its loop runs rounds on its own thread, the
/// commands below are its IPC, and the capture and edit paths tell it what the user did
/// (`sync::service::tell`). It writes the user's folder only when `sync.enabled` is on (the
/// default) and only with a key this Mac holds.
///
/// The engine itself stays PORTABLE — pure logic above `backend/local_folder.rs` and `persist.rs`,
/// no `#[cfg(target_os)]` — and its macOS halves (the Keychain, the hardware id, iCloud Drive's
/// placeholders) are in `platform::macos::sync_support`.
pub mod sync;
pub mod surfaces;
pub mod updates;
pub mod private_files;
pub mod diagnostics;
pub mod instance;
pub mod startup;
pub mod login_item;
pub mod answers;
pub mod recall;
/// The Obsidian vault: detection, the `vault-index.db` sidecar index, the watcher, and the
/// safe writers behind the `obsidian.*` verbs.
pub mod vault;
/// `!` commands from the field: the runner, `commands.db`, the classifier (`next`'s G7).
pub mod shell;
/// `/` and `~` in the field: files by path and by Spotlight name, opened only when that runs
/// nothing (`prefix.ts`, `G8`).
pub mod files;
/// ⌘⇧T on the Mac: Apple's Translation framework behind a seam, and when it is used rather than a
/// model (`translate::route`).
pub mod translate;
/// Apple Shortcuts from the field: listed off the keystroke path, run on ↵ by identifier, their
/// output pasted from the card; and each one a verb on a clip (`shortcuts/`).
pub mod shortcuts;
/// Calendar and Reminders from the field: `next meeting`, `agenda`, `remind me at 5 to …` —
/// EventKit on one thread, read and written only on ↵ (`agenda/`).
pub mod agenda;
/// Boards: clips put together under a name, reached by `@boards` and filled by "Add to board…"
/// (`boards/`, 0.4.0, stream BS).
pub mod boards;
/// Snippets: `;name` in the field, with placeholders, pasted from what Rust holds (`snippets/`,
/// 0.4.0, stream BS).
pub mod snippets;
/// System Settings from the field: `display`, ↵, and the Displays pane opens — read from macOS's
/// own files, opened by an id Rust turns into the URL; and Keep Awake, Wi‑Fi on/off and Start
/// Screen Saver as commands (`settings_panes/`, 0.4.0, stream FX-SS).
pub mod settings_panes;
/// Stickies: a note kept on screen in a window of its own, reopened where it was left at launch;
/// the layout in `stickies.json`, the text in the notes table (`stickies/`).
pub mod stickies;
/// Where the history lives: Tauri's folder for the bundle id, and no other (`data_dir.rs`).
pub mod data_dir;
/// What Dibs says about privacy, from the tables that decide it: every network call
/// (`privacy::network`, held to the source by `tests/network_calls.rs`), 0.5.0, S-PRIV.
pub mod privacy;
/// Import from Maccy, Clipy and Flycut, through the capture pipeline (`import/`, 0.5.0, S-IMP).
pub mod import;
/// Export the history, notes and snippets to a folder of plain files (`export/`, 0.5.0, S-IMP).
pub mod export;
/// Measurement mode, off unless `DIBS_MEASURE` names a file: launch milestones and the page's
/// paints, names and numbers only, for `docs/numbers.md` (`measure.rs`, 0.5.0, S-NUM).
pub mod measure;
/// A canonical, identity-checked root and the one descriptor-relative walker used by every
/// operation beneath a user-chosen folder.
pub mod fs_anchor;
/// Doors into private parsers for the fuzz targets in `src-tauri/fuzz/`. Compiled for `cargo
/// fuzz` (`--cfg fuzzing`) and for the tests, never into the app — see the module.
#[cfg(any(test, fuzzing))]
pub mod fuzzing;
/// Every 0.5.0-era name 0.5.1 needs, the guard against a 0.5.0 still running, and the history's
/// rename to `dibs.db` (`bridge_0_5_0.rs`, deleted in 0.5.2).
pub mod bridge_0_5_0;
/// The `dibs://` links to a clip, a note and an attached file, one home on this side of the IPC
/// (`links.rs`, 0.5.1).
pub mod links;

// `SurfaceId` is used ONLY inside the `#[cfg(target_os = "macos")]` setup block; ungated, it
// is an unused import on every other target, which `clippy --all-targets -- -D warnings`
// rejects. Nobody had seen that, because until `rust-gates.yml` landed no cargo step ran in CI
// and the only machine linting this crate was a Mac.
//
// `AppState` was gated the same way until `on_exit` (the `RunEvent::Exit` arm, every platform)
// began reading it: gated, the crate stopped compiling anywhere but macOS. On a platform whose
// setup never manages an `AppState`, `try_state` is `None` and `on_exit` returns at once.
#[cfg(target_os = "macos")]
use contracts::SurfaceId;
use ipc::commands::AppState;
use std::sync::Arc;
use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // First, before logging: the earliest moment the app's own code can stamp. Nothing unless
    // `DIBS_MEASURE` is set (`measure.rs`).
    measure::init_from_env();
    measure::mark(measure::Mark::Main);
    // DEBUG in development, INFO in a shipped build.
    //
    // The previous default was `dibs_lib=debug` unconditionally, which meant
    // every debug! in the tree fired in the release binary. That is how a log
    // line intended for a developer's terminal becomes a file on a user's disk:
    // the AI layer logs request specs at debug, and a request spec is built from
    // a user-typed base URL that may carry credentials. Redacting what those
    // lines print is the real fix (see ai::provider::redacted_url); not printing
    // them at all in production is the belt to its braces.
    //
    // `RUST_LOG` still overrides, so `RUST_LOG=dibs_lib=debug` gets the old
    // behaviour when someone is actually debugging.
    let default_filter = if cfg!(debug_assertions) {
        "dibs_lib=debug,warn"
    } else {
        // The log file uses this in every build (diagnostics.rs), so it has one home.
        diagnostics::SHIPPED_FILTER
    };

    // stdout as before, and `~/Library/Logs/Dibs/dibs.log` — every real launch discards
    // stdout, so until this a normally-launched copy left no log at all (diagnostics.rs).
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let log_file = diagnostics::init_tracing(
        default_filter,
        diagnostics::default_log_dir(home.as_deref()).as_deref(),
    );
    let build = format!(
        "{} · built {}",
        ipc::commands::build_label(),
        env!("DIBS_BUILT_AT").trim()
    );
    if let Some(path) = log_file {
        diagnostics::install_panic_hook(path, build.clone());
    }
    // Debug builds: one thread panics, so the hook can be watched working (diagnostics.rs).
    let _ = diagnostics::panic_probe(
        std::env::var_os(diagnostics::PANIC_PROBE_VAR).is_some(),
    );

    // What this process is running, read before anything can replace it (instance.rs).
    let running = instance::RunningBuild::capture();
    tracing::info!(
        "Dibs {} starting: {build}, pid {}, {}",
        env!("CARGO_PKG_VERSION"),
        std::process::id(),
        running.exe.display()
    );

    // FIRST, before every other plugin: a second launch must hand off and exit before any
    // other plugin has done work on its behalf (the plugin's own README, and instance.rs).
    let builder = tauri::Builder::default().plugin(instance::plugin(running.clone()));

    #[cfg(target_os = "macos")]
    let builder = builder.plugin(tauri_nspanel::init());

    // "Launch at login" under a fixed label, `com.ataiva.dibs`, not the plugin's default of the
    // product name, which would be "Dibs" (`login_item::LABEL` says why). A LaunchAgent, the
    // file `login_item` reads back; the builder has `macos_launcher` on macOS alone.
    let autostart = tauri_plugin_autostart::Builder::new().app_name(login_item::LABEL);
    #[cfg(target_os = "macos")]
    let autostart = autostart.macos_launcher(tauri_plugin_autostart::MacosLauncher::LaunchAgent);

    // NOTE: the global-shortcut plugin is registered inside `setup` rather than
    // here, because it needs a handler closure that captures the surface
    // registry. Registering it in both places fails at startup with a
    // misleading "No such file or directory".
    builder
        .plugin(autostart.build())
        // Rust-side only: `src/updates/` drives it, and no capability grants the webview the
        // plugin's own `check`/`install` commands.
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            ipc::commands::get_settings,
            ipc::commands::get_settings_schema,
            ipc::commands::set_setting,
            ipc::commands::list_clips,
            ipc::commands::paste_clip,
            ipc::commands::paste_readiness,
            ipc::commands::hide_surface,
            ipc::commands::open_settings,
            ipc::commands::take_pending_pane,
            ipc::commands::tour_shown,
            ipc::commands::push_clip,
            ipc::commands::copy_text,
            ipc::commands::open_url,
            ipc::commands::list_conversations,
            ipc::commands::get_conversation,
            ipc::commands::list_saved_prompts,
            ipc::commands::app_info,
            ipc::commands::double_tap_status,
            ipc::commands::history_trim,
            ipc::commands::dismiss_history_trim,
            ipc::commands::clear_history,
            ipc::commands::quit_app,
            ipc::commands::get_clip,
            ipc::commands::set_ai_key,
            ipc::commands::delete_ai_key,
            ipc::commands::list_ai_providers,
            ipc::commands::ask_send,
            ipc::commands::ask_cancel,
            ipc::commands::ask_tool_decision,
            ipc::commands::ask_attachment,
            ipc::commands::toggle_pin,
            ipc::commands::set_clip_label,
            ipc::commands::set_clip_alias,
            ipc::commands::set_clip_secret,
            ipc::commands::delete_clip,
            ipc::commands::get_clip_image,
            ipc::commands::list_apps,
            ipc::commands::get_app_icon,
            ipc::commands::list_actions,
            ipc::commands::run_action,
            ipc::commands::stack_state,
            ipc::commands::stack_mark,
            ipc::commands::stack_clear,
            ipc::commands::stack_drain_next,
            ipc::commands::stack_join,
            ipc::commands::list_notes,
            ipc::commands::get_note,
            ipc::commands::create_note,
            ipc::commands::update_note,
            ipc::commands::delete_note,
            ipc::commands::set_note_pinned,
            ipc::commands::record_query_choice,
            ipc::commands::list_query_latches,
            ipc::commands::clear_query_latches,
            ipc::commands::permissions_state,
            ipc::commands::hotkey_conflicts,
            ipc::commands::database_recovery,
            ipc::commands::database_damage,
            ipc::commands::answer_query,
            ipc::commands::files_search,
            ipc::commands::files_open,
            files::commands::files_op,
            ipc::commands::paste_answer,
            ipc::commands::request_accessibility,
            ipc::commands::open_privacy_pane,
            ipc::commands::update_status,
            ipc::commands::check_for_updates,
            ipc::commands::install_update,
            ipc::commands::dismiss_update,
            ipc::commands::reveal_log,
            ipc::commands::instance_notice,
            ipc::commands::dismiss_instance_notice,
            ipc::commands::switch_to_requested_build,
            ipc::commands::capture_refusal,
            ipc::commands::dismiss_capture_refusal,
            ipc::commands::undo_delete,
            ipc::commands::erase_history,
            ipc::commands::reset_shell_history,
            ipc::commands::deleted_items,
            ipc::commands::erase_deleted_items,
            ipc::commands::forget_notice,
            ipc::commands::clear_notice,
            ipc::commands::screenshots_stored_twice,
            ipc::commands::reclaim_screenshots,
            ipc::commands::paste_text,
            ipc::commands::semantic_search,
            ipc::commands::open_clip_source,
            ipc::commands::paste_clip_as_quote,
            ipc::commands::recall_status,
            ipc::commands::structure_preview,
            ipc::commands::paste_structure,
            vault::commands::vault_status,
            vault::commands::vault_search,
            vault::commands::vault_open,
            vault::commands::vault_open_link,
            vault::commands::vault_link,
            vault::commands::vault_templates,
            vault::commands::vault_append_clip,
            vault::commands::vault_create_from_clip,
            vault::commands::vault_choose_folder,
            vault::commands::vault_rebuild,
            sync::commands::sync_status,
            sync::commands::sync_set_enabled,
            sync::commands::sync_choose_folder,
            sync::commands::sync_set_folder,
            sync::commands::sync_recovery_code,
            sync::commands::sync_join,
            sync::commands::sync_now,
            sync::commands::sync_pause,
            sync::commands::sync_erase_synced_data,
            sync::commands::sync_dismiss_note,
            sync::commands::sync_retry_erase,
            sync::commands::sync_lost_mac,
            sync::commands::sync_start_here,
            sync::commands::sync_check_key,
            sync::commands::sync_forget_mac,
            sync::commands::sync_folder_choices,
            sync::commands::sync_check_folder,
            ipc::commands::sync_copy_recovery_code,
            sync::commands::sync_remove_copy,
            sync::commands::sync_upload_size,
            sync::commands::sync_dismiss_left,
            sync::commands::sync_follow_key,
            vault::commands::vault_erase_index,
            vault::commands::vault_notes_migrate,
            ipc::commands::shell_classify,
            ipc::commands::shell_arm,
            ipc::commands::shell_enable,
            ipc::commands::shell_run,
            ipc::commands::shell_kill,
            ipc::commands::shell_keep_running,
            ipc::commands::shell_history,
            ipc::commands::shell_get_run,
            ipc::commands::shell_last,
            ipc::commands::shell_pin,
            ipc::commands::shell_alias,
            ipc::commands::shell_delete,
            ipc::commands::shell_env_refresh,
            ipc::commands::shell_cwd,
            ipc::commands::shell_expand,
            ipc::commands::shell_paste,
            ipc::commands::shell_copy,
            ipc::commands::shell_open_terminal,
            ipc::commands::shell_ask_context,
            ipc::commands::shell_suggestions,
            ipc::commands::ask_on_device_status,
            ipc::commands::ask_open_settings_pane,
            ipc::commands::ask_selection,
            ipc::commands::ask_verb,
            shortcuts::commands::shortcuts_status,
            shortcuts::commands::shortcuts_search,
            shortcuts::commands::shortcuts_run,
            shortcuts::commands::shortcuts_cancel,
            shortcuts::commands::shortcuts_paste,
            shortcuts::commands::shortcuts_copy,
            agenda::commands::agenda_preview,
            agenda::commands::agenda_run,
            agenda::commands::agenda_peek,
            agenda::commands::agenda_undo,
            agenda::commands::agenda_access,
            shortcuts::commands::shortcuts_stop_verbs,
            boards::commands::boards_list,
            boards::commands::board_create,
            boards::commands::board_rename,
            boards::commands::board_move,
            boards::commands::board_delete,
            boards::commands::board_undo_delete,
            boards::commands::board_clips,
            boards::commands::board_add,
            boards::commands::board_remove,
            boards::commands::board_restore_member,
            boards::commands::board_move_clip,
            boards::commands::boards_for_clip,
            snippets::commands::snippets_list,
            snippets::commands::snippet_get,
            snippets::commands::snippet_create,
            snippets::commands::snippet_from_clip,
            snippets::commands::snippet_update,
            snippets::commands::snippet_set_secret,
            snippets::commands::snippet_delete,
            snippets::commands::snippet_undo_delete,
            snippets::commands::snippet_check,
            snippets::commands::snippet_preview,
            snippets::commands::snippet_paste,
            snippets::commands::snippet_copy,
            settings_panes::commands::settings_panes_status,
            settings_panes::commands::settings_panes_search,
            settings_panes::commands::settings_panes_open,
            settings_panes::commands::settings_panes_copy_link,
            settings_panes::commands::settings_panes_icon,
            stickies::commands::sticky_view,
            stickies::commands::sticky_make,
            stickies::commands::sticky_new,
            stickies::commands::sticky_change,
            stickies::commands::sticky_close,
            stickies::commands::sticky_focus_if_open,
            stickies::commands::stickies_toggle,
            stickies::commands::note_from_clip,
            stickies::commands::note_from_clip_undo,
            stickies::commands::sticky_undo_answer,
            stickies::commands::sticky_hold,
            stickies::commands::sticky_keep_as_new,
            stickies::commands::sticky_held,
            stickies::commands::sticky_quit_answer,
            ipc::commands::list_installed_apps,
            ipc::commands::copy_image_text,
            stickies::commands::note_from_image,
            privacy::commands::privacy_facts,
            ipc::commands::delete_conversation,
            ipc::commands::conversations_citing_clip,
            import::commands::import_sources,
            import::commands::import_from,
            import::commands::import_choose_folder,
            import::commands::undo_import,
            import::commands::transfer_cancel,
            export::commands::export_history,
            measure::commands::measure_enabled,
            measure::commands::measure_mark,
            ipc::commands::shell_runs_given_clip,
        ])
        .setup(|app| {
            // The history's folder: Tauri's for the bundle id, and no other (`data_dir`).
            let tauri_dir = app.path().app_config_dir()?;
            let config_dir = tauri_dir.clone();
            // Neither failure below is handed to Tauri with `?`: Tauri panics on an `Err` from
            // `setup`, which was "Dibs quit unexpectedly" on every launch, with the remedy in
            // the log alone. `startup::refuse` says it in an alert and exits (startup.rs).
            if let Err(e) = private_files::create_dir_all(&config_dir) {
                startup::refuse(startup::for_config_dir(&config_dir, &e, diagnostics::live_log()));
            }
            // 0.5.0's history (`bridge_0_5_0::OLD_HISTORY`) becomes `store::HISTORY_FILE` here, before
            // anything below opens a file in the folder, and only once nothing has it open: a 0.5.0
            // still running would go on writing to files no longer called what it opened, so this
            // waits for it with a notice and stops with an alert if it never quits (the 0.5.1 plan's
            // Review Focus 1). And a log still holding a crashed 0.5.0's last writes is folded in
            // first, or renamed with the file, because SQLite finds a log only by its database's name
            // (Review Focus 2). A history 0.5.0 began beside `dibs.db` is left alone, and said.
            match bridge_0_5_0::before_open(&config_dir, bridge_0_5_0::old_copies_now, bridge_0_5_0::PATIENCE) {
                Ok(bridge_0_5_0::Opened::BesideOld(old)) => startup::warn(bridge_0_5_0::beside_old_alert(&old)),
                Ok(bridge_0_5_0::Opened::Nothing | bridge_0_5_0::Opened::Renamed { .. }) => {}
                Err(alert) => startup::refuse(alert),
            }
            // Then the saved keys move to the bundle id's Keychain services, before anything below
            // asks for one (`AiService`'s launch probe, sync's key): read under the old name, written
            // under the new, read back and compared, and only then deleted from the old, because a
            // lost key cannot be got back and one left behind can be moved again. Only after a 0.5.0
            // (its `.migrated` is here). macOS asks once, for the item its access list ties to the old
            // certificate; a key it would not give up stays where it was, and is said on screen.
            #[cfg(target_os = "macos")]
            match bridge_0_5_0::MacKeychain::login() {
                Ok(keychain) => {
                    if let Some(alert) = bridge_0_5_0::keychain_alert(&bridge_0_5_0::move_keychain(&config_dir, &keychain)) {
                        startup::warn(alert);
                    }
                }
                Err(e) => tracing::warn!("could not open the login keychain to move the saved keys to their new names: {e}"),
            }
            let history = config_dir.join(store::HISTORY_FILE);
            // Before anything below opens a file in it: an existing install's files are
            // 0644, and SQLite gives a new `-wal`/`-shm` the database's mode. Logs, never
            // fails the launch, and finishes `blobs/` on a detached thread of its own.
            let _ = private_files::tighten_at_launch(&config_dir);

            let settings = Arc::new(settings::Settings::load(&config_dir));
            // Before anything can change a setting: in the safe mode, "Launch at login" says
            // whether a login item is registered, or its first change starts a settings file that
            // deletes it at the next launch (`login_item::hold_in_safe_mode`, review M1).
            login_item::hold_in_safe_mode(&settings, std::env::var_os("HOME").as_deref().map(std::path::Path::new));
            // A `settings.json` that would not read has been moved aside and the launch paused
            // (`settings::store::fail_safe`); the user is told where it went, and the app goes on.
            if let Some(problem) = settings.unreadable() {
                startup::warn(startup::for_settings(problem));
            }
            // A handover's successor whose history is about to be copied aside and migrated says so
            // first, or the waiter takes the copy's minutes for a build that never started
            // (`instance::OPENING_TIMEOUT`).
            instance::report_opening_if_migrating(&history);
            // The copy taken before a migration runs here, on this thread, before any window: on a
            // long history it takes seconds, so a launch that migrates says so once it has taken
            // longer than a moment (`startup::while_upgrading`).
            let store = match startup::while_upgrading(&history, || store::recovery::open_or_recover(&history)) {
                Ok(store) => Arc::new(store),
                Err(e) => startup::refuse(startup::for_database(&e, diagnostics::live_log())),
            };
            measure::mark(measure::Mark::StoreOpened);
            // Before anything captures: a quit whose "Clear history when Dibs quits" erase
            // macOS cut short (logout ends the process inside `applicationWillTerminate:`) left
            // its marker, and the erase is finished now, before a copy can land in the history
            // it was meant to empty. The panel says so once (`forget_notice`). And a Clear killed
            // between its chunks is finished, under its own stamp, so the history is the Clear the
            // user asked for and one ⌘Z still puts it all back (`clear_notice`). Neither while
            // `settings.json` could not be read; an erase that fails is tried once and said
            // (`startup::finish_interrupted_erasures`).
            // The vault index's folder, so an erase finished here — before the vault service
            // starts — takes the index with the history (`vault::forget_index_with_history`).
            if let Ok(cache_dir) = app.path().app_cache_dir() {
                vault::set_cache_dir(&cache_dir);
            }
            if let Some(unfinished) = startup::finish_interrupted_erasures(&store, &settings, diagnostics::live_log()) {
                startup::warn(unfinished);
            }
            // Blob files no row names — a crash between a blob and its row, a full disk
            // mid-write, an erasure killed before it unlinked — are reclaimed here, after
            // the erasures above have unlinked what they could, on a thread of its own. It
            // spares anything written in the last few minutes, so a capture racing it (this
            // process's, or a predecessor's finishing its last copy) keeps its files. Not while
            // `settings.json` could not be read, like the erasures (`startup::sweep_orphaned_blobs`).
            let _ = startup::sweep_orphaned_blobs(&store, &settings, &config_dir);
            // The daily `integrity_check` the launch's `quick_check` leaves out — an index out of
            // step with its rows is damage it cannot see — on a background thread of its own, on
            // its own read-only connection, while the history is idle; and the one place damage a
            // query meets is carried to the hub from. What it finds, the next launch repairs
            // through `open_or_recover` above (`store::integrity`).
            {
                let damaged = app.handle().clone();
                let spawned = store::integrity::spawn(store.clone(), move |damage| {
                    ipc::events::emit_database_damaged(&damaged, damage)
                });
                if let Err(e) = spawned {
                    tracing::error!("could not start the daily integrity check: {e}");
                }
            }
            // Gated for the same reason as the two imports at the top of this file: the only
            // consumers are the restore and the geometry-saving closure where the panels are
            // built, and `app.manage(window_state.clone())`, all inside the macOS block. Loading it on a target with no
            // panel to restore would be work whose result nothing reads.
            #[cfg(target_os = "macos")]
            let window_state = Arc::new(window_state::WindowState::load(&config_dir));

            // Import and export, one at a time (`import::commands::Transfers`), with the folder
            // chooser macOS lets Dibs read another app's container through.
            app.manage(Arc::new(import::commands::Transfers::new({
                #[cfg(target_os = "macos")]
                let dialog: Option<Arc<dyn platform::FolderDialog>> = Some(Arc::new(platform::macos::MacFolderDialog));
                #[cfg(not(target_os = "macos"))]
                let dialog: Option<Arc<dyn platform::FolderDialog>> = None;
                dialog
            })));

            tracing::info!("config dir: {}", config_dir.display());

            #[cfg(target_os = "macos")]
            {
                use platform::macos::{MacClipboard, MacHotkeys, MacPaster};
                use platform::Panel;

                // Accessory policy: no Dock icon, absent from ⌘Tab. Dibs is an
                // overlay you summon, not an app you switch to — a Dock icon would
                // also let a click activate it and steal the focus the panel works
                // so hard to preserve.
                app.set_activation_policy(tauri::ActivationPolicy::Accessory);

                // Convert both windows into non-activating panels. A failure here
                // is fatal by design: a focus-stealing window would paste into
                // the wrong application, which is worse than not starting.
                let mut registry = surfaces::Surfaces::new();
                // `surface:hidden`, on every route that takes a panel off screen — the hub
                // empties its search field there, so a reopen is fresh (2026-10-26).
                let hidden_handle = app.handle().clone();
                registry.on_hidden(Arc::new(move |surface: SurfaceId| {
                    // The selection read for this opening goes with it (`ai::selection`).
                    if surface == SurfaceId::Clipboard {
                        ai::selection::shared().forget();
                    }
                    ipc::events::emit_surface_hidden(&hidden_handle, surface.label());
                }));
                for surface in [SurfaceId::Clipboard, SurfaceId::Ask] {
                    let panel =
                        Arc::new(platform::macos::panel::build(app.handle(), surface.label())?);

                    // Restore where the user last dragged this panel. Failure is
                    // non-fatal — the panel falls back to the configured popup
                    // position, which is a shrug rather than a bug. Applied by the panel,
                    // at once (`MacPanel::restore` says why not through Tauri).
                    if let Some(window) = app.get_webview_window(surface.label()) {
                        match window_state::restore_target(&window_state, surface, &window) {
                            Ok(Some(target)) => match panel.restore(target.origin, target.size) {
                                Ok(()) => tracing::debug!("restored geometry for {surface:?}"),
                                Err(e) => tracing::warn!("could not restore {surface:?}: {e}"),
                            },
                            Ok(None) => {}
                            Err(e) => tracing::warn!("could not restore {surface:?}: {e}"),
                        }

                        // Persist geometry when a panel loses focus rather than on every
                        // move: a drag fires a move event per frame, and each save is a JSON
                        // write plus a rename. The size is the panel's word for the user's
                        // size, not the window's measurement, which a small screen may have
                        // forced (`geometry::ChosenSize`).
                        let state = window_state.clone();
                        let w = window.clone();
                        let saving = panel.clone();
                        window.on_window_event(move |event| {
                            if let tauri::WindowEvent::Focused(false) = event {
                                let chosen = saving.size_to_remember();
                                if let Err(e) = window_state::save(&state, surface, &w, chosen) {
                                    tracing::debug!("could not save {surface:?} geometry: {e}");
                                }
                            }
                        });
                    }

                    registry.register(surface, panel as Arc<dyn Panel>);
                }
                registry.apply_capture_exclusion(&settings);
                let panels = Arc::new(registry);

                let paster: Arc<dyn platform::Paster> = Arc::new(MacPaster::new());
                let clipboard: Arc<dyn platform::Clipboard> = Arc::new(MacClipboard::new());

                if !paster.is_permitted() {
                    // Not fatal: the app runs in copy-only mode and the UI shows
                    // a banner. Failing to launch over a missing permission
                    // would be worse than degrading.
                    tracing::warn!(
                        "Accessibility not granted — paste-back disabled, \
                         running in copy-only mode"
                    );
                }

                let hotkey_backend: Arc<dyn platform::Hotkeys> =
                    Arc::new(MacHotkeys::new(app.handle().clone()));
                let hotkeys = Arc::new(hotkeys::registry::HotkeyRegistry::new(hotkey_backend));

                // The plugin must be registered BEFORE anything calls
                // `global_shortcut()`, which `bind_all_from_settings` does — the
                // accessor panics with "state() called before manage()"
                // otherwise. Registering it first also means the routing handler
                // is live before the first accelerator exists, so no keypress can
                // arrive unrouted.
                let routed_panels = panels.clone();
                let routed_settings = settings.clone();
                let routed_hotkeys = hotkeys.clone();
                app.handle().plugin(
                    tauri_plugin_global_shortcut::Builder::new()
                        .with_handler(move |_app, shortcut, event| {
                            use tauri_plugin_global_shortcut::ShortcutState;
                            if event.state() != ShortcutState::Pressed {
                                return;
                            }
                            // The stickies' optional chord is not a surface's (`stickies::commands`).
                            if stickies::commands::hotkey_fired(_app, shortcut) {
                                return;
                            }
                            // Matched on parsed shortcuts, not strings. The
                            // stored accelerator and `shortcut.to_string()` spell
                            // the same chord differently, so the old string
                            // comparison never matched and every hotkey silently
                            // did nothing. See `hotkeys::surface_for_shortcut`.
                            match hotkeys::surface_for_shortcut(&routed_hotkeys.all(), shortcut) {
                                Some(surface) => {
                                    // Every hotkey opens the *same* window. The
                                    // clipboard window is the hub, and Ask is a mode
                                    // inside it rather than a window of its own —
                                    // which is what the user meant by "the AI screen
                                    // and the clipboard screen seem like 2 completely
                                    // separate apps". ⌥Space is not "show Ask", it is
                                    // "show the hub, in Ask mode".
                                    //
                                    // The mode is carried on `surface:shown` rather
                                    // than in the URL because the window is created
                                    // once at startup and kept warm (spec §8.1); a
                                    // query parameter can only be read at load.
                                    let mode = surfaces::hub_mode_for(surface);
                                    let shown = routed_panels.toggle(
                                        SurfaceId::Clipboard,
                                        surfaces::position_from_settings(&routed_settings),
                                    );
                                    // Only when the toggle *showed* it. Announcing a
                                    // mode on the way out switched the hub to Ask as
                                    // it disappeared, so the next open landed there
                                    // instead of where the user had been.
                                    if shown {
                                        ipc::events::emit_surface_shown(
                                            _app,
                                            SurfaceId::Clipboard.label(),
                                            mode,
                                        );
                                    }
                                }
                                // Warn, not debug: an accelerator that fired and
                                // routed nowhere means a registered hotkey is dead,
                                // and the previous debug-level line is why that went
                                // unnoticed.
                                None => tracing::warn!(
                                    "accelerator fired but routed nowhere: {}",
                                    shortcut
                                ),
                            }
                        })
                        .build(),
                )?;

                // The stickies' chord, on a backend of its own over the same plugin; bound with the
                // stickies, once they are restored (`stickies::commands::restore_at_launch`).
                stickies::commands::install(app.handle(), &config_dir);
                stickies::commands::set_hotkeys(
                    app.handle(),
                    Arc::new(MacHotkeys::new(app.handle().clone())),
                );

                let failures = hotkeys::registry::bind_all_from_settings(&hotkeys, &settings);
                for (surface, err) in &failures {
                    tracing::error!("hotkey for {surface:?} unavailable: {err}");
                }

                // Say what actually bound, at INFO.
                //
                // Until this existed, "registered fine" and "no hotkey at all"
                // produced identical logs — a silent success and a silent absence
                // look the same, and only the failure path said anything. That
                // ambiguity cost a debugging round trip: the app reported
                // "capture started" and "menu bar icon ready", pressing the chord
                // did nothing, and there was no way to tell whether the
                // accelerator was live, taken by another application, or never
                // configured.
                //
                // An accelerator is also the one piece of configuration a user
                // cannot discover from the UI when the UI is what they cannot
                // open, so it belongs in the log a support question starts from.
                let bound = hotkeys.all();
                if bound.is_empty() {
                    tracing::warn!(
                        "no global hotkeys are bound — every surface must be opened \
                         from the menu bar or ⌘, in a panel"
                    );
                } else {
                    for (surface, accelerator) in &bound {
                        tracing::info!("global hotkey {accelerator} opens {surface:?}");
                    }
                }

                // Tap ⌘ twice: the same door as the chord, without the stretch. The
                // setting is read when the taps land rather than when watching starts, so
                // switching it off in Settings needs nothing torn down — and a double-tap
                // with it off costs one lookup.
                {
                    let panels = panels.clone();
                    let settings = settings.clone();
                    let handle = app.handle().clone();
                    platform::macos::double_tap::start(
                        app.handle().clone(),
                        Arc::new(move || {
                            if !settings
                                .get_bool(hotkeys::double_tap::SETTING_KEY)
                                .unwrap_or(true)
                            {
                                return;
                            }
                            let shown = panels.toggle(
                                SurfaceId::Clipboard,
                                surfaces::position_from_settings(&settings),
                            );
                            if shown {
                                ipc::events::emit_surface_shown(
                                    &handle,
                                    SurfaceId::Clipboard.label(),
                                    surfaces::hub_mode_for(SurfaceId::Clipboard),
                                );
                            }
                        }),
                    );
                }

                // Managed before any panel is shown: the webview begins loading
                // as soon as a window appears and invokes `get_settings` on
                // mount, so state that arrives later would race the first render.
                let focused_app: Arc<dyn platform::FocusedApp> =
                    Arc::new(platform::macos::MacFocusedApp::new());

                // The ⌘K palette's two halves. `Registry` is immutable once
                // built, and frecency is a trait object so the ranking can be
                // tested against an in-memory fake — the SQLite impl writes to
                // `action_usage`, which migration 1 already created for this.
                // The app verbs are registered here rather than inside
                // `with_builtins` because they are the only actions that hold a
                // platform handle: `Reveal in Finder`, the version and the Trash
                // are AppKit calls. A `with_builtins` that constructed the real
                // `MacBundles` would put a live `NSFileManager` behind every one
                // of the ~40 unit tests that build a registry.
                let bundles: Arc<dyn platform::Bundles> =
                    Arc::new(platform::macos::MacBundles::new());
                // About's "Reveal log in Finder". Managed only when there is a log to reveal.
                if let Some(path) = diagnostics::live_log() {
                    app.manage(diagnostics::LogFile {
                        path: path.to_path_buf(),
                        bundles: bundles.clone(),
                    });
                }
                // Real application icons for the launcher's rows, extracted once per
                // bundle and never on a keystroke. Built here because this is where the
                // `Bundles` handle exists; it does no I/O until a row asks for an icon.
                let icons = Arc::new(actions::appicon::IconCache::new(bundles.clone()));
                // `~` and `/` in the field open and reveal through the same handle (`files/`):
                // "where you just were" through the shell's probe, `places.db` beside the
                // history, and Dibs's own folders, which no file verb may touch.
                let app_folders: Vec<std::path::PathBuf> = [
                    app.path().app_config_dir(),
                    app.path().app_data_dir(),
                    app.path().app_local_data_dir(),
                    app.path().app_cache_dir(),
                ]
                .into_iter()
                .filter_map(Result::ok)
                // The history's folder as `data_dir` names it, which `own_folders_from` lists once
                // however many of the folders above are the same path.
                .chain(data_dir::own_folders(&tauri_dir))
                .collect();
                let home_dir = app.path().home_dir().ok();
                let own_settings = settings.clone();
                let files = Arc::new(
                    files::Files::new(bundles.clone(), shell::env::Identity::current().home)
                        .with_probe(Arc::new(platform::macos::shell::MacPlacesProbe))
                        .with_data_dir(config_dir.clone())
                        // Read at every use, so a sync folder chosen while the app runs is its own
                        // at once: listed, never acted on (`sync::service::own_folders`).
                        .with_live_own_folders(Box::new(move || {
                            ipc::commands::own_folders_from(
                                app_folders.iter().cloned().chain(sync::service::own_folders(
                                    sync::service::icloud_root(home_dir.as_deref()).as_deref(),
                                    &own_settings,
                                )),
                                home_dir.as_deref(),
                            )
                        })),
                );
                app.manage(files.clone());
                // The machine's own switches and the window mover. Both constructors do no
                // I/O, so they are safe here on the path to the first window.
                let controls: Arc<dyn platform::SystemControls> =
                    Arc::new(platform::macos::MacSystemControls::new());
                let windows: Arc<dyn platform::Windows> =
                    Arc::new(platform::macos::MacWindows::new());
                // The AI layer. Fails only if no TLS backend is available, which
                // is fatal by design like the rest of `setup` — Ask is a shipped
                // surface, and a build that cannot make an HTTPS request should
                // say so at launch rather than at the user's first question.
                // Built before the registry, which hands it to `ai.structure`.
                let ai = Arc::new(
                    ai::service::AiService::new(settings.clone(), store.clone())
                        .map_err(|e| tauri::Error::Anyhow(anyhow::anyhow!(e)))?,
                );
                ai.install_secrecy_listener();

                // The Obsidian vault. `new` does no I/O; `start` finds the vault and hands the
                // first index pass to the vault's own thread, so nothing here waits on a disk.
                // The index in `~/Library/Caches/<id>/`, out of Time Machine by default; made
                // 0700 like the data directory, because it is a copy of the vault's text.
                let cache_dir = app.path().app_cache_dir().unwrap_or_else(|_| config_dir.clone());
                let _ = private_files::create_dir_all(&cache_dir);
                let vault = vault::Vault::new(
                    &vault::Dirs { data: config_dir.clone(), cache: cache_dir },
                    settings.clone(),
                    app.path().home_dir().ok(),
                    Arc::new(vault::SystemOpener),
                );
                vault::commands::emit_changes_to(&vault, app.handle().clone());
                vault.set_folder_dialog(Arc::new(platform::macos::MacFolderDialog));
                vault.install();
                ai.install_vault(&vault);
                vault.start();
                app.manage(vault.clone());
                // The file verbs' handles (`actions::fileverbs`), also `files_op`'s.
                let announce_app = app.handle().clone();
                let announce_store = store.clone();
                let file_deps = actions::fileverbs::FileDeps {
                    files: files.clone(),
                    store: store.clone(),
                    settings: settings.clone(),
                    clipboard: clipboard.clone(),
                    focused_app: focused_app.clone(),
                    app_data_dir: config_dir.clone(),
                    announce_clip: Arc::new(move |outcome| {
                        ipc::commands::announce_new_clip(&announce_app, &announce_store, outcome);
                    }),
                    shell: Arc::new(platform::macos::file_ops::MacFileShell),
                    runner: Arc::new(files::system::SystemRunner),
                    recognizer: Some(Arc::new(platform::macos::MacRecognizer)),
                    vault: Some(vault.clone()),
                    confirmer: Arc::new(platform::macos::alert::MacAlertConfirmer),
                };
                app.manage(Arc::new(file_deps.clone()));
                let actions = {
                    let mut registry = actions::Registry::with_builtins();
                    // A file or folder from `~`/`/`: Quick Look, Paste as…, the Trash, Move to…
                    for verb in actions::fileverbs::all(file_deps) {
                        registry
                            .register(verb)
                            .expect("the file verb list is malformed");
                    }
                    // Append to today's note, to a note, or a new note — the vault's verbs.
                    for verb in actions::obsidian::all(vault.clone()) {
                        registry
                            .register(verb)
                            .expect("the Obsidian verb list is malformed");
                    }
                    for verb in actions::appverbs::all(bundles.clone()) {
                        registry
                            .register(verb)
                            .expect("the app verb list is malformed");
                    }
                    // *Open where I copied this* and *Paste as quote with link* (`recall::back`).
                    for verb in recall::back::actions(bundles.clone()) {
                        registry
                            .register(verb)
                            .expect("the recall verb list is malformed");
                    }
                    // Reveal a file, open a link — the two verbs that answer "how do i access
                    // files/folders, go to links, go to urls". They share the `Bundles` handle
                    // with the app verbs because they are the same capability pointed at a
                    // clip's content rather than at a bundle the launcher found.
                    for verb in actions::openers::all(bundles) {
                        registry
                            .register(verb)
                            .expect("the opener list is malformed");
                    }
                    // *Save image as…*: the system save dialog, and the one gated read of an
                    // image's bytes — the read the preview pane paints from, so the file is
                    // the picture the user was looking at.
                    let image_store = store.clone();
                    let read_image: actions::save::ImageReader = Arc::new(move |clip_id: &str| {
                        ipc::commands::clip_image_bytes(&image_store, clip_id)
                    });
                    for verb in actions::save::all(Arc::new(platform::macos::MacSaveDialog), read_image) {
                        registry
                            .register(verb)
                            .expect("the save verb list is malformed");
                    }
                    // The `Registry`, not an `ActionSource`, and that is a decision rather
                    // than convenience: `ranking::MAX_DISCOVERED_ROWS` is 12, so as
                    // discovered rows a few hundred applications could push *Shut Down*
                    // out of the palette entirely.
                    for verb in actions::system::all(controls, windows) {
                        registry
                            .register(verb)
                            .expect("the system verb list is malformed");
                    }
                    // Paste as structure: the table verbs, the gated read of a clip's HTML they
                    // prefer a table from, and the user's model for what parsing cannot settle
                    // (`ai.structure`, held back while Ask AI is off like every `ai.*` verb).
                    // With Vision's line reader, "Copy table from image" (`structure.fromImage`)
                    // joins them, reading the picture through the gated `clip_image_bytes`.
                    let structure = ipc::commands::structure_deps(
                        store.clone(),
                        ai.clone(),
                        Some(Arc::new(platform::macos::vision_text::MacTextRecognizer)),
                    );
                    for verb in actions::structure::all(structure) {
                        registry
                            .register(verb)
                            .expect("the structure verb list is malformed");
                    }
                    // "Add to board…", "Remove from board…" (which reads the in-memory index of
                    // what is on a board, so its `applies_to` does no I/O) and "New snippet from
                    // clip…" (`boards/`, `snippets/`, 0.4.0).
                    let board_index = Arc::new(boards::index::BoardIndex::new());
                    board_index.refresh(&store);
                    app.manage(board_index.clone());
                    for verb in boards::verbs::all(board_index).into_iter().chain(snippets::verbs::all(settings.clone())) {
                        registry
                            .register(verb)
                            .expect("the board and snippet verb list is malformed");
                    }
                    // Keep Awake, Wi‑Fi on/off and Start Screen Saver (`settings_panes::extras`): `system.*`
                    // commands beside Lock Screen. The one assertion is released on the way out (`on_exit`).
                    let keep_awake = Arc::new(settings_panes::extras::KeepAwake::new(Arc::new(
                        platform::macos::system_settings::MacExtras,
                    )));
                    app.manage(keep_awake.clone());
                    for verb in settings_panes::extras::all(keep_awake) {
                        registry
                            .register(verb)
                            .expect("the System Settings extras list is malformed");
                    }
                    // "Make a note" and "Make a sticky" on a clip (`stickies::from_clip`).
                    for verb in stickies::from_clip::all(settings.clone()) {
                        registry
                            .register(verb)
                            .expect("the note-from-clip verb list is malformed");
                    }
                    // "Copy text from image", and a note or a sticky of it (`recall::image_text`):
                    // Vision's reader, the one the recall worker reads with.
                    for verb in recall::image_text::all(Arc::new(platform::macos::MacRecognizer), settings.clone()) {
                        registry
                            .register(verb)
                            .expect("the image-text verb list is malformed");
                    }
                    Arc::new(registry)
                };
                let frecency: Arc<dyn actions::frecency::FrecencyStore> =
                    Arc::new(actions::frecency::SqliteFrecency::new(store.clone()));
                let stacks = Arc::new(stacks::Stacks::new());

                // The launcher's application catalogue.
                //
                // `new` deliberately does no I/O, and the walk runs on its own
                // thread — enumerating ~124 bundles takes about 60ms on this
                // machine, which is a fifth of the panel's keypress-to-cursor
                // budget and has no business on the path that produces the first
                // window. Until it finishes the palette simply offers no
                // applications, which is the same thing it offers on an empty
                // filter anyway.
                let apps = Arc::new(actions::apps::AppCatalog::new(
                    actions::apps::search_paths_from_setting(
                        settings.get_string_list("launcher.searchPaths"),
                    ),
                    Arc::new(actions::apps::LaunchServices),
                    settings.get_bool("launcher.enabled").unwrap_or(true),
                ));
                {
                    let apps = apps.clone();
                    std::thread::spawn(move || {
                        let found = apps.refresh(std::time::SystemTime::now());
                        tracing::info!("launcher: {found} applications");
                    });
                }

                // Fill the search index for clips that predate it.
                //
                // Migration 5 is O(1) on purpose — it creates the table and seeds a cursor, and
                // does **not** index anything, because a trigram build runs at ~12 MB/s and a
                // populated history is tens to hundreds of megabytes. Doing it inside the
                // migration would be a ten-second hang at launch with no window on screen to
                // explain itself.
                //
                // So it happens here, in bounded steps, on its own thread. `search()` also nudges
                // it ~3 ms per query, which is what makes the index converge even in a build where
                // this loop never runs; this just means it converges in one session instead of
                // several. Recall is not degraded meanwhile: until the cursor passes a row, exact
                // and mixed also run the old `preview_text LIKE` over the rows it has not reached.
                {
                    let store = store.clone();
                    std::thread::spawn(move || loop {
                        match store::search::backfill_step(&store, &store::search::BACKFILL_BACKGROUND)
                        {
                            Ok(progress) if progress.done => {
                                tracing::info!("search index is complete");
                                return;
                            }
                            Ok(_) => {
                                // Yield between steps rather than running flat out. The user is
                                // typing into a panel backed by the same database, and a
                                // backfill that saturated the connection would be a search
                                // feature that makes search feel slow.
                                std::thread::sleep(std::time::Duration::from_millis(50));
                            }
                            Err(e) => {
                                // Non-fatal, and it degrades to exactly the behaviour of the
                                // build before the index existed: the `LIKE` fallback still
                                // answers for un-indexed rows.
                                tracing::warn!("search backfill stopped: {e}");
                                return;
                            }
                        }
                    });
                }

                // The startup failures, carried into state so the UI can say what the
                // log already knew. `bind_all_from_settings` has always returned them;
                // until now the only consumer was `tracing::error!`, which the person
                // pressing the dead chord cannot read.
                let hotkey_conflicts: Arc<std::sync::Mutex<Vec<ipc::commands::HotkeyConflict>>> =
                    Arc::new(std::sync::Mutex::new(
                        failures
                            .iter()
                            .map(|(surface, err)| ipc::commands::HotkeyConflict {
                                surface: *surface,
                                accelerator: settings
                                    .get_str(surface.hotkey_setting_key())
                                    .unwrap_or_default(),
                                message: err.to_string(),
                                setting_key: surface.hotkey_setting_key().to_owned(),
                            })
                            .collect(),
                    ));

                app.manage(AppState {
                    store: store.clone(),
                    settings: settings.clone(),
                    paster,
                    clipboard: clipboard.clone(),
                    panels: panels.clone(),
                    actions,
                    frecency,
                    stacks,
                    ai,
                    apps,
                    focused_app: focused_app.clone(),
                    hotkeys: hotkeys.clone(),
                    hotkey_conflicts,
                    icons,
                });
                app.manage(hotkeys);
                app.manage(panels.clone());
                app.manage(window_state.clone());
                // Ask on by default with Apple's on-device model where it can answer
                // (`ai::on_device`): looked at now, off this thread, and watched while it can
                // change — the line the log has for "why is Ask off". The app's own write goes
                // through `set_setting`, so the tray item and the Ask chord follow the switch.
                {
                    let model = app.state::<AppState>().ai.on_device_model();
                    // A provider set up with a key is never replaced by Apple's (`OnDevice::with_keys_stored`).
                    let keys = app.state::<AppState>().ai.clone();
                    let on_device = Arc::new(
                        ai::on_device::OnDevice::new(model, settings.clone(), Some(config_dir.clone()))
                            .with_keys_stored(Arc::new(move || keys.hosted_key_stored())),
                    );
                    app.manage(on_device.clone());
                    let announced = app.handle().clone();
                    on_device.start(
                        Arc::new(ipc::commands::ask_setting_writer(app.handle())),
                        Arc::new(move |status: &ai::on_device::OnDeviceStatus| {
                            ipc::events::emit(&announced, ai::on_device::CHANGED_EVENT, status.clone())
                        }),
                    );
                }
                // ── Sync across your Macs (`sync/`) ─────────────────────────
                //
                // On by default (2026-10-28): iCloud Drive's "Dibs Sync", a key only the owner's
                // Macs hold, rounds on their own thread. Managed before capture starts, so the first
                // copy of this launch is already a change sync hears about.
                {
                    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
                    // Sync needs macOS 14 (providers.md R7): the service is told which this is.
                    let os_major = platform::macos::permissions::os_version().0;
                    let sync_service = Arc::new(sync::service::SyncService::new(sync::service::Deps {
                        store: store.clone(),
                        settings: settings.clone(),
                        secrets: Arc::new(platform::macos::sync_support::MacSyncSecrets),
                        host: Arc::new(platform::macos::sync_support::MacHostIdentity),
                        icloud: Arc::new(platform::macos::sync_support::ICloudFolder),
                        icloud_root: home.map(|h| h.join("Library/Mobile Documents/com~apple~CloudDocs")),
                        db_path: history.clone(),
                        blob_root: config_dir.clone(),
                        guards: sync::backend::local_folder::FolderGuards {
                            app_support_dir: Some(config_dir.clone()),
                            settings_dir: Some(config_dir.clone()),
                        },
                        // Read on the sync thread when first needed: `scutil` is a process, and
                        // setup runs on the main thread (upgrade #4).
                        device_name: String::new(),
                        app_version: env!("CARGO_PKG_VERSION").to_owned(),
                        folder_dialog: Some(Arc::new(platform::macos::MacFolderDialog)),
                        clock: Arc::new(std::time::SystemTime::now),
                        computer_name: Some(platform::macos::sync_support::computer_name),
                    })
                    .with_os_major(os_major)
                    // A board or a clip sync applied: "Remove from board…" reads the boards'
                    // index, which only a refresh brings up to date (`boards::index`).
                    .with_boards_changed({
                        let index = app.state::<Arc<boards::index::BoardIndex>>().inner().clone();
                        let store = store.clone();
                        Arc::new(move || index.refresh(&store))
                    })
                    // A note sync deleted or rewrote: its open sticky closes or reads it again.
                    .with_notes_changed({
                        let handle = app.handle().clone();
                        Arc::new(move |applied: &[sync::store_history::NoteApplied]| {
                            stickies::commands::notes_synced(&handle, applied)
                        })
                    })
                    // A remote hide has already scrubbed each row before this runs. The store's
                    // secrecy listener has cancelled every provider request; this callback tells
                    // open cards after the same sync record's metadata has settled.
                    .with_hidden_clips_changed({
                        let handle = app.handle().clone();
                        let store = store.clone();
                        Arc::new(move |ids: &[String]| {
                            for id in ids {
                                match store::clips::get(&store, id) {
                                    Ok(Some(clip)) if store::clips::is_secret(&clip) => {
                                        ipc::events::emit_clip_updated(&handle, &clip);
                                    }
                                    Ok(_) => {}
                                    Err(error) => tracing::warn!("could not announce a clip hidden by sync ({id}): {error}"),
                                }
                            }
                        })
                    })
                    // Sync turned itself on or off (a join, an erase, a retirement read): Settings'
                    // switch follows (`SyncService::with_settings_changed`).
                    .with_settings_changed({
                        let handle = app.handle().clone();
                        Arc::new(move |key: &str, value: &serde_json::Value| {
                            ipc::events::emit(
                                &handle,
                                ipc::events::DibsEvent::SETTINGS_CHANGED,
                                ipc::events::SettingsChangedPayload { key: key.to_owned(), value: value.clone() },
                            );
                        })
                    }));
                    let emitter = app.handle().clone();
                    sync::service::spawn_loop(sync_service.clone(), std::time::Duration::from_secs(30), move |view| {
                        use tauri::Emitter;
                        let _ = emitter.emit(sync::commands::SYNC_STATUS_EVENT, view);
                    });
                    app.manage(sync_service);
                }
                // Answers in the field (`answers/`): its own state rather than an `AppState`
                // field, so nothing else is wired to it. Fails only with no TLS backend, like Ask.
                app.manage(
                    answers::live::Service::for_app(app.handle(), config_dir.clone(), settings.clone())
                        .map_err(|e| tauri::Error::Anyhow(anyhow::anyhow!(e)))?,
                );

                // Recall (`recall/`): `semantic.db` beside the history, Apple's sentence model and
                // Vision behind their traits, and the background worker that embeds and reads.
                // Neither engine loads anything until the worker first asks.
                {
                    let updated = app.handle().clone();
                    let recall = recall::start(
                        &config_dir,
                        store.clone(),
                        settings.clone(),
                        Arc::new(platform::macos::MacEmbedder::new()),
                        Arc::new(platform::macos::MacRecognizer),
                        Arc::new(move |clip: &contracts::Clip| ipc::events::emit_clip_updated(&updated, clip)),
                    );
                    // The vault's passages too, by meaning (`vault::meaning`): vectors only, in
                    // the worker's own steps.
                    recall.set_vault(vault.clone());
                    app.manage(recall);
                }

                // `!` commands (`shell/`): nothing is opened or captured here — `commands.db` and
                // the login environment wait for the first command, and with `shell.enabled` off
                // (the default) that is never.
                {
                    let visible = panels.clone();
                    let shell = Arc::new(shell::Shell::new(shell::Deps {
                        settings: settings.clone(),
                        identity: shell::env::Identity::current(),
                        config_dir: Some(config_dir.clone()),
                        probe: Arc::new(platform::macos::shell::MacCwdProbe),
                        launcher: Arc::new(shell::terminal::SystemLauncher),
                        notifier: Arc::new(platform::macos::shell::MacNotifier),
                        clips: Arc::new(ipc::commands::ShellClips {
                            store: store.clone(),
                            clipboard: clipboard.clone(),
                        }),
                        panel_visible: Arc::new(move || {
                            visible.get(SurfaceId::Clipboard).is_some_and(|p| p.is_visible())
                        }),
                        installed: Arc::new(platform::macos::shell::app_installed),
                        // In process and one level above the panel, so it is in front of the
                        // panel that asked — over a full-screen app too (`platform::in_front`).
                        confirmer: Arc::new(platform::macos::alert::MacAlertConfirmer),
                    }));
                    // The 30-day purge on a timer: it opens nothing for a user who never had
                    // `commands.db` (`Shell::maintain_once`).
                    tauri::async_runtime::spawn(shell.clone().maintain());
                    // Found by every erase of the whole history (`shell::erase_with_history`).
                    shell::register_live(&shell);
                    app.manage(shell);
                }

                // Steps the panel aside for a dialog of another process — macOS's permission
                // prompt, a shortcut's own question — and back (`native::eventkit::PanelPromptHost`).
                // One for both, so overlapping ones nest.
                let aside = Arc::new(platform::macos::native::eventkit::PanelPromptHost::default());

                // Apple Shortcuts (`shortcuts/`): nothing is listed here. The panel's first open asks
                // (`shortcuts_status`), and the listing runs off the keystroke path. Making the
                // service sweeps the run folders a crash left (`Shortcuts::new`).
                {
                    let flag = settings.clone();
                    let cli = Arc::new(shortcuts::run::Cli::system());
                    let catalog = Arc::new(shortcuts::catalog::Catalog::new(
                        cli.clone(),
                        Arc::new(shortcuts::catalog::Monotonic::default()),
                        Arc::new(move || shortcuts::enabled(&flag)),
                    ));
                    app.manage(Arc::new(shortcuts::Shortcuts::new(catalog, cli, aside.clone())));
                }

                // System Settings from the field (`settings_panes/`): the panes are read now, on a
                // thread of their own, so the first `display` typed finds them — and nothing at all
                // while `launcher.systemSettings` is off.
                {
                    let flag = settings.clone();
                    let panes = settings_panes::SettingsPanes::new(
                        Arc::new(platform::macos::system_settings::MacSettingsHost),
                        settings_panes::catalogue::Roots::system(),
                        Arc::new(move || settings_panes::enabled(&flag)),
                    );
                    panes.warm();
                    app.manage(panes);
                }

                // Calendar & Reminders (`agenda/`): the EventKit thread starts here and touches
                // nothing — no store is made, no status read — until the field asks. A thread that
                // will not start is said in the log and leaves the feature out, never the launch.
                {
                    let flag = settings.clone();
                    match agenda::worker::Worker::start(Box::new(platform::macos::native::eventkit::MacEventStore)) {
                        Ok(worker) => {
                            let agenda = agenda::Agenda::new(
                                worker,
                                Arc::new(move || agenda::enabled(&flag)),
                                aside,
                            );
                            app.manage(Arc::new(agenda));
                        }
                        Err(e) => tracing::error!("agenda: the EventKit thread did not start ({e}); calendar rows are off"),
                    }
                }

                // ── The tour, on a first run ──────────────────────────────
                //
                // Settings is a pane of the hub now, so "open the tour" is just the
                // hub with a pane request — no second window, no activation policy,
                // and nothing that can end up behind the panel.
                //
                // Gated on the setting rather than on a marker file, so the user can
                // ask for it again from General.
                //
                // Shown at startup deliberately, which is the one time this app should
                // put itself in front of you: a keyboard-first launcher whose value is
                // chords nobody can guess has to teach them once, and without
                // Accessibility it can copy but not paste — a missing switch that
                // presents as a broken app.
                //
                // **Held, not emitted.** This used to call `surfaces::open_settings`, whose
                // `surface:shown` went out while setup was still running — before the page
                // had subscribed to anything — so it reached no listener; and the flag was
                // spent right after, so the Tour never opened on any launch. Now the panel
                // is shown and the pane held, the page asks for it when it mounts
                // (`take_pending_pane`), and the flag is spent when the page says the Tour is
                // on screen (`tour_shown`). It used to be cleared from the pane's own button too,
                // which left it set when the user left with ⎋ — the gesture the Tour teaches
                // under "Getting out" — and the Tour came back on every launch.
                app.manage(surfaces::PendingPane::default());
                // Not in the settings safe mode, where the flag reads as its default
                // (`surfaces::tour_due_at_launch` says why).
                if surfaces::tour_due_at_launch(&settings) {
                    app.state::<surfaces::PendingPane>().hold(surfaces::TOUR_PANE);
                    panels.show(SurfaceId::Clipboard, surfaces::position_from_settings(&settings));
                    tracing::info!("first run: the tour is held for the hub to ask for");
                }

                // ── The delete window's purge (DIBS-M55) ────────────────────
                //
                // At launch and then hourly, so a held clip is erased within the
                // hour after its window ends. Not at launch alone: a Mac that is
                // never restarted would then hold a deleted clip forever, which
                // is the one thing the window promises not to do. Hourly rather
                // than on every capture, because a user who copies nothing for a
                // week must still have their deletes erased. The window is read
                // on every tick, so shortening it in Settings applies within the
                // hour. Nothing is emitted: purged rows were already off the list.
                {
                    let purge_store = store.clone();
                    let purge_settings = settings.clone();
                    tauri::async_runtime::spawn(async move {
                        let mut hourly =
                            tokio::time::interval(std::time::Duration::from_secs(3600));
                        loop {
                            // The first tick completes at once — that is the launch purge.
                            hourly.tick().await;
                            if let Err(e) =
                                store::trash::purge_trash(&purge_store, &purge_settings)
                            {
                                tracing::warn!("could not erase expired deleted clips: {e}");
                            }
                        }
                    });
                }

                // ── Capture ───────────────────────────────────────────────
                //
                // Started last: everything it emits into needs to exist first.
                //
                // `block_on` rather than a bare call because `poller::start`
                // spawns a tokio task, and `setup` does not run inside a runtime
                // — a plain call panics with "there is no reactor running".
                // `start` itself returns immediately, so this does not block.
                {
                    let app_handle = app.handle().clone();
                    let poll_clipboard = clipboard.clone();
                    let poll_focused = focused_app.clone();
                    let poll_store = store.clone();
                    let poll_settings = settings.clone();
                    // Blobs live beside the database, in one stable location:
                    // eviction and the orphan sweeper both look here, so it must
                    // not vary between runs.
                    let blob_root = config_dir.clone();
                    // A copy too large to record, held until the panel has shown it
                    // (`capture::limits`, TKT-057). Managed here, beside its only writer.
                    let refusals = capture::limits::LastRefusal::default();
                    app.manage(refusals.clone());

                    // A pause taken before the last quit is still in force. Logged
                    // because launching with capture off is the one startup state a
                    // user can be surprised by, and `tracing` is where the evidence
                    // is when they ask why nothing was recorded. It is not *only*
                    // logged — the tray item reads "Resume capturing" — but the
                    // panel still says nothing (DIBS-051 criterion 7).
                    if tray::restore_paused(&settings) {
                        tracing::info!("capture is paused — restored from settings");
                    }

                    let pause_settings = settings.clone();
                    let config = capture::PollerConfig::default()
                        // The pause, consulted every tick. It reads the stored
                        // preference rather than a cached flag so the Privacy pane's
                        // switch and the tray's item are one control: either writes
                        // the key, and the next tick honours it without a relaunch.
                        // capture/ still knows nothing about a menu bar — the
                        // predicate is a closure, as it was.
                        .pause_when(move || tray::refresh_paused(&pause_settings))
                        // Where a predecessor stopped, when one handed over (instance.rs).
                        .resume_from(
                            instance::handoff_from_args(std::env::args()).and_then(|h| h.baseline),
                        );

                    let handle = tauri::async_runtime::block_on(async move {
                        capture::poller::start(
                            poll_clipboard.clone(),
                            Some(poll_focused.clone()),
                            config,
                            // The count the poll saw: a copy that lands mid-capture is the
                            // next poll's, never recorded under this one's verdict. And the
                            // turn the poll took before reading it, which keeps Dibs's own
                            // paste waiting until the capture's re-check has passed
                            // (`capture_change` drops it there).
                            move |observation, reading| {
                                match capture::capture_observed_change(
                                    poll_clipboard.as_ref(),
                                    poll_focused.as_ref(),
                                    &poll_store,
                                    &poll_settings,
                                    &blob_root,
                                    observation,
                                    reading,
                                ) {
                                    Ok(Some(capture::CaptureOutcome::Inserted {
                                        clip,
                                        evicted,
                                        trim_notice,
                                    })) => {
                                        // Directly generated clips already committed their
                                        // ancestry; passive captures arrive exactly as recorded.
                                        // A re-copy of a deleted clip that was on a board is back on
                                        // none: the verbs' index reads that (`BoardIndex::after_copy`).
                                        if let Some(index) = app_handle.try_state::<Arc<boards::index::BoardIndex>>() {
                                            index.after_copy(&poll_store, &clip);
                                        }
                                        ipc::events::emit_clip_added(&app_handle, &clip);
                                        sync::service::tell_capture(&app_handle, &clip.id);
                                        // The only moment anyone learns these are
                                        // gone: eviction happens inside capture,
                                        // and the list would otherwise show rows
                                        // whose blobs have been deleted.
                                        if !evicted.is_empty() {
                                            // What the retention removed is told as deletes
                                            // (`sync::service::SyncService::note_evicted`).
                                            sync::service::evicted(&app_handle, &evicted);
                                        }
                                        for id in evicted {
                                            ipc::events::emit_clip_removed(&app_handle, &id);
                                        }
                                        // And why, when it was the byte budget: the
                                        // one budget the user never set.
                                        if let Some(notice) = trim_notice {
                                            ipc::events::emit_history_trimmed(&app_handle, notice);
                                        }
                                    }
                                    Ok(Some(capture::CaptureOutcome::Deduped { clip })) => {
                                        ipc::events::emit_clip_updated(&app_handle, &clip);
                                        sync::service::tell_capture(&app_handle, &clip.id);
                                    }
                                    // Not ordinary: the user copied something and it is not
                                    // in the history. Held for a panel opened later, and sent
                                    // to one already open. The pipeline logged it.
                                    Ok(Some(capture::CaptureOutcome::Refused { refusal })) => {
                                        // Emitted as stamped, so the banner it draws
                                        // dismisses this refusal and no other.
                                        let shown = refusals.record(refusal);
                                        ipc::events::emit_capture_refused(&app_handle, &shown);
                                    }
                                    // Ordinary, not an error: the privacy gate
                                    // refused, no enabled flavor, or a regexp
                                    // matched. The pipeline already logged why.
                                    Ok(None) => {}
                                    Err(e) => tracing::warn!("capture failed: {e}"),
                                }
                            },
                        )
                    });

                    tracing::info!("clipboard capture started");
                    measure::mark(measure::Mark::Ready);
                    app.manage(handle);
                }

                // Eviction off the capture path (`store::clips::run_drain`): a capture's
                // own pass removes at most a dozen clips, so a backlog — one large copy
                // over a history of short text, or a budget lowered in Settings — is
                // cleared here, a dozen at a time, resting twice as long as each pass
                // took. It sleeps while there is no backlog, and an hour at most while
                // an age budget is on. `Store::stop_drain` ends it.
                {
                    let drain_store = store.clone();
                    let drain_settings = settings.clone();
                    let drain_app = app.handle().clone();
                    let spawned = std::thread::Builder::new()
                        .name("dibs-evict".into())
                        .spawn(move || {
                            store::clips::run_drain(
                                &drain_store,
                                || store::clips::EvictionPolicy::from_settings(&drain_settings),
                                |report| {
                                    if !report.removed_ids.is_empty() {
                                        sync::service::evicted(&drain_app, &report.removed_ids);
                                    }
                                    for id in &report.removed_ids {
                                        ipc::events::emit_clip_removed(&drain_app, id);
                                    }
                                    if let Some(notice) = report.notice {
                                        ipc::events::emit_history_trimmed(&drain_app, notice);
                                    }
                                },
                                std::time::Duration::from_millis(25),
                                std::time::Duration::from_secs(60 * 60),
                            );
                        });
                    if let Err(e) = spawned {
                        tracing::error!("could not start background eviction: {e}");
                    }
                }

                match tray::build(app.handle(), settings.clone(), panels.clone()) {
                    // `app.manage`, not `let _tray`. Dropping a `TrayIcon` removes
                    // the item from the menu bar, so binding it to a local — which
                    // `_tray` did — created the icon, logged "ready", and destroyed
                    // it at the end of this match arm.
                    //
                    // The symptom was not a clean absence, which is why it survived
                    // this long: the native `NSStatusItem` sometimes outlives the
                    // Rust wrapper by a moment, so the icon appeared on some runs
                    // and not others. "Menu bar icon ready" in the log was true and
                    // useless — it recorded that the icon had been built, not that
                    // it still existed.
                    //
                    // Managing it ties its lifetime to the app's, which is the only
                    // lifetime that is correct here.
                    Ok(Some(tray)) => {
                        app.manage(tray);
                        tracing::info!("menu bar icon ready");
                    }
                    Ok(None) => {}
                    // A missing tray icon is survivable; refusing to launch over it
                    // would leave the user with no way to reach settings and fix it.
                    Err(e) => tracing::error!("could not build the menu bar icon: {e}"),
                }

                // Updates: a check 30 s after launch, then daily, and an install only when the
                // user asks for one. After capture has started and before `instance::started`:
                // an installed update hands over through `instance::hand_over`, which stops
                // capture and passes its baseline, so the poller must exist by then.
                updates::macos::start(app.handle(), settings.clone());

                // "Launch at login", carried to the plugin registered above: an installed copy
                // keeps the login item pointed at itself (`login_item`). Not here but after
                // `instance::started`, below (`login_item::after_ready`), so a launch that never
                // reported capturing has not pointed the login item at itself.

                // Test hook for the non-activating gate.
                //
                // The gate's real question — "does showing the panel steal focus
                // from the frontmost app?" — needs the panel visible without a
                // human pressing a hotkey. With this set, scripts/verify-gate.sh
                // shows the panel and then asks the OS which app is frontmost. If
                // the answer is not Dibs, the non-activating mask is working.
                if std::env::var("DIBS_SHOW_ON_START").is_ok() {
                    tracing::warn!(
                        "DIBS_SHOW_ON_START set — showing panel for gate verification"
                    );
                    panels.toggle(
                        SurfaceId::Clipboard,
                        surfaces::position_from_settings(&settings),
                    );

                    // Logged rather than asserted here because the check that
                    // matters is external: the panel says it is visible AND the
                    // OS still reports the other app as frontmost. verify-gate.sh
                    // greps for this line, since querying window visibility from
                    // outside needs an Accessibility grant we do not want to
                    // require just to run a test.
                    let visible = panels
                        .get(SurfaceId::Clipboard)
                        .map(|p| p.is_visible())
                        .unwrap_or(false);
                    tracing::warn!("GATE_PROBE panel_visible={visible}");
                }

                // The stickies, where they were left — on a thread of their own, never the keyboard.
                stickies::commands::restore_at_launch(app.handle());

                // Last, with capture running: tell a waiting predecessor so, show the hub when
                // this launch was a handover, and put up a failed handover's notice (instance.rs).
                instance::started(app.handle());
                // Then, once capture is running and the waiter has been told: the login item, off
                // this thread (`login_item::after_ready`).
                login_item::after_ready(app.handle());
            }

            // Non-macOS builds have no platform implementations yet, so they
            // exist only to keep `cargo check` honest on other hosts.
            #[cfg(not(target_os = "macos"))]
            {
                let _ = (settings, store);
                tracing::warn!("no platform implementation for this OS yet");
            }

            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while running Dibs")
        // `RunEvent::Reopen` is the other half of what `open` does (instance.rs). Every other
        // run event is handled here, inside the one closure `run` takes.
        .run(move |app, event| {
            instance::on_run_event(app, &event, &running);
            // On the way out no sticky's close is held for its page (`stickies::on_close`).
            if let tauri::RunEvent::ExitRequested { .. } = event {
                stickies::commands::exiting(app);
            }
            if let tauri::RunEvent::Exit = event {
                on_exit(app);
            }
        });
}

/// `RunEvent::Exit` — the way out every quit shares: the in-app Quit (`quit_by_user` exits
/// through here after its own erase), and logout, restart, shutdown, Activity Monitor and
/// `osascript quit`, which reach no Quit button at all. And a handover to another build, the
/// updater's restart included, which leaves through `app.exit(0)` the same way.
///
/// First the background eviction stops (`clips::run_drain`): it finishes the pass it is in and
/// starts none after, so no deletes begin in a process on its way out.
///
/// Then `clipboard.clearHistoryOnQuit`, **only when this exit is not a handover**
/// (`instance::is_handing_over`): a handover passes this history to the successor, and wiping
/// it there would lose a user's clipboard to an update they never chose. Every other exit is
/// a quit — and before this arm, quitting by logging out kept a history the setting promised
/// to forget. A second call after `quit_by_user`'s finds nothing left and succeeds.
///
/// Unlike the Quit button this exit cannot be refused, so a capture that will not settle in
/// two seconds does not stop the erase: the process is ending either way, and keeping the whole
/// history because one copy was mid-write would be the larger failure of the setting's promise.
fn on_exit(app: &tauri::AppHandle) {
    // A sticky dragged in the last half-second is written now (`stickies::commands::save_now`).
    stickies::commands::save_now(app);
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    // Every way out stops the commands still running, a handover's included: they are this
    // process's children, and a process that exits leaves them to run on unwatched
    // (`shell::Shell::kill_all_now`).
    let shell = app.try_state::<Arc<shell::Shell>>();
    if let Some(shell) = &shell {
        shell.kill_all_now();
    }
    // And the shortcuts still running, with the input each was handed — a clip's whole text, left in
    // the temporary folder for good otherwise (`shortcuts::Shortcuts::kill_all_now`).
    if let Some(shortcuts) = app.try_state::<Arc<shortcuts::Shortcuts>>() {
        shortcuts.kill_all_now();
    }
    // And Keep Awake's assertion, so a quit lets the Mac sleep (`settings_panes::extras`).
    if let Some(keep_awake) = app.try_state::<Arc<settings_panes::extras::KeepAwake>>() {
        keep_awake.release();
    }
    state.store.stop_drain();
    // The copies capture told sync of that the sync thread has not queued yet: queued now, so no
    // way out — a handover included — loses one (`sync::service::SyncService::record_capture`).
    sync::service::flush_on_exit(app);
    if instance::is_handing_over() {
        return;
    }
    // A quit, not a handover: the shell's history follows `clipboard.clearHistoryOnQuit` too.
    if let Some(shell) = &shell {
        shell.forget_if_asked();
    }
    let poller = app.try_state::<capture::PollerHandle>();
    let settle = || {
        let settled = poller
            .as_ref()
            .is_none_or(|p| p.pause_and_settle(std::time::Duration::from_secs(2)));
        if !settled {
            tracing::warn!(
                "clearHistoryOnQuit: capture did not settle within 2 s of exiting; erasing anyway, \
                 because an exit cannot be refused"
            );
        }
        true
    };
    match store::trash::forget_on_quit(&state.store, &state.settings, settle) {
        Ok(store::trash::QuitErase::Off) => {}
        Ok(store::trash::QuitErase::Erased(report)) => {
            tracing::info!(
                "clearHistoryOnQuit: erased {} clips and {} blobs on the way out",
                report.removed_ids.len(),
                report.blobs_removed
            );
            // This Mac only: sync's own copy of the history goes too, and the other Macs are told
            // nothing (`sync::service::SyncService::forget_here_on_quit`).
            if let Some(sync) = app.try_state::<Arc<sync::service::SyncService>>() {
                sync.forget_here_on_quit();
            }
        }
        // `settle` above always lets the erase go ahead, so this is not reached; named rather
        // than folded into `_` so a change to that closure cannot make it silent.
        Ok(store::trash::QuitErase::CaptureStillRunning) => {
            tracing::error!("clearHistoryOnQuit: the history was not erased on the way out")
        }
        Err(e) => tracing::error!("clearHistoryOnQuit: could not erase the history on the way out: {e}"),
    }
}
