//! Tauri commands — the webview's only inbound route to the core.
//!
//! Commands are thin: validate, delegate, return. Business logic lives in the
//! modules they call, so it stays testable without a running Tauri app.

use crate::contracts::{Clip, SurfaceId};
use crate::ipc::events::{self, DibsEvent, SettingsChangedPayload};
use crate::platform::{Paster, PlatformError};
use crate::settings::{SettingKind, Settings, SCHEMA};
use crate::store::Store;
use serde::Serialize;
use serde_json::{Map, Value};
use std::sync::Arc;
use tauri::{AppHandle, State};
// The commands the panel sends in turn answer even when they panic (`ipc::answered`).
use crate::ipc::answered::answered;

/// Everything a command may reach. Assembled once at startup in `lib.rs`.
pub struct AppState {
    pub store: Arc<Store>,
    pub settings: Arc<Settings>,
    pub paster: Arc<dyn Paster>,
    pub clipboard: Arc<dyn crate::platform::Clipboard>,
    pub panels: Arc<crate::surfaces::Surfaces>,
    pub actions: Arc<crate::actions::Registry>,
    pub frecency: Arc<dyn crate::actions::frecency::FrecencyStore>,
    pub stacks: Arc<crate::stacks::Stacks>,
    pub ai: Arc<crate::ai::service::AiService>,
    pub apps: Arc<crate::actions::apps::AppCatalog>,
    /// Real bundle icons for the launcher's rows, extracted once per application.
    ///
    /// Its own handle rather than a field on `AppCatalog`, because the catalogue's
    /// constructor is called from `lib.rs` and from two test fixtures and widening its
    /// signature to inject a `Bundles` would change all three for something none of them
    /// is about.
    pub icons: Arc<crate::actions::appicon::IconCache>,
    pub focused_app: Arc<dyn crate::platform::FocusedApp>,
    /// The global accelerators, so changing one in Settings takes effect now.
    ///
    /// Before this was here, `set_setting` stored the new chord and nothing
    /// re-registered it: the chord the user had just chosen did nothing and the old
    /// one kept working until the app was restarted. A settings field that does not
    /// change anything is worse than no field.
    pub hotkeys: Arc<crate::hotkeys::registry::HotkeyRegistry>,
    /// Accelerators the OS refused, so the UI can say so.
    ///
    /// Shared and mutable because the set changes at runtime: a rebind can resolve one
    /// or create one, and the panel is often already open when it happens.
    pub hotkey_conflicts: Arc<std::sync::Mutex<Vec<HotkeyConflict>>>,
}

/// One global accelerator the OS would not give Dibs.
///
/// The whole point of carrying this to the UI: hotkey registration is
/// first-come-first-served, and **every new user is a switcher** — Raycast, Alfred or
/// Spotlight is still holding the chord. Logging it and moving on produces the worst
/// possible first impression, which is an app that launches, looks fine, and does
/// nothing when you press the key it told you to press. Tinycast has the same bug
/// (`Hotkeys.swift` swallows the `OSStatus` to an `NSLog`), and its users report it as
/// "the hotkey doesn't work".
#[derive(Debug, Clone, Serialize, serde::Deserialize, ts_rs::TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct HotkeyConflict {
    /// Which surface lost its chord.
    pub surface: crate::contracts::SurfaceId,
    /// The accelerator, as stored — so the UI can render it with `formatAccelerator`
    /// and the user recognises the keys they pressed.
    pub accelerator: String,
    /// The platform's own words. Never a generic "failed": the user has to decide
    /// whether to hunt for the other app or pick a different chord.
    pub message: String,
    /// The settings key to change, so the UI can send the user straight to the field
    /// rather than to the Hotkeys pane in general.
    pub setting_key: String,
}

/// A settings definition flattened for the UI.
///
/// `SettingDef` holds `&'static str` and a non-serialisable default, so it gets
/// a DTO rather than deriving Serialize on the schema type — which would tie the
/// schema's shape to the wire format.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingDefDto {
    pub key: String,
    pub kind: Value,
    pub default: Value,
    pub section: String,
    pub label: String,
    pub tooltip: Option<String>,
    pub requires: Option<String>,
}

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> Map<String, Value> {
    state.settings.effective()
}

/// The schema, so the settings UI can render itself from data rather than from
/// sixty hand-written controls.
#[tauri::command]
pub fn get_settings_schema() -> Vec<SettingDefDto> {
    SCHEMA
        .iter()
        .map(|d| SettingDefDto {
            key: d.key.to_string(),
            kind: setting_kind_to_json(&d.kind),
            default: d.default.clone(),
            section: d.section.to_string(),
            label: d.label.to_string(),
            tooltip: d.tooltip.map(str::to_owned),
            requires: d.requires.map(str::to_owned),
        })
        .collect()
}

/// Hand-written rather than derived, so the wire shape the UI switches on is
/// visible in one place.
fn setting_kind_to_json(kind: &SettingKind) -> Value {
    match kind {
        SettingKind::Bool => serde_json::json!({ "type": "bool" }),
        SettingKind::Int { min, max } => {
            serde_json::json!({ "type": "int", "min": min, "max": max })
        }
        SettingKind::Enum(variants) => {
            serde_json::json!({ "type": "enum", "variants": variants })
        }
        SettingKind::Text => serde_json::json!({ "type": "text" }),
        SettingKind::Hotkey => serde_json::json!({ "type": "hotkey" }),
        SettingKind::StringList => serde_json::json!({ "type": "stringList" }),
        SettingKind::Color => serde_json::json!({ "type": "color" }),
        SettingKind::LongText { max_chars } => {
            serde_json::json!({ "type": "longText", "maxChars": max_chars })
        }
    }
}

#[tauri::command(async)]
pub fn set_setting(
    app: AppHandle,
    state: State<'_, AppState>,
    key: String,
    value: Value,
) -> Result<(), String> {
    answered("set_setting", || {
        // Only a value the store rejected stops here. One the disk refused is in effect
        // for the session (`Settings::set` publishes before it persists, so a privacy key
        // fails closed), and everything below — retitling the tray, re-registering a
        // hotkey, telling every surface — has to happen for it like for any other.
        // `shell.enabled` goes on only through `shell_enable`'s native dialog: nothing the page sends
        // here turns commands on.
        if let Some(refusal) = crate::shell::refuses_setting(&key, &value, &state.settings) {
            return Err(refusal);
        }
        // In the safe mode sync's settings wait with sync (the final round's L8): the folder and the
        // apps the user chose are not known, and a change here would start the next launch on the
        // defaults.
        if key.starts_with("sync.") && state.settings.unreadable().is_some() {
            return Err(crate::sync::service::SAFE_MODE_VERB.into());
        }
        // A typed sync folder is checked and placed as one chosen in Settings › Sync is
        // (`SyncService::checked_folder`): never a folder Dibs cannot use, never among a folder's
        // other files.
        let value = match key.as_str() {
            crate::sync::service::FOLDER_KEY => {
                use tauri::Manager;
                match app.try_state::<Arc<crate::sync::service::SyncService>>() {
                    Some(sync) => sync.checked_folder_value(&value)?,
                    None => value,
                }
            }
            _ => value,
        };
        let mut warning = match state.settings.set(&key, value.clone()) {
            Ok(saved) => saved.warning(),
            Err(e @ crate::settings::store::SettingsError::NotSaved(_)) => Some(e.to_string()),
            Err(e) => return Err(e.to_string()),
        };

        // A few settings own live state that a stored value alone does not reach.
        // Applied here rather than read on each use so the cost is paid once, when the
        // user changes it, instead of on every keystroke that ranks the palette.
        match key.as_str() {
            "launcher.enabled" => state.apps.set_enabled(value.as_bool().unwrap_or(true)),
            "launcher.searchPaths" => {
                state
                    .apps
                    .set_search_paths(crate::actions::apps::search_paths_from_setting(
                        state.settings.get_string_list(&key),
                    ));
                // Re-read from the store rather than from `value`: the setter has
                // already validated and normalised it, and taking the raw input here
                // would be a second, quietly diverging interpretation of the same key.
                let apps = state.apps.clone();
                std::thread::spawn(move || {
                    apps.refresh(std::time::SystemTime::now());
                });
            }
            // The menu bar item has to be retitled, not merely stored. The tray's own click
            // arm is the key's other writer and retitles there; without this arm a pause
            // toggled from the Privacy pane left the menu bar saying the opposite — and
            // since `tray::build` reads the stored key, the opposite now includes "Resume
            // capturing" over a session that is recording. `DIBS-054` criterion 8 and
            // `DIBS-M19` criterion 6 both assert Pause -> click -> Resume and never the
            // reverse, so no criterion catches it.
            crate::tray::KEY_CAPTURE_PAUSED => {
                crate::tray::retitle_pause_item(&app, value.as_bool().unwrap_or(false));
            }
            // A global accelerator has to be handed to the OS, not merely stored.
            //
            // Without this the field wrote a value nothing read until the next launch: the
            // chord the user had just recorded did nothing, and the *old* one still opened
            // the panel. Two chords disagreeing about which one works is the kind of bug a
            // user cannot diagnose and does not report — they conclude the setting is
            // broken and stop using it.
            key if surface_for_hotkey_key(key).is_some() => {
                let surface = surface_for_hotkey_key(key).expect("guarded by the arm");
                rebind_surface(&state, surface, key);
            }
            // The AI master switch owns three pieces of live state, and each has to move now
            // rather than at the next launch (§1.1, and the stale-hotkey bug above):
            //
            // - the Ask chord, which `configured_accelerator` withholds while AI is off;
            // - the status item's "Ask AI" entry;
            // - any answer still streaming. Switching AI off is a request to stop talking to
            //   the provider, and an in-flight turn is a request that is still running —
            //   `ai::build` refuses new ones, and this ends the ones already sent.
            crate::ai::ENABLED_KEY => {
                let on = crate::ai::enabled(&state.settings);
                let ask = crate::contracts::SurfaceId::Ask;
                rebind_surface(&state, ask, ask.hotkey_setting_key());
                crate::tray::show_ask_item(&app, on);
                if !on {
                    let stopped = state.ai.cancel_all();
                    if stopped > 0 {
                        tracing::info!("Ask AI switched off: stopped {stopped} streaming answer(s)");
                    }
                }
            }
            // Off means off now: what is running is stopped, and no second ↵ waits.
            crate::shell::KEY_ENABLED if value.as_bool() == Some(false) => {
                use tauri::Manager;
                if let Some(shell) = app.try_state::<Arc<crate::shell::Shell>>() {
                    shell.disabled();
                }
            }
            // The stickies' chord is not a surface's, so it is not `rebind_surface`'s
            // (`stickies::commands`); a refusal reaches the pane like a disk's.
            crate::stickies::commands::HOTKEY_KEY => {
                if let Some(said) = crate::stickies::commands::rebind_hotkey(&app) {
                    warning = Some(match warning {
                        Some(earlier) => format!("{earlier} {said}"),
                        None => said,
                    });
                }
            }
            // Stickies' switch owns the menu bar item and the chord, not merely a stored value
            // (`stickies::commands::switched`): off, neither may make a new sticky.
            crate::stickies::commands::ENABLED_KEY => {
                if let Some(said) = crate::stickies::commands::switched(&app) {
                    warning = Some(match warning {
                        Some(earlier) => format!("{earlier} {said}"),
                        None => said,
                    });
                }
            }
            // The background eviction sleeps until something gives it work, so a lowered
            // budget is applied now rather than at the next copy.
            key if crate::store::clips::BUDGET_KEYS.contains(&key) => state.store.wake_drain(),
            // The login item is a file the plugin writes, not a value anything reads: the switch
            // stored a value and changed nothing until this arm (`login_item`).
            crate::login_item::KEY => {
                if let Some(said) = crate::login_item::apply(&app, &state.settings, crate::login_item::Trigger::Changed) {
                    warning = Some(match warning {
                        Some(earlier) => format!("{earlier} {said}"),
                        None => said,
                    });
                }
            }
            // Sync's own switches start, stop or move it (`sync::service`); its other keys are read at
            // the next start, which these arms ask for. Asked of the sync thread, never run here: a
            // start reads the Keychain and walks the folder (upgrade #4).
            crate::sync::service::ENABLED_KEY | crate::sync::service::FOLDER_KEY | crate::sync::service::MAX_BLOB_KEY
            | crate::sync::service::EXCLUDE_APPS_KEY | crate::sync::service::SETTINGS_KEY | crate::sync::service::BACKUP_KEY => {
                use tauri::Manager;
                if let Some(sync) = app.try_state::<Arc<crate::sync::service::SyncService>>() {
                    sync.request_start();
                }
            }
            _ => {}
        }
        // A chosen setting changed here changes on the other Macs (`sync.settings`; the gate refuses
        // every other key, and every `sync.*` one).
        crate::sync::service::tell(&app, || {
            Some(crate::sync::local::LocalChange::SettingChanged { key: key.clone(), value_json: value.to_string() })
        });

        // Emit so every open surface reacts without polling — a hotkey change must
        // reach the clipboard panel even though settings changed it.
        events::emit(
            &app,
            DibsEvent::SETTINGS_CHANGED,
            SettingsChangedPayload { key, value },
        );
        // Last, after the arms and the event: a value that could not be saved, or whose
        // rename was not flushed, is still in effect, so everything above had to happen.
        // What the pane shows is what is true — in effect for this session but not saved,
        // or saved but not yet safe from a power loss — the same distinction
        // `rebind_surface` draws between a write and a registration.
        match warning {
            Some(said) => Err(said),
            None => Ok(()),
        }
    })
}

/// Which surface a settings key binds, if it binds one.
///
/// Derived from `SurfaceId` rather than written as a second table of strings: a new
/// surface then reaches this path by existing, instead of by someone remembering to add
/// it here. `key_binds_a_surface_for_every_surface_there_is` asserts the two agree.
fn surface_for_hotkey_key(key: &str) -> Option<crate::contracts::SurfaceId> {
    use crate::contracts::SurfaceId;
    [SurfaceId::Clipboard, SurfaceId::Ask, SurfaceId::Settings]
        .into_iter()
        .find(|surface| surface.hotkey_setting_key() == key)
}

/// Hand a surface's stored accelerator to the OS, and record whether it took.
///
/// Reads the accelerator back from the store rather than taking the raw `value`, for the
/// same reason `launcher.searchPaths` does: the setter has already validated and
/// normalised it, and a second interpretation here would quietly diverge from the one
/// that gets persisted and re-bound at the next launch.
fn rebind_surface(state: &AppState, surface: crate::contracts::SurfaceId, key: &str) {
    rebind_and_record(
        &state.hotkeys,
        &state.hotkey_conflicts,
        &state.settings,
        surface,
        key,
    );
}

/// [`rebind_surface`]'s whole body, over parts a test can build.
///
/// Split out so the claim "a chord refused when it is re-registered reaches the banner" is
/// tested end to end — the refusal *and* the `HotkeyConflict` the banner reads — rather
/// than as two halves that each pass on their own.
fn rebind_and_record(
    hotkeys: &crate::hotkeys::registry::HotkeyRegistry,
    conflicts: &std::sync::Mutex<Vec<HotkeyConflict>>,
    settings: &crate::settings::Settings,
    surface: crate::contracts::SurfaceId,
    key: &str,
) {
    // `configured_accelerator`, the function startup binds from, so a live rebind and the
    // next launch cannot disagree — and so Ask stays unbound while Ask AI is off however
    // the user edits its chord. Read, bound and recorded in one turn of the registry
    // (`HotkeyRegistry::rebind_configured`): two rebinds at once, Ask AI on then off, must
    // end as the later one says, banner included (final hunt 040 #8).
    //
    // Cleared first either way. An accelerator the user has *emptied* must stop working
    // immediately — leaving the old registration live would mean "unbound" was a lie.
    hotkeys.rebind_configured(surface, settings, |accelerator, outcome| {
        let mut conflicts = conflicts.lock().unwrap();
        conflicts.retain(|c| c.surface != surface);
        match outcome {
            Ok(()) => {
                tracing::info!("hotkey for {surface:?} is now {accelerator:?}");
            }
            Err(err) => {
                // Not an `Err` from `set_setting`. The write *did* happen, and reporting a
                // failed write would be false; what failed is the registration, which is a
                // different fact with a different remedy. The UI reads it from
                // `hotkey_conflicts` and shows the chord next to the reason.
                tracing::error!("hotkey {accelerator:?} for {surface:?} was refused: {err}");
                conflicts.push(HotkeyConflict {
                    surface,
                    accelerator: accelerator.to_owned(),
                    message: err.to_string(),
                    setting_key: key.to_owned(),
                });
            }
        }
    });
}

/// The answer row for a typed query, or `None` — `answers::route` and its grammars: calc, then
/// arithmetic in words, currency, time zones, dates and weather. It replaced `calc_eval`, whose
/// engine is its first grammar, unchanged.
///
/// `None` is the ordinary answer and the important one: every grammar keeps a corpus of strings
/// it must refuse, because an answer that hijacks `Safari`, `PST file` or `weather app` is worse
/// than no answer at all.
///
/// A command of its own rather than a `Query` action, and that is a finding rather than a
/// preference: the launcher's list is assembled in TypeScript from `list_clips`,
/// `list_notes`, `list_actions` and `list_conversations`, and `list_actions` is the **⌘K verb
/// palette** — a different list. A `Query` action would therefore appear only there, never
/// as the answer row above the results, which is the one place an answer belongs.
///
/// Never waits on the network. A currency or weather answer comes from cache; one that needs a
/// fetch comes back `pending` at once, so the row is reserved, and `answers:ready` says when to
/// ask again (`answers::live`). `locale` and `hour12` are the webview's (`navigator.language`,
/// `Intl`'s `hourCycle`): the readings that are a preference — °F, the 12-hour clock — follow
/// them, and the ones that depend on place follow the Mac's time zone.
///
/// `async`, so it runs on the async runtime and never on the main thread: nothing in it needs
/// AppKit, and a fault in a grammar must not be one in the run loop. It was synchronous until a
/// byte-index slice through `é` (`time in utc+1é5`) panicked there (the re-check, 2026-10-27).
/// Every grammar is still a few string scans over at most 256 bytes
/// (`answers::tests::every_offline_grammar_answers_in_under_two_milliseconds`).
#[tauri::command]
pub async fn answer_query(
    service: State<'_, Arc<crate::answers::live::Service>>,
    query: String,
    locale: Option<String>,
    hour12: Option<bool>,
    fetch: Option<String>,
) -> Result<Option<crate::answers::Answer>, String> {
    let env = crate::answers::Env::current(locale.as_deref(), hour12);
    // `typing`, `settled` or `now`: a forecast is not fetched for every keystroke of its city
    // (`answers::live::Fetch`, the re-check).
    let fetch = crate::answers::live::Fetch::from_word(fetch.as_deref());
    Ok(service.answer_with(&query, &env, fetch))
}

// ─── Files from the field (`files.rs`) ───────────────────────────────────────

/// `/…` and `~…` in the field: completions of the path typed, and — with `spotlight` — what
/// Spotlight finds by that name (1.5 s at most, `files::run_capped`). Off the async runtime's
/// threads: a `read_dir` and a process are blocking work.
#[tauri::command]
pub async fn files_search(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    files: State<'_, Arc<crate::files::Files>>,
    query: String,
    spotlight: Option<bool>,
) -> Result<Vec<crate::files::FileHit>, String> {
    require_panel(webview.label())?;
    refuse_unless_files_on(&state.settings)?;
    let files = files.inner().clone();
    tauri::async_runtime::spawn_blocking(move || files.search(&query, spotlight.unwrap_or(false)))
        .await
        .map_err(|e| e.to_string())
}

/// `files_search`'s gate: while Find files is off (`files.enabled`) nothing is listed and Spotlight
/// is not asked. The field already reads `/` and `~` as text then; this is for a page rendered
/// before the switch moved. Names the switch, so the way back is in the sentence.
fn refuse_unless_files_on(settings: &Settings) -> Result<(), String> {
    if crate::files::files_enabled(settings) {
        Ok(())
    } else {
        Err("Files are off — Settings › General › Find files with / and ~ turns them on.".into())
    }
}

/// ↵ opens a file row, ⌘R reveals it — and anything that would run code when opened, a Finder
/// alias included, is revealed on ↵ too (`Files::open`). Returns whether it was revealed.
#[tauri::command(async)]
pub fn files_open(
    webview: tauri::Webview,
    files: State<'_, Arc<crate::files::Files>>,
    path: String,
    reveal: Option<bool>,
) -> Result<bool, String> {
    require_panel(webview.label())?;
    files.open(&path, reveal.unwrap_or(false))
}

/// Paste the answer to `query` where the user was typing — ↵ on the answer row.
///
/// **It takes the query, not the text.** Rust works the answer out again and pastes only that
/// (`Service::paste_value`): a webview that sent text could send a stale row's — `2+2`'s `4`
/// after `2+20` was typed — or anything at all (the re-check, 2026-10-27).
///
/// Then `paste_clip`'s second phase with one flavour, plain text: the same queue (`PASTING`), the
/// same main-thread write and keystroke (`deliver`), the same `behavior.pasteAutomatically` (off,
/// it only copies). Written as Dibs's own, so it is not recorded as a copy; an answer the user
/// wants to keep they copy with ⌘C, which the history sees.
#[tauri::command]
pub async fn paste_answer(
    app: AppHandle,
    state: State<'_, AppState>,
    answers: State<'_, Arc<crate::answers::live::Service>>,
    query: String,
    locale: Option<String>,
    hour12: Option<bool>,
) -> Result<(), String> {
    let env = crate::answers::Env::current(locale.as_deref(), hour12);
    let text = answers.paste_value(&query, &env)?;
    refuse_if_target_is_ourselves(state.focused_app.as_ref(), &app.config().identifier).map_err(|_| {
        "Dibs is the frontmost application, so ⌘V would type the answer into Dibs itself — \
         switch to the window you meant to paste into and press ↵ again"
            .to_owned()
    })?;
    let expected_target = paste_target(state.focused_app.as_ref(), &state.settings)?;
    let _turn = PASTING.lock().await;
    let main = |job: MainJob| app.run_on_main_thread(job).map_err(|e| e.to_string());
    deliver(
        &main,
        Delivery {
            store: state.store.clone(),
            clipboard: state.clipboard.clone(),
            paster: state.paster.clone(),
            focused_app: state.focused_app.clone(),
            expected_target,
            settings: state.settings.clone(),
            panels: state.panels.clone(),
            to_write: vec![(crate::capture::classify::UTI_TEXT.to_owned(), text.into_bytes())],
            provenance: crate::self_write::WriteProvenance::default(),
        },
    )
    .await
}

/// The global accelerators the OS refused.
///
/// Empty is the ordinary case and the whole UI for this is conditional on it, so a
/// working install never pays a pixel for the feature.
#[tauri::command]
pub fn hotkey_conflicts(state: State<'_, AppState>) -> Vec<HotkeyConflict> {
    state.hotkey_conflicts.lock().unwrap().clone()
}

/// The damaged database this launch had to move aside, if it had to.
///
/// `None` on every ordinary launch, like `hotkey_conflicts` — and read off the
/// `Store` rather than out of a second piece of managed state, because the store is
/// the thing that knows: `store::recovery::open_or_recover` is what quarantined the
/// file, and carrying the answer on the store it returned means `lib.rs` needs no
/// wiring to keep the two together.
///
/// Cannot change after startup, since a database is opened exactly once, so the
/// hook that reads this needs no event subscription — unlike `hotkey_conflicts`,
/// which a rebind can create or resolve at any time. Except in one direction: an erase of
/// everything removes the quarantined file, and then the banner's "kept the damaged file at…"
/// would name nothing (`recovery::still_kept`).
#[tauri::command]
pub fn database_recovery(
    state: State<'_, AppState>,
) -> Option<crate::store::recovery::DatabaseRecovery> {
    crate::store::recovery::still_kept(state.store.recovery())
}

/// Damage found in the history while this session ran, which the next launch will repair, if
/// any has been (`store::integrity`).
///
/// `None` in every ordinary session. Unlike `database_recovery` it can change while the window is
/// up — the daily check, or a query, finds it — so the hook reads it on mount and takes
/// `database:damaged` after.
#[tauri::command]
pub fn database_damage(state: State<'_, AppState>) -> Option<crate::store::integrity::DatabaseDamage> {
    state.store.damage()
}

/// The copy capture last refused for its size, if the user has not dismissed it.
///
/// `None` is the ordinary case, like `hotkey_conflicts`. Read on mount and again on
/// `capture:refused`, because a refusal happens while the panel is usually hidden and
/// the user only goes looking for the copy later (`capture::limits`, TKT-057).
#[tauri::command]
pub fn capture_refusal(
    refusals: State<'_, crate::capture::limits::LastRefusal>,
) -> Option<crate::capture::limits::CaptureRefusal> {
    refusals.get()
}

/// Dismiss the refusal the banner drew, identified by its `id` — so a newer one that
/// arrived after the banner rendered is not cleared unseen, even within the same second.
#[tauri::command]
pub fn dismiss_capture_refusal(
    refusals: State<'_, crate::capture::limits::LastRefusal>,
    id: u64,
) {
    refusals.dismiss(id);
}

/// Search the clipboard history, in the mode the request names.
///
/// An empty query lists everything, newest first, pinned above unpinned. A
/// non-empty one is interpreted by `mode` — `exact`, `fuzzy`, `regex` or `mixed`,
/// the four `clipboard.searchMode` offers — and, for the modes a trigram index can
/// serve, answered from `clip_search` rather than by scanning the table.
///
/// Thin on purpose, and thinner than it was: the query used to be built here
/// against `clips.preview_text`, which capped every search at the first 4 KiB of a
/// clip and ignored the mode setting entirely. Both decisions now live in
/// `store::search`, where they can be tested without a Tauri `State`.
///
/// ## Why `mode` is an argument
///
/// Because a request has to describe itself. This used to call
/// `SearchMode::from_settings(&state.settings)` and read the mode **out of band**,
/// which let the renderer and this side disagree about which mode a given query ran
/// in. The live consequence: the in-panel mode chip writes `clipboard.searchMode`
/// through `useSettings.setSetting`, which is optimistic and fire-and-forget — the
/// panel's own state flips at once and the refetch is scheduled 60 ms later — so a
/// `set_setting` that had not committed yet meant this command answered the new
/// query in the *old* mode. Worse, the `settings:changed` that followed then carried
/// a value the renderer already held, so no state changed, nothing refetched, and
/// the user was left looking at results from the mode they had just switched away
/// from with no further event coming. 60 ms usually covers it; "usually" is not a
/// guarantee, and the same out-of-band read is what made it possible for the
/// renderer's fetch to stop depending on the mode at all.
///
/// Required rather than optional, and parsed rather than coerced: a caller that does
/// not say which mode gets a rejected command, not a guess, and a value this build
/// does not know is refused by name (§1.1, §1.8). `SearchMode::parse` builds that
/// message from the same table the schema's enum is checked against, so it cannot
/// offer a mode that does not work.
///
/// `sort` follows the same rule: the setting decides the panel's initial order, while the request
/// decides this query's order. Both are required and parsed from closed tables, so paging cannot
/// mix rows from two orders and an unknown value is refused by name.
///
/// `Err` is the *user's* error as often as ours — a half-typed regular expression
/// arrives here as `SearchError::Pattern`, an unknown mode as the message above —
/// and the surface already renders it (`useClips.error`), which is the difference
/// between "your pattern is unfinished" and a panel that looks empty.
#[tauri::command(async)]
pub fn list_clips(
    state: State<'_, AppState>,
    query: String,
    mode: String,
    sort: String,
    limit: u32,
) -> Result<Vec<Clip>, String> {
    let mode = crate::store::search::SearchMode::parse(&mode)?;
    let sort = crate::store::search::SortBy::parse(&sort)?;
    crate::store::search::search(
        &state.store,
        mode,
        &query,
        sort,
        limit,
    )
    .map_err(|e| e.to_string())
}

/// The one target a paste must never reach, and why it is a bundle id and not a window.
///
/// `SurfaceId` has several panels; a window comparison covers one of them, so a check written
/// against an `NSWindow` would pass for the clipboard panel and silently stop covering the
/// next surface somebody adds. A bundle-id equality covers all of them at once — including
/// surfaces that do not exist yet, which is the half a window comparison cannot have.
///
/// `None` from `frontmost()`, or an `AppInfo` with no `bundle_id`, is **not** a refusal. Those
/// are ordinary — Wayland cannot report it at all, and some processes have no bundle — and a
/// paste refused on "we could not tell" would break paste-back everywhere the fact is simply
/// unavailable, which is the reverse of this guard's purpose.
///
/// Takes the trait object and the id rather than `State` and a `const`, for the reason
/// [`PasteReadiness::read`] gives below: a `#[tauri::command]` needs a running app, and the
/// decision is worth more than the wiring. The id comes from `tauri.conf.json` at the call
/// site rather than being written out here, so it cannot drift from the bundle that ships.
pub fn refuse_if_target_is_ourselves(
    focused: &dyn crate::platform::FocusedApp,
    own_bundle_id: &str,
) -> Result<(), String> {
    let Some(seen) = frontmost_is_ourselves(focused, own_bundle_id) else {
        return Ok(());
    };
    // Names the id that was *seen*, not the one we compared against: when this fires the two
    // are equal, but the message is the only record of which surface was in front, and a
    // message quoting the constant would say the same thing whatever happened.
    Err(format!(
        "Dibs is the frontmost application ({seen}), so a synthetic ⌘V would type the clip \
         into Dibs's own field instead of your document — switch to the window you meant to \
         paste into and press ↵ again. The clip is still in your history"
    ))
}

/// [`refuse_if_target_is_ourselves`] for an answer, which is not a clip and is not in the
/// history: the same refusal, in words that are true of what is being pasted.
pub fn refuse_answer_into_ourselves(
    focused: &dyn crate::platform::FocusedApp,
    own_bundle_id: &str,
) -> Result<(), String> {
    let Some(seen) = frontmost_is_ourselves(focused, own_bundle_id) else {
        return Ok(());
    };
    Err(format!(
        "Dibs is the frontmost application ({seen}), so a synthetic ⌘V would type the answer \
         into Dibs's own field instead of your document — switch to the window you meant to \
         paste into and press ↵ again. The answer is still on the card"
    ))
}

/// The bundle id seen in front when it is Dibs's own, or `None` — the one decision both
/// refusals share (see [`refuse_if_target_is_ourselves`] for why `None` is never a refusal).
fn frontmost_is_ourselves(focused: &dyn crate::platform::FocusedApp, own_bundle_id: &str) -> Option<String> {
    let seen = focused.frontmost().and_then(|app| app.bundle_id)?;
    (seen == own_bundle_id).then_some(seen)
}

/// Pin the process that was in front when the user chose Paste. A bundle id is insufficient:
/// two windows from separate copies of one application share it, and the process can change while
/// rebuilding a large image. Refusing before the clipboard write preserves the user's current
/// copy when macOS cannot name any target at all.
fn paste_target(
    focused: &dyn crate::platform::FocusedApp,
    settings: &Settings,
) -> Result<Option<i32>, String> {
    if !settings.get_bool("behavior.pasteAutomatically").unwrap_or(true) {
        return Ok(None);
    }
    focused.frontmost_process_id().map(Some).ok_or_else(|| {
        "Dibs could not identify the application that should receive the paste, so it left the clipboard unchanged and pressed nothing".to_string()
    })
}

/// Put a clip on the clipboard and paste it into the previously-focused app.
///
/// Honours `behavior.pasteAutomatically`: when off, this only copies, which is
/// Maccy's behaviour and what some users prefer.
///
/// **Refuses before it reads anything.** The self-target check below runs ahead of the
/// flavour query and therefore ahead of the clipboard write: the state a user can recover
/// from is the one where the clip is still in the history and nothing of theirs was
/// overwritten, so a refusal that fired after the write would cost them their own clipboard
/// for a paste that never happened.
///
/// **Two phases, on two threads.** Reading the clip and rebuilding a screenshot's TIFF
/// (`capture::rebuild`) — 45–51 ms of AppKit and hashing for a Retina screenshot in a debug
/// build, about 250 ms for the largest — run on the blocking pool, so the panel does not freeze
/// for them. Writing the pasteboard, hiding the panel and pressing ⌘V run **on the main thread**
/// ([`deliver`]): ⌘V needs the layout's key, and Text Input Services on macOS 26 traps
/// (`islGetInputSourceListWithAdditions` → `dispatch_assert_queue_fail`, SIGTRAP) when it is
/// asked off the main thread while its input-source list refreshes — after a layout switch,
/// say. Tests never see it, because nothing refreshes the list in a test; keeping TIS on the
/// main thread is pinned by `keylayout::with_current_source` and `tests/architecture.rs`.
///
/// **The panel lets go of the keyboard before ⌘V is pressed.** A synthetic ⌘V goes to the key
/// window, and Dibs's non-activating panel *is* the key window while it is up — that is how it
/// takes typing without deactivating the app behind it. The keystroke used to be posted first
/// and the panel hidden after, so with `behavior.keepOpenAfterPaste` on the ⌘V reached Dibs
/// every time (the clip landed in its own search field and the app got nothing), and on the
/// default path the paste raced the hide. Now the panel is hidden — or, kept open, stepped aside
/// — and the ⌘V waits until no Dibs panel is key ([`press_step`]).
///
/// **One paste at a time, in the order they were pressed** (`PASTING`, a FIFO lock held across
/// both phases): two ↵ a few milliseconds apart must neither interleave one's write with the
/// other's keystroke nor finish in the wrong order because the first clip was a screenshot.
///
/// `Ok(Some(message))` is a paste that went out, but not whole — a screenshot whose TIFF macOS no
/// longer rebuilds exactly went out as its PNG — for the surface to say so (§1.1).
#[tauri::command]
pub async fn paste_clip(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    plain: Option<bool>,
) -> Result<Option<String>, String> {
    // Dibs itself in front, summoned from a sticky: the clip goes into that sticky, as its own
    // edit, rather than nowhere (`stickies::commands::paste_into_sticky`, the re-check of st040 #9).
    if frontmost_is_ourselves(state.focused_app.as_ref(), &app.config().identifier).is_some() {
        if let Some(pasted) = crate::stickies::commands::paste_into_sticky(&app, &id) {
            return pasted.map(|()| None);
        }
    }
    refuse_if_target_is_ourselves(state.focused_app.as_ref(), &app.config().identifier)?;
    let expected_target = paste_target(state.focused_app.as_ref(), &state.settings)?;
    let plain_only = plain.unwrap_or(false);
    let _turn = PASTING.lock().await;

    // Phase one, the blocking pool: the clip's flavours, a rebuilt TIFF in its slot.
    let (store, clipboard, clip_id) = (state.store.clone(), state.clipboard.clone(), id.clone());
    let pasted = tokio::task::spawn_blocking(move || {
        let pasted =
            crate::capture::rebuild::paste_flavors(&store, clipboard.as_ref(), &clip_id, plain_only)?;
        let to_write = flavors_to_write(pasted.flavors, &clip_id, plain_only)?;
        Ok::<_, String>((to_write, pasted.warning, pasted.updated))
    })
    .await
    .map_err(|e| e.to_string())??;
    let (to_write, warning, updated) = pasted;
    // A screenshot whose TIFF went stale, or matches again: the clip's meta says so now, and a
    // preview already open shows the note only if it is told.
    if updated {
        if let Ok(Some(clip)) = crate::store::clips::get(&state.store, &id) {
            events::emit_clip_updated(&app, &clip);
        }
    }

    // Phase two, the main thread: the write, the panel out of the way, then the keystroke.
    let main = |job: MainJob| app.run_on_main_thread(job).map_err(|e| e.to_string());
    deliver(
        &main,
        Delivery {
            store: state.store.clone(),
            clipboard: state.clipboard.clone(),
            paster: state.paster.clone(),
            focused_app: state.focused_app.clone(),
            expected_target,
            settings: state.settings.clone(),
            panels: state.panels.clone(),
            to_write,
            provenance: crate::self_write::WriteProvenance::from_clips(std::slice::from_ref(&id)),
        },
    )
    .await?;

    Ok(warning)
}

/// Paste an Ask answer from the field's inline card — the way [`paste_clip`] pastes a clip: the
/// same refusal, the same queue and the same delivery.
///
/// Its own command because an answer has no clip id to hand `paste_clip`, and filing it as a clip
/// first (`push_clip`) would put an answer the user may only have glanced at into their history
/// and race the capture poller for its id. Written as Dibs's own write (`deliver` →
/// `self_write`), so pasting it records nothing — exactly what pasting a clip does.
///
/// **Only the answer of a finished turn.** `turn_id` names the Ask turn the card drew, and the
/// text must be drawn from the answer Rust streamed for it (`ai::answered`) — so the webview
/// cannot type arbitrary text into the app in front, only an answer the user was shown.
#[tauri::command]
pub async fn paste_text(app: AppHandle, state: State<'_, AppState>, turn_id: String, text: String) -> Result<(), String> {
    refuse_answer_into_ourselves(state.focused_app.as_ref(), &app.config().identifier)?;
    let expected_target = paste_target(state.focused_app.as_ref(), &state.settings)?;
    crate::ai::answered::shared().check(&turn_id, &text)?;
    let source = crate::sync::derived::shared().provenance_of_answer(&|id| id == turn_id);
    let provenance = crate::self_write::WriteProvenance::from_parts(source.sources, source.unknown);
    let to_write = text_to_write(text)?;
    let _turn = PASTING.lock().await;
    let main = |job: MainJob| app.run_on_main_thread(job).map_err(|e| e.to_string());
    deliver(
        &main,
        Delivery {
            store: state.store.clone(),
            clipboard: state.clipboard.clone(),
            paster: state.paster.clone(),
            focused_app: state.focused_app.clone(),
            expected_target,
            settings: state.settings.clone(),
            panels: state.panels.clone(),
            to_write,
            provenance,
        },
    )
    .await
}

/// [`paste_text`]'s one flavour: the text, as plain text. Nothing to paste is refused before the
/// clipboard is touched, so a blank answer cannot cost the user what they had copied.
fn text_to_write(text: String) -> Result<Vec<(String, Vec<u8>)>, String> {
    if text.trim().is_empty() {
        return Err("there is no text to paste".into());
    }
    Ok(vec![(crate::capture::classify::UTI_TEXT.to_owned(), text.into_bytes())])
}

/// Paste text Rust is holding — a Shortcut's output (`shortcuts::commands::shortcuts_paste`) —
/// where the user was typing: [`paste_text`]'s refusal, queue and delivery, for text no Ask turn
/// names. The caller looked the text up by its own run id; the webview never sends it.
pub(crate) async fn paste_owned_text(app: &AppHandle, state: &AppState, text: String) -> Result<(), String> {
    paste_flavours_from(
        app,
        state,
        text_to_write(text)?,
        crate::self_write::WriteProvenance::default(),
    )
    .await
}

/// Paste `to_write` where the user was typing — `paste_text`'s second phase for a caller that has
/// worked out its own flavours (a file row's *Paste as…*, `files::commands`). The same queue, the
/// same main-thread write and keystroke, the same refusal to paste into Dibs itself.
pub(crate) async fn paste_flavours(app: &AppHandle, state: &AppState, to_write: Vec<(String, Vec<u8>)>) -> Result<(), String> {
    paste_flavours_from(app, state, to_write, crate::self_write::WriteProvenance::default()).await
}

/// [`paste_flavours`] for generated text that retains clip provenance until the pasteboard write.
pub(crate) async fn paste_flavours_from(
    app: &AppHandle,
    state: &AppState,
    to_write: Vec<(String, Vec<u8>)>,
    provenance: crate::self_write::WriteProvenance,
) -> Result<(), String> {
    refuse_answer_into_ourselves(state.focused_app.as_ref(), &app.config().identifier)?;
    let expected_target = paste_target(state.focused_app.as_ref(), &state.settings)?;
    if to_write.is_empty() {
        return Err("there is nothing to paste".into());
    }
    let _turn = PASTING.lock().await;
    let main = |job: MainJob| app.run_on_main_thread(job).map_err(|e| e.to_string());
    deliver(
        &main,
        Delivery {
            store: state.store.clone(),
            clipboard: state.clipboard.clone(),
            paster: state.paster.clone(),
            focused_app: state.focused_app.clone(),
            expected_target,
            settings: state.settings.clone(),
            panels: state.panels.clone(),
            to_write,
            provenance,
        },
    )
    .await
}

/// ⌘C on text Rust is holding: Dibs's own write, as [`copy_text`] makes it, so copying a
/// Shortcut's output does not record it as a copy.
pub(crate) fn copy_owned_text(state: &AppState, text: String) -> Result<(), String> {
    let to_write = text_to_write(text)?;
    crate::self_write::write(
        &state.store,
        state.clipboard.as_ref(),
        &to_write,
        crate::self_write::WriteProvenance::default(),
    )
    .map_err(|e| e.to_string())
}

/// One paste at a time, in the order asked: a FIFO lock whose guard `paste_clip` holds across the
/// `.await`s between its two phases.
static PASTING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// What goes on the pasteboard: every flavour, or the plain text alone for "paste without
/// formatting" — the keystroke is identical, the clipboard contents are not.
fn flavors_to_write(
    flavors: Vec<(String, Vec<u8>)>,
    id: &str,
    plain_only: bool,
) -> Result<Vec<(String, Vec<u8>)>, String> {
    if flavors.is_empty() {
        return Err(format!("clip {id} has no readable content"));
    }
    let to_write: Vec<(String, Vec<u8>)> = if plain_only {
        flavors
            .into_iter()
            .filter(|(uti, _)| uti == "public.utf8-plain-text")
            .collect()
    } else {
        flavors
    };
    if to_write.is_empty() {
        return Err("clip has no plain-text representation".into());
    }
    Ok(to_write)
}

/// One job for the main thread.
type MainJob = Box<dyn FnOnce() + Send + 'static>;

/// Hands a job to the main thread: `app.run_on_main_thread` in the app, the calling thread in a
/// test. A parameter rather than an `AppHandle` so [`deliver`]'s order can be asserted with fakes.
type MainThread<'a> = dyn Fn(MainJob) -> Result<(), String> + Sync + 'a;

/// Run `work` on the main thread and wait for what it returns.
async fn on_main<T: Send + 'static>(
    main: &MainThread<'_>,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    let (done, finished) = tokio::sync::oneshot::channel();
    main(Box::new(move || {
        let _ = done.send(work());
    }))?;
    finished
        .await
        .map_err(|_| "the paste was dropped before it reached the main thread".to_string())
}

/// What [`deliver`] works with: the write and the keystroke's platform halves, and the flavours.
struct Delivery {
    store: Arc<Store>,
    clipboard: Arc<dyn crate::platform::Clipboard>,
    paster: Arc<dyn Paster>,
    focused_app: Arc<dyn crate::platform::FocusedApp>,
    expected_target: Option<i32>,
    settings: Arc<Settings>,
    panels: Arc<crate::surfaces::Surfaces>,
    to_write: Vec<(String, Vec<u8>)>,
    provenance: crate::self_write::WriteProvenance,
}

/// How often a paste looks again for the keyboard to be free.
///
/// Each look is a job on the main thread with a sleep between, never a loop on it: the panel lets
/// go of the keyboard as AppKit and the window server process the hide, which happens in the run
/// loop a busy-wait would be blocking. The first look is one interval after the hide, so the run
/// loop has turned at least once before anything is pressed.
const RELEASE_POLL: std::time::Duration = std::time::Duration::from_millis(10);

/// The longest a paste waits for Dibs's panel to stop being the key window before refusing.
///
/// In practice the first look finds it free. A panel still key after this is one the hide did not
/// reach, and a ⌘V now would type the clip into Dibs — so the paste is refused, by name.
const PANEL_RELEASE_WAIT: std::time::Duration = std::time::Duration::from_millis(200);

/// The longest a paste waits for the user to let go of ⇧ and ⌥ before pressing ⌘V anyway.
///
/// ⇧↵ and ⌘⇧↵ choose a paste with a modifier down, and a key still held when the ⌘V goes out
/// reaches the app with it — ⇧⌘V is "Paste and Match Style" in most apps. A press of ↵ lasts
/// about a tenth of a second, so this covers letting go of the chord, and a user who keeps ⇧ held
/// on purpose waits no longer than this for their paste. ⌘ is not waited for: the keystroke
/// carries it anyway.
const MODIFIER_RELEASE_WAIT: std::time::Duration = std::time::Duration::from_millis(150);

/// The longest a paste waits for ⌃ — longer, because ⌃ is the one that turns the paste into
/// something else of Dibs's own: ⌃⌘V is the chord that opens the panel, so a ⌃ still held from
/// it (⌃⌘V, then ↵ before ⌃ is up) made the "paste" reopen Dibs. Past this it goes anyway with
/// its flags set to ⌘ alone (`MacPaster::post_command_v`).
const CONTROL_RELEASE_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// How long after the ⌘V a kept-open panel takes the keyboard back.
///
/// Brought back without it — at once, the panel could take the ⌘V back before the app it was for
/// had read it — but left without it, a keyboard user's next ↓ and ↵ went into their document
/// instead of the list. The window server routes a posted key in a few milliseconds; this is
/// several times that, and short enough that the next keystroke reaches the panel.
const KEYBOARD_BACK_AFTER: std::time::Duration = std::time::Duration::from_millis(75);

/// `paste_clip`'s second phase: write, step aside, then press ⌘V once nothing of Dibs's holds
/// the keyboard. Every step runs on `main` — in the app, the main thread (`paste_clip`'s docs).
async fn deliver(main: &MainThread<'_>, delivery: Delivery) -> Result<(), String> {
    let Delivery {
        store,
        clipboard,
        paster,
        focused_app,
        expected_target,
        settings,
        panels,
        to_write,
        provenance,
    } = delivery;

    let next = {
        let (store, writing_clipboard, paster, panels) =
            (store.clone(), clipboard.clone(), paster.clone(), panels.clone());
        on_main(main, move || {
            write_and_release(
                &store,
                writing_clipboard.as_ref(),
                paster.as_ref(),
                &settings,
                &panels,
                &to_write,
                provenance,
            )
        })
        .await??
    };
    let AfterWrite::Press { reshow } = next else {
        return Ok(());
    };
    let expected_target = expected_target.ok_or_else(|| {
        "Dibs could not verify the application that should receive the paste; the clip is on the clipboard and nothing was pressed".to_string()
    })?;

    let started = std::time::Instant::now();
    loop {
        tokio::time::sleep(RELEASE_POLL).await;
        let (paster, looking, focused, waited) = (
            paster.clone(),
            panels.clone(),
            focused_app.clone(),
            started.elapsed(),
        );
        let pressed = on_main(main, move || {
            press_when_released(
                paster.as_ref(),
                focused.as_ref(),
                expected_target,
                &looking,
                reshow,
                waited,
            )
        })
        .await?;
        if let Some(pressed) = pressed {
            if pressed.is_ok() && reshow {
                // A kept-open panel must not take the queued ⌘V back. The selected clip stays on
                // the pasteboard: `CGEventPost` proves only that the event was queued, so restoring
                // the old value on this timer made a busy receiver paste the wrong content.
                tokio::time::sleep(KEYBOARD_BACK_AFTER).await;
                let panels = panels.clone();
                on_main(main, move || give_the_keyboard_back(&panels)).await?;
            }
            return pressed;
        }
    }
}

/// A kept-open panel, back on screen after its paste, takes the keyboard again — unless the user
/// has closed it in the meantime, or it already has it.
///
/// **Through a show, at the last position, and not a bare `make_key`.** Over a full-screen app the
/// panel brought back without the keyboard can land on the desktop's Space, and `make_key` made it
/// key there: invisible, holding the keyboard, so the next ↵ pasted again into a hub nobody could
/// see. `Surfaces::show` reaches `Panel::show`, whose panel-already-up-on-the-active-Space branch
/// is the same order-front and make-key, and whose other branch puts the panel on the active
/// Space first — the clear-then-set of its Space flags and the repair after it (`MacPanel::show`).
/// The last position, so it comes back where it stepped aside from.
fn give_the_keyboard_back(panels: &crate::surfaces::Surfaces) {
    if let Some(panel) = panels.get(SurfaceId::Clipboard) {
        if panel.is_visible() && !panel.is_key() {
            panels.show(SurfaceId::Clipboard, crate::platform::PanelPosition::LastPosition);
        }
    }
}

/// What is left to do once the clip is on the clipboard.
#[derive(Debug, PartialEq, Eq)]
enum AfterWrite {
    /// Nothing: `behavior.pasteAutomatically` is off, so this was a copy.
    Done,
    /// Press ⌘V once the keyboard is free and, with `behavior.keepOpenAfterPaste`, bring the
    /// panel back after the receiver has had a run-loop turn.
    Press { reshow: bool },
}

/// The write, and the panel out of the keyboard's way. **On the main thread only** — it hides a
/// panel, and asks Text Input Services for the layout's key (`paste_clip`'s docs say why).
fn write_and_release(
    store: &Store,
    clipboard: &dyn crate::platform::Clipboard,
    paster: &dyn Paster,
    settings: &Settings,
    panels: &crate::surfaces::Surfaces,
    to_write: &[(String, Vec<u8>)],
    provenance: crate::self_write::WriteProvenance,
) -> Result<AfterWrite, String> {
    let keep_open = settings.get_bool("behavior.keepOpenAfterPaste").unwrap_or(false);
    let paste_automatically = settings.get_bool("behavior.pasteAutomatically").unwrap_or(true);

    // As Dibs's own write, so pasting does not register as the user copying. The selected clip
    // remains the clipboard's current value after a successful paste, matching what the target
    // reads even if its queued ⌘V is delayed.
    crate::self_write::write_on_main_thread(
        store,
        clipboard,
        to_write,
        provenance,
    )
        .map_err(|e| e.to_string())?;

    if !paste_automatically {
        if !keep_open {
            panels.hide(SurfaceId::Clipboard);
        }
        return Ok(AfterWrite::Done);
    }

    // The two refusals the user can act on, **before** the panel moves: the copy has happened,
    // and the panel is where the toast saying so is drawn (`ClipboardSurface.tsx`,
    // `refusedPasteBack`). Asked again when the key is pressed; asked here so it can be seen.
    if !paster.is_permitted() {
        return Err(PlatformError::AccessibilityDenied.to_string());
    }
    paster.paste_key().map_err(|e| e.to_string())?;

    if keep_open {
        // Hidden directly rather than through `Surfaces::hide`, whose listener empties the hub's
        // search field (`surface:hidden`): kept open, the panel comes straight back as it was.
        if let Some(panel) = panels.get(SurfaceId::Clipboard) {
            panel.hide();
        }
    } else {
        panels.hide(SurfaceId::Clipboard);
    }
    Ok(AfterWrite::Press { reshow: keep_open })
}

/// Whether a Dibs panel — any surface — is the key window, so a ⌘V now would reach Dibs.
fn dibs_holds_keyboard(panels: &crate::surfaces::Surfaces) -> bool {
    // Through a `match` with no wildcard, so a new `SurfaceId` does not compile until whoever
    // adds it has looked here.
    [SurfaceId::Clipboard, SurfaceId::Ask, SurfaceId::Settings]
        .map(|id| match id {
            SurfaceId::Clipboard | SurfaceId::Ask | SurfaceId::Settings => id,
        })
        .into_iter()
        .filter_map(|id| panels.get(id))
        .any(|panel| panel.is_key())
}

/// How a refusal that left the clip on the clipboard ends, word for word — the sentence
/// `refusedPasteBack` (`ClipboardSurface.tsx`) recognises, so the toast says "Copied — press ⌘V"
/// rather than a red "Paste failed" over a copy that happened. The layout and grant refusals have
/// sentences of their own; this is the one for the rest.
const COPIED_NOT_PRESSED: &str = "the clip is on the clipboard; press ⌘V";

/// A copy-only refusal because another process became frontmost before the keystroke.
const COPIED_TARGET_CHANGED: &str =
    "Copied, not pasted — the application in front changed. Return to the application you meant to paste into, then press ⌘V.";

/// Whether a paste's error came **after** its write: what was pasted is on the clipboard and only
/// the ⌘V was not pressed — no Accessibility grant, a layout with no `v` (`PasteKeyUnavailable`,
/// "the clip is on the clipboard; paste it from the app's Edit menu"), Dibs still holding the
/// keyboard ([`COPIED_NOT_PRESSED`]), or the intended target no longer in front
/// ([`COPIED_TARGET_CHANGED`]). The four `refusedPasteBack` (`pasteRefusal.ts`) tells from a
/// failure; a snippet's paste counts one as a use (`snippets::commands::after_paste`).
pub(crate) fn copied_but_not_pressed(err: &str) -> bool {
    err == PlatformError::AccessibilityDenied.to_string()
        || err == COPIED_TARGET_CHANGED
        || err.contains("the clip is on the clipboard")
}


/// What a paste does on one look at the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PressStep {
    /// Not yet: look again in [`RELEASE_POLL`].
    Wait,
    Press,
    /// Dibs still has the keyboard after [`PANEL_RELEASE_WAIT`]; a ⌘V would type into it.
    Refuse,
    /// The application that was in front when the paste began is no longer in front.
    RefuseTarget,
}

/// The process observations around one paste.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ActivationObservation {
    expected_target: i32,
    observed_target: Option<i32>,
}

/// Add target verification to [`press_step`]. A process change wins over every timing state: once
/// the destination differs, waiting cannot make this particular paste safe again.
fn verified_press_step(
    observation: ActivationObservation,
    dibs_holds_keyboard: bool,
    held: crate::platform::HeldModifiers,
    waited: std::time::Duration,
) -> PressStep {
    if observation.observed_target != Some(observation.expected_target) {
        return PressStep::RefuseTarget;
    }
    press_step(dibs_holds_keyboard, held, waited)
}

/// The decision, pure, so its edges are a table rather than a timing test.
///
/// Dibs's own panel holding the keyboard is a refusal once the wait runs out — a ⌘V then would
/// type into Dibs. The user's modifiers are not: past [`MODIFIER_RELEASE_WAIT`] (⇧, ⌥) or
/// [`CONTROL_RELEASE_WAIT`] (⌃) the paste goes ahead, because it is still the paste they chose.
fn press_step(
    dibs_holds_keyboard: bool,
    held: crate::platform::HeldModifiers,
    waited: std::time::Duration,
) -> PressStep {
    if dibs_holds_keyboard {
        return if waited < PANEL_RELEASE_WAIT {
            PressStep::Wait
        } else {
            PressStep::Refuse
        };
    }
    if (held.control && waited < CONTROL_RELEASE_WAIT)
        || (held.shift_or_option && waited < MODIFIER_RELEASE_WAIT)
    {
        return PressStep::Wait;
    }
    PressStep::Press
}

/// One look at the keyboard and, if it is free, the keystroke. `None` is "look again".
///
/// **On the main thread only**, and the keystroke's one home: ⌘V needs the layout's key, which is
/// a Text Input Services call. The look and the press are one job, so nothing can take the
/// keyboard back between them.
fn press_when_released(
    paster: &dyn Paster,
    focused_app: &dyn crate::platform::FocusedApp,
    expected_target: i32,
    panels: &crate::surfaces::Surfaces,
    reshow: bool,
    waited: std::time::Duration,
) -> Option<Result<(), String>> {
    let observation = ActivationObservation {
        expected_target,
        observed_target: focused_app.frontmost_process_id(),
    };
    let step = verified_press_step(
        observation,
        dibs_holds_keyboard(panels),
        paster.held_modifiers(),
        waited,
    );
    let pressed = match step {
        PressStep::Wait => return None,
        PressStep::RefuseTarget => {
            tracing::warn!(
                expected_target,
                observed_target = ?observation.observed_target,
                "the paste target changed while Dibs was preparing the clipboard; not pressing ⌘V"
            );
            Err(COPIED_TARGET_CHANGED.to_owned())
        }
        PressStep::Refuse => {
            tracing::warn!(
                "a Dibs panel was still the key window {waited:?} after the paste hid it; \
                 not pressing ⌘V, which would have typed into Dibs"
            );
            Err(format!(
                "Dibs still had the keyboard when it came to press ⌘V, so it pressed nothing \
                 rather than paste into itself — {COPIED_NOT_PRESSED}"
            ))
        }
        PressStep::Press => paster.paste().map_err(|e| e.to_string()),
    };
    // Kept open, the panel comes back. After a refusal or a failed press it comes back on the
    // default path too: the toast saying the clip is on the clipboard is drawn in it, and a toast
    // in a hidden panel is never read. Without the keyboard either way — after a refusal the
    // user's next step is ⌘V in their own document.
    if reshow || pressed.is_err() {
        if let Some(panel) = panels.get(SurfaceId::Clipboard) {
            panel.show_without_key();
        }
    }
    Some(pressed)
}

/// Why paste-back cannot work, in time for the banner rather than after the keystroke.
///
/// Spec §10: a synthetic keystroke that goes nowhere is indistinguishable from a broken
/// app, so the UI draws a banner instead of letting ↵ fail. There are **two** reasons it
/// can fail and they need different sentences, which is why this is a struct and not the
/// `accessibility_granted -> bool` it replaces: a bool could only carry one of them, and
/// the one it dropped is the one no permission fixes.
///
/// Both fields, every time, and neither shadows the other. A machine can be denied
/// Accessibility *and* sitting on a layout with no `v`; collapsing that to one verdict in
/// Rust would decide in the core what the banner should say, and which sentence helps is a
/// front-end judgement (`usePasteReadiness.ts` holds it, and says why).
#[derive(Debug, Serialize, serde::Deserialize, ts_rs::TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct PasteReadiness {
    /// Whether the OS will let a synthetic ⌘V reach the frontmost app. Without it, Dibs
    /// still copies; it just cannot paste for you.
    pub accessibility: bool,
    /// The active layout's name when **no key on it types `v`**; absent when one does.
    ///
    /// A name rather than a flag, because naming it *is* the message.
    /// `com.apple.keylayout.Turkmen` ships with macOS and the Turkmen alphabet has no `v`,
    /// so there is no ⌘V to send and no permission that would change that — "paste failed"
    /// would send the user hunting for a grant they already have (§1.1).
    pub layout_without_v: Option<String>,
}

impl PasteReadiness {
    /// Ask a paster both questions.
    ///
    /// Takes the trait object rather than `State`, so it is reachable from a unit test with
    /// `FakePaster` — a `#[tauri::command]` needs a running app and the decision here is
    /// worth more than the wiring around it (§1.5).
    fn read(paster: &dyn Paster) -> Self {
        Self {
            accessibility: paster.is_permitted(),
            // Only `PasteKeyUnavailable` becomes a banner. Any other failure to read the
            // layout is a fact about Text Input Services, not about the keyboard, and
            // reporting it as "this layout has no v" would be a false alarm of exactly the
            // kind the front end's `unknown` state exists to avoid on the permission side.
            // Those go to the toast the paste itself raises, which carries the real message.
            layout_without_v: match paster.paste_key() {
                Err(PlatformError::PasteKeyUnavailable(layout)) => Some(layout),
                _ => None,
            },
        }
    }
}

/// Whether paste-back is currently possible, and if not, why.
///
/// One round trip for [`PermissionsReport`]'s reason: two calls could report two different
/// moments, and a banner assembled out of those could name a layout the user has already
/// switched away from.
#[tauri::command]
pub fn paste_readiness(state: State<'_, AppState>) -> PasteReadiness {
    // Through the `Paster`, not the platform module, so the banner and every paste read the
    // same source — a banner that consulted a second implementation could say "ready" over a
    // paste path that disagrees.
    PasteReadiness::read(state.paster.as_ref())
}

/// Show the hub with its Settings pane open.
///
/// **There is no settings window any more**, and removing it is the point:
/// "it would be more ideal if it opened in the same window that we do everything
/// else in. we should never have it more complex or less UX than we need to."
///
/// It also retires a bug class rather than one bug. A separate settings window had
/// to become the frontmost window of a menu-bar app that deliberately never
/// activates, and it failed at that twice for unrelated reasons — once because the
/// activation policy kept the app from coming forward at all, and once because the
/// panel it was launched from is `alwaysOnTop` and covered it. A pane inside the
/// panel cannot be behind the panel.
///
/// Reached from the footer button, from ⌘, in-panel, and from the status item.
/// That third route matters: a status item can be invisible for reasons the app
/// cannot detect — under a MacBook's notch on a crowded menu bar (macOS does not
/// reflow around it), swallowed by a menu-bar manager, or switched off via
/// `general.showInStatusBar` — and each left the user unable to reach the setting
/// that would have fixed it.
///
/// ⌘, is handled in-panel rather than as a global accelerator.
/// `hotkey.surface.settings` stays unbound on purpose: claiming the conventional
/// chord system wide would take it from every other application.
#[tauri::command]
pub fn open_settings(app: AppHandle, state: State<'_, AppState>, pane: Option<String>) {
    crate::surfaces::open_settings(&app, &state.panels, &state.settings, pane.as_deref());
}

/// The pane Rust held for the hub until its page could listen — the first-run Tour — once.
///
/// Asked by the page on mount. See [`crate::surfaces::PendingPane`] for why setup cannot simply
/// emit it. Taking the Tour does not spend its flag; [`tour_shown`] does.
#[tauri::command]
pub fn take_pending_pane(pending: State<'_, crate::surfaces::PendingPane>) -> Option<String> {
    pending.take()
}

/// The first-run Tour is on screen: spend `general.showTourOnLaunch`.
///
/// Sent by the page once the Tour has mounted — see [`crate::surfaces::spend_tour_flag`] for why
/// then, and not when the request was made or taken.
#[tauri::command]
pub fn tour_shown(state: State<'_, AppState>) {
    crate::surfaces::spend_tour_flag(&state.settings);
}

// ─── OS permissions ──────────────────────────────────────────────────────────

/// What macOS has and has not let Dibs do.
///
/// One struct rather than three commands, because the Permissions pane redraws all
/// of it together and three round trips could report three different moments — the
/// user revokes Accessibility in System Settings while the pane is open, and half
/// the pane updates.
#[derive(Debug, Serialize, serde::Deserialize, ts_rs::TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct PermissionsReport {
    /// Whether a synthetic ⌘V will reach the frontmost app. Without this, Dibs
    /// still copies; it just cannot paste for you.
    pub accessibility: bool,
    /// Whether this macOS gates programmatic pasteboard reads (15.4+).
    ///
    /// **Not a grant state.** `NSPasteboard` exposes `accessBehavior` as a request,
    /// not as a report, so there is no API that says whether the user allowed it.
    /// This is the question being asked, and the UI says what it implies rather
    /// than inventing an answer.
    pub pasteboard_gated: bool,
    /// `"26.6"` — so the pane can name the OS whose rules it is describing.
    pub os_version: String,
}

#[tauri::command]
pub fn permissions_state(state: State<'_, AppState>) -> PermissionsReport {
    // Accessibility comes through the `Paster` rather than from the platform module
    // directly, so the pane and every paste read the same source. A pane that
    // consulted a second implementation could show "granted" over a paste path that
    // disagrees.
    let accessibility = state.paster.is_permitted();

    #[cfg(target_os = "macos")]
    let (pasteboard_gated, os_version) = {
        use crate::platform::macos::permissions;
        let (major, minor) = permissions::os_version();
        (
            permissions::pasteboard_access_is_gated(),
            format!("{major}.{minor}"),
        )
    };
    #[cfg(not(target_os = "macos"))]
    let (pasteboard_gated, os_version) = (false, String::new());

    PermissionsReport {
        accessibility,
        pasteboard_gated,
        os_version,
    }
}

/// What Settings › Hotkeys says under "Tap ⌘ twice to open Dibs".
///
/// Four facts rather than one verdict, because each has its own sentence and its own
/// remedy: switched off; waiting for Accessibility (the taps are only watched once it is
/// granted — `platform::macos::double_tap`); starting (granted, monitors not installed yet,
/// up to one poll); or paused because an app is protecting the keyboard, where only the chord
/// works. Which sentence to show is the front end's call (`DoubleTapStatus.tsx`).
#[derive(Debug, Serialize, serde::Deserialize, ts_rs::TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct DoubleTapStatus {
    /// `hotkey.doubleTapCommand`.
    pub enabled: bool,
    /// Whether Dibs has Accessibility, read the way every paste reads it.
    pub accessibility: bool,
    /// Whether the key monitors are installed.
    pub watching: bool,
    /// Whether secure keyboard entry is on somewhere, hiding the taps.
    pub keyboard_protected: bool,
}

#[tauri::command]
pub fn double_tap_status(state: State<'_, AppState>) -> DoubleTapStatus {
    #[cfg(target_os = "macos")]
    let (watching, keyboard_protected) = (
        crate::platform::macos::double_tap::is_watching(),
        crate::platform::macos::double_tap::keyboard_protected(),
    );
    // Nothing watches taps off macOS; the setting is still drawn, and says so by being off.
    #[cfg(not(target_os = "macos"))]
    let (watching, keyboard_protected) = (false, false);

    DoubleTapStatus {
        enabled: state
            .settings
            .get_bool(crate::hotkeys::double_tap::SETTING_KEY)
            .unwrap_or(true),
        accessibility: state.paster.is_permitted(),
        watching,
        keyboard_protected,
    }
}

/// Ask macOS to show the Accessibility prompt.
///
/// Materially better than sending the user to System Settings: the prompt adds
/// Dibs to the list already selected, where the pane leaves them hunting for a
/// `+` and a file picker — the step most people abandon.
///
/// Returns the trust state *now*, which is normally `false` on success: the prompt
/// is asynchronous and nobody has clicked yet. The pane keeps polling
/// `permissions_state`, which is why this value is a courtesy rather than the
/// answer. The OS shows the prompt at most once per launch, so the pane offers the
/// System Settings route as well.
#[tauri::command]
pub fn request_accessibility(state: State<'_, AppState>) -> bool {
    // **Get out of the way before asking**, and this is not politeness — it is the difference
    // between a prompt the user can answer and an app that looks hung.
    //
    // The panel is an `alwaysOnTop` floating `NSPanel`, which outranks an ordinary window at
    // *every* level including a system dialog's. The TCC prompt this call raises would appear
    // *behind* it: the user sees a frozen Dibs, no dialog, and nothing to click. Sol hit
    // exactly this (ospfranco/sol#67) — its always-on-top window occluded the macOS permission
    // dialog and the reporter force-quit the app, having concluded it had hung.
    //
    // Hiding every panel is safe here because the user has just clicked a button in a settings
    // pane and is about to be handed to the OS; there is nothing on screen worth preserving,
    // and the pane is still there when they come back.
    state.panels.hide_all();

    #[cfg(target_os = "macos")]
    {
        crate::platform::macos::permissions::prompt_for_accessibility()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Which System Settings pane to open. An enum, not a URL.
///
/// The webview may never hand Rust a `x-apple.systempreferences:` string to launch:
/// that scheme reaches every pane on the machine, and `open_url` already exists for
/// links the user chose. These five are the ones Dibs can explain, so these
/// five are the ones it can open.
#[derive(Debug, Clone, Copy, serde::Deserialize, Serialize, ts_rs::TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub enum PrivacyPane {
    Accessibility,
    /// "Paste from Other Apps" — macOS 15.4+ only. Absent on older systems, where
    /// opening it lands on the Privacy & Security root, which is still the right
    /// neighbourhood.
    Pasteboard,
    /// Where Dibs's own login item lives, for "start at login".
    LoginItems,
    /// Calendars, for the field's `next meeting` and `agenda` (`agenda/`) — after a no.
    Calendars,
    /// Reminders, for `remind me …` (`agenda/`) — after a no.
    Reminders,
}

impl PrivacyPane {
    fn url(self) -> &'static str {
        match self {
            Self::Accessibility => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            }
            Self::Pasteboard => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Pasteboard"
            }
            Self::LoginItems => {
                "x-apple.systempreferences:com.apple.LoginItems-Settings.extension"
            }
            Self::Calendars => "x-apple.systempreferences:com.apple.preference.security?Privacy_Calendars",
            Self::Reminders => "x-apple.systempreferences:com.apple.preference.security?Privacy_Reminders",
        }
    }
}

#[tauri::command]
pub fn open_privacy_pane(pane: PrivacyPane) -> Result<(), String> {
    std::process::Command::new("open")
        .arg(pane.url())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("could not open System Settings: {e}"))
}

/// Name, version, build identity and clip count, for the About panel and the footer.
///
/// Read from the bundle rather than hardcoded in the frontend, so the number a
/// user reads back in a bug report is the number that was actually built.
///
/// **`version` alone was not enough, and that was the defect.** It is the Tauri
/// package version — `[package] version` in `Cargo.toml`, its one home since
/// `tauri.conf.json` stopped carrying a copy (`scripts/release.sh` refuses a release
/// where package.json disagrees) — and between releases it is byte-identical in every
/// build, which is why the user
/// could rebuild twice and say *"i dont see the new version running"*. It is kept,
/// because it is the thing a release is called; `build_label` is the thing that tells
/// two builds of it apart.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    /// The build identity as one line, e.g. `build 00042 · 9f3c1ab · uncommitted`.
    ///
    /// **Composed here and nowhere else.** `build.rs` emits four separate facts and
    /// this is the only place they become a sentence, so the webview displays a
    /// string it cannot author and two stamps can never disagree.
    pub build_label: String,
    /// `2026-10-06 14:23`, local, or empty when the clock could not be read.
    pub built_at: String,
    /// Clips currently stored — the one number an About panel can show that is
    /// about *this* user rather than about the build.
    pub clip_count: u32,
    /// The live log file (`~/Library/Logs/Dibs/dibs.log`), or empty when this session
    /// has no file log — and then the panel draws no "Reveal" control, because it would
    /// reveal nothing (AGENTS.md §1.1). See `diagnostics.rs`.
    pub log_path: String,
    /// About what the history occupies on disk: `store::clips::total_bytes`, the sum of its
    /// live clips' costs (`store::cost`) and the number `clipboard.maxTotalBytes` is enforced
    /// against, so the size the panel shows and the size the budget acts on are one
    /// expression. The title row summed the flavours of the clips it held instead, about a
    /// fourteenth of the disk for text, and once the history outgrew a page, a different
    /// population too.
    pub total_bytes: u64,
}

/// The build identity, as one readable line.
///
/// Three facts, ` · `-separated, in the order a person reads them out over a support
/// call: *"build zero zero zero four two, nine f three c one a b, uncommitted."*
///
/// **The number is zero-padded to five digits**, which is both what the user wrote
/// (*"a version (v.xxxxx)"*) and what makes a plain lexical sort of two labels agree
/// with build order up to 99999. It is a build *identity with gaps*, not a tally of
/// builds, and nothing here may describe it as one: `build.rs` guarantees that no two
/// builds sharing a target directory are handed the same number, and `built_at` covers
/// the one case where the number is not unique for ever (`cargo clean` restarts it).
///
/// Every failure has its own word, because a build identity that is *absent* and one
/// that is *unreadable* are different bug reports:
///
/// | state | label |
/// |---|---|
/// | numbered, committed, clean | `build 00042 · 9f3c1ab` |
/// | numbered, uncommitted work | `build 00042 · 9f3c1ab · uncommitted` |
/// | no number to be had | `build unnumbered · 9f3c1ab` |
/// | git could not answer | `build 00042 · commit unknown` |
///
/// `env!` rather than `option_env!` deliberately: these are set by `build.rs` on
/// every build, so an absent one means the build script did not run — and that must
/// fail the compile loudly rather than degrade into a label that looks fine.
/// `pub(crate)` because the log needs it too: a panic report and the startup line carry the
/// same identity the About panel shows, so a log can be matched to the build that wrote it.
pub(crate) fn build_label() -> String {
    let number: u64 = env!("DIBS_BUILD_NUMBER").trim().parse().unwrap_or(0);
    // 0 is `build.rs` saying it could not claim a number nobody else is using — see
    // `next_build_number` there. "unnumbered" is deliberately not a number.
    let numbered = if number == 0 {
        "build unnumbered".to_string()
    } else {
        format!("build {number:05}")
    };

    let commit = env!("DIBS_BUILD_COMMIT").trim();
    if commit.is_empty() {
        // No sha means no honest statement about the working tree either, so the
        // dirty flag is deliberately not reported here. See `build.rs::git_identity`.
        return format!("{numbered} · commit unknown");
    }

    match env!("DIBS_BUILD_DIRTY").trim() {
        "dirty" => format!("{numbered} · {commit} · uncommitted"),
        "clean" => format!("{numbered} · {commit}"),
        _ => format!("{numbered} · {commit} · commit state unknown"),
    }
}

/// The byte budget's notice as it stands, for a window that opens after the trim it
/// reports (`StorageTrimBanner`). `None` when nothing has been removed since it was
/// last dismissed.
#[tauri::command]
pub fn history_trim(state: State<'_, AppState>) -> Option<crate::ipc::events::HistoryTrimmedPayload> {
    state.store.trims().current().map(Into::into)
}

/// The user read the notice: clear it, so the next removal starts a new one.
#[tauri::command]
pub fn dismiss_history_trim(state: State<'_, AppState>) {
    state.store.trims().dismiss();
}

#[tauri::command]
pub fn app_info(app: AppHandle, state: State<'_, AppState>) -> AppInfo {
    let package = app.package_info();
    // `clips::count` rather than a `COUNT(*)` of its own: a clip in the delete
    // window is off the list, and a second count that included it would disagree
    // with the one eviction measures against.
    let clip_count = crate::store::clips::count(&state.store)
        .unwrap_or(0)
        .min(u64::from(u32::MAX)) as u32;

    AppInfo {
        name: package.name.clone(),
        version: package.version.to_string(),
        build_label: build_label(),
        built_at: env!("DIBS_BUILT_AT").trim().to_string(),
        clip_count,
        log_path: tauri::Manager::try_state::<crate::diagnostics::LogFile>(&app)
            .map(|log| log.path.display().to_string())
            .unwrap_or_default(),
        // 0 on a failed read, like the count: the title row draws no size for 0.
        total_bytes: crate::store::clips::total_bytes(&state.store).unwrap_or(0),
    }
}

/// Show the log file in Finder, selected — the About panel's "Reveal log in Finder".
///
/// Takes no path: the webview names nothing, it asks for *the* log, and Rust reveals the one
/// file it is writing. Then hides the hub, for the reason `ActionResult::Close` exists — the
/// panel floats above Finder's window, and a reveal that opened behind it looked like nothing
/// happening (that was a reported bug, `platform/macos/bundles.rs`).
#[tauri::command]
pub fn reveal_log(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let log = tauri::Manager::try_state::<crate::diagnostics::LogFile>(&app)
        .ok_or_else(|| "Dibs is not writing a log file this session".to_string())?;
    log.reveal().map_err(|e| e.to_string())?;
    state.panels.hide(SurfaceId::Clipboard);
    Ok(())
}

/// Which build is running, when it is not the one the user last asked for: a handover whose
/// successor never started, or an older copy kept out (`instance.rs`). `None` on every ordinary
/// launch. Read again on every `surface:shown`, because both are set just before the hub is shown.
#[tauri::command]
pub fn instance_notice() -> Option<crate::instance::InstanceNotice> {
    crate::instance::notice()
}

/// The banner's Dismiss.
#[tauri::command]
pub fn dismiss_instance_notice() {
    crate::instance::dismiss_notice();
}

/// The older-copy banner's *Switch anyway*. No argument: the webview names no path to launch,
/// and Rust hands over to the one it recorded when the copy was opened. `Err` means nothing was
/// stopped and this build keeps running.
#[tauri::command]
pub fn switch_to_requested_build(app: AppHandle) -> Result<(), String> {
    crate::instance::switch_anyway(&app)
}

/// What a delete or a clear did, in the terms the toast needs to say how to undo it.
///
/// `AGENTS.md` §1.2: a destructive verb says how to undo it, and since a hidden clip is
/// erased at once while every other clip is held (`store::trash`), only the store knows
/// which sentence is true. A renderer that guessed from its own copy of the hidden flag
/// would be a second source of truth for the one fact a user acts on.
#[derive(Debug, Clone, Serialize, serde::Deserialize, ts_rs::TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct DeleteOutcome {
    /// Clips that left the list.
    pub removed: u32,
    /// Of those, how many ⌘Z can put back. The rest were hidden and are gone.
    pub recoverable: u32,
    /// How many days the recoverable ones are held — `clipboard.keepDeletedForDays` at
    /// the moment of the delete, so the toast cannot name a stale number.
    pub keep_days: u32,
}

impl DeleteOutcome {
    pub fn of(discarded: &crate::store::trash::Discarded, keep_days: u32) -> Self {
        let n = |v: usize| u32::try_from(v).unwrap_or(u32::MAX);
        Self {
            removed: n(discarded.removed()),
            recoverable: n(discarded.held.len()),
            keep_days,
        }
    }
}

/// Clear the history.
///
/// `keep_pinned` is not optional and has no default here on purpose. Since naming
/// a clip pins it, a pinned clip is usually a credential the user saved and
/// named — so "did you mean to destroy those too?" is a question the caller must
/// have already answered, not one this command should guess at.
///
/// The cleared clips go into the delete window as one batch, so one ⌘Z puts the
/// whole clear back (`undo_delete`); hidden clips are erased at once. The returned
/// outcome is what lets the toast say which.
///
/// `async`, like every command that changes the delete window: a Clear of a long history
/// takes seconds, and a synchronous command runs on the main thread
/// (`tests/architecture.rs::the_commands_that_change_the_delete_window_run_off_the_main_thread`).
#[tauri::command(async)]
pub fn clear_history(
    app: AppHandle,
    state: State<'_, AppState>,
    keep_pinned: bool,
) -> Result<DeleteOutcome, String> {
    // Read first: a hidden clip is erased at once, row and all, and one that synced before it was
    // hidden must go from the other Macs too. Only when sync would hear of it: a Clear on a Mac with
    // sync off, or alone in its Nest, reads nothing for it (upgrade #17).
    let hashes = if crate::sync::service::listening(&app) {
        crate::sync::service::live_hashes(&state.store)
    } else {
        Default::default()
    };
    let report = crate::store::clips::clear(&state.store, keep_pinned).map_err(|e| e.to_string())?;

    // One event, not one per clip: a list that has just lost 900 rows should
    // reload, not process 900 removals.
    events::emit(&app, DibsEvent::HISTORY_CLEARED, ());
    // A Clear is the user's delete, so the other Macs delete too — held and erased alike, queued a
    // page at a time. A delete of a clip the Nest never had tells it nothing (`sync::intake`).
    crate::sync::service::deleted(&app, report.removed_ids().filter_map(|id| hashes.get(id).cloned()).collect());

    tracing::info!(
        "history cleared: {} clips ({} held for undo), {} blobs, pinned {}",
        report.removed(),
        report.held.len(),
        report.erased.blobs_removed,
        if keep_pinned { "kept" } else { "removed" }
    );
    Ok(DeleteOutcome::of(
        &report,
        crate::store::trash::keep_days(&state.settings),
    ))
}

/// What one ⌘Z did: the clips it put back, and how many of their batch stayed deleted
/// because putting them back would go past the history's limits (`trash::fitting`).
#[derive(Debug, Clone, Serialize, serde::Deserialize, ts_rs::TS, PartialEq)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct UndoOutcome {
    /// As the list draws them, so the panel puts the rows back without a refetch — all of
    /// them when `restored_count` is at most a page (`trash::UNDO_PAGE`), and none when it is
    /// more: the panel reloads its first page then. Every clip of a 100,000-clip Clear was
    /// 54.6 MB of JSON.
    pub restored: Vec<Clip>,
    /// How many clips were put back.
    pub restored_count: u32,
    /// Still in the window, under the same stamp: the next ⌘Z tries them again, so raising
    /// a limit in Settings › Storage is what brings them back. Never silent — the toast says
    /// how many, because a restore the next copy undid was the failure this replaces.
    pub still_held: u32,
    /// `clipboard.keepDeletedForDays`, for the sentence about the ones still held.
    pub keep_days: u32,
    /// Live clips the history's limits evicted to make room for the restored ones — the
    /// ones it would have evicted had the user never deleted. Their rows are dropped by
    /// `clip:removed`; the count is for the toast, so the room is never made silently.
    pub evicted: u32,
    /// When the latest delete had nothing that fits and an earlier one came back instead,
    /// that delete's stamp, so the toast can say which (`trash::Restored::earlier`).
    pub earlier_delete_at: Option<String>,
}

/// Put back the most recent delete or clear — ⌘Z in the panel — as far as the history's
/// limits have room for it.
///
/// Empty `restored` and zero `still_held` when the window holds nothing, which the panel
/// reports rather than ignoring. Deliberately no event: the panel that asked is the list
/// that needs them, and a `clip:added` would make it reload the very list this exists to
/// leave alone.
#[tauri::command(async)]
pub fn undo_delete(app: AppHandle, state: State<'_, AppState>) -> Result<UndoOutcome, String> {
    let keep_days = crate::store::trash::keep_days(&state.settings);
    let policy = crate::store::clips::EvictionPolicy::from_settings(&state.settings);
    let undone = crate::store::trash::undo(
        &state.store,
        keep_days,
        &policy,
        std::time::SystemTime::now(),
    )
    .map_err(|e| e.to_string())?;
    tracing::info!(
        "undo: {} clips put back, {} left in the window by the history's limits, {} evicted to make room",
        undone.restored_count,
        undone.still_held,
        undone.evicted.len()
    );
    // The same event capture's eviction sends, so every list that holds one of these rows
    // drops it rather than drawing a clip that is gone.
    for id in &undone.evicted {
        events::emit_clip_removed(&app, id);
    }
    // Put back here is copied again, as far as the other Macs are concerned: a new life above the
    // tombstone the delete sent them, on the boards that kept it. Every clip put back, not only the
    // page the panel draws (upgrade #7).
    crate::sync::service::restored(&app, &state.store, &undone);
    Ok(UndoOutcome {
        restored_count: u32::try_from(undone.restored_count).unwrap_or(u32::MAX),
        still_held: u32::try_from(undone.still_held).unwrap_or(u32::MAX),
        evicted: u32::try_from(undone.evicted.len()).unwrap_or(u32::MAX),
        restored: undone.restored,
        keep_days,
        earlier_delete_at: undone.earlier,
    })
}

/// How many clips this launch erased to finish a quit's erase that was cut short — once, for the
/// panel's one notice; `None` after that and on every ordinary launch
/// (`store::trash::finish_pending_forget`).
#[tauri::command]
pub fn forget_notice(state: State<'_, AppState>) -> Option<u64> {
    crate::store::trash::take_forget_notice(&state.store)
}

/// How many clips this launch cleared to finish a Clear that was cut short — once, for the
/// panel's one notice; `None` after that and on every ordinary launch
/// (`store::trash::finish_pending_clear`).
#[tauri::command]
pub fn clear_notice(state: State<'_, AppState>) -> Option<u64> {
    crate::store::trash::take_clear_notice(&state.store)
}

/// Erase the whole history now — every clip, pinned and named ones included, everything in the
/// delete window, and Ask's kept conversations — the Clear sheet's "Erase everything now". Returns
/// how many clips went.
///
/// The one way to make a history *gone* at once, which a window of at least a day otherwise
/// rules out: a user handing over a laptop clears, and the next person must not be able to
/// press ⌘Z and read it. The sheet asks first and says it cannot be undone (`AGENTS.md` §1.2).
///
/// **Ask's conversations** (the owner's decision of 2026-11-05,
/// `conversations::ERASE_EVERYTHING_ERASES_CONVERSATIONS`) go in the order ⌘Y's delete takes one
/// (`delete_conversation`): every turn already begun is forgotten (`ai::kept`), every turn still
/// streaming is stopped, and then the erase deletes them, before its scrub — so a stopped turn's
/// `finished` cannot write its thread back. A turn begun after this is kept, as a new thread. The
/// panel is told with an event a Clear never sends, and drops the thread it holds.
#[tauri::command(async)]
pub fn erase_history(app: AppHandle, state: State<'_, AppState>) -> Result<u32, String> {
    let conversations = crate::store::conversations::ERASE_EVERYTHING_ERASES_CONVERSATIONS;
    if conversations {
        crate::ai::kept::forget_every_conversation();
        // The paste allowlist has its own lifetime. Clear it before cancellation so a sink already
        // finishing either records first and is cleared, or sees the new generation and cannot
        // restore an answer after the erase.
        crate::ai::answered::shared().forget_all();
        state.ai.cancel_all();
    }
    let report =
        crate::store::trash::forget_everything(&state.store).map_err(|e| e.to_string())?;
    // With sync on, "everything" is every Mac's copy too, and they are told who erased it
    // (`sync::local`'s `ErasedEverything`, decided 2026-10-28); off, or alone, this Mac's own sync
    // state forgets it all the same (`sync::service::erased`).
    crate::sync::service::erased(&app, crate::store::clips::now_iso8601());
    // The vault index is a copy of the user's notes in Dibs's folder; "everything" is it too.
    // (`forget_everything` deleted its files; this also keeps it erased until a Rebuild.)
    crate::vault::erase_index_now();
    // And the cities live answers fetched a forecast for, which is what was typed.
    {
        use tauri::Manager;
        if let Some(live) = app.try_state::<Arc<crate::answers::live::Service>>() {
            live.forget_forecasts();
        }
    }
    events::emit(&app, DibsEvent::HISTORY_CLEARED, ());
    // The Ask panel's, the field's answer card's and the shell's ⌘↵ card's word: the thread each
    // holds is of a conversation that is gone. Not `history:cleared`, which a Clear sends too.
    if conversations {
        events::emit(&app, DibsEvent::CONVERSATIONS_ERASED, ());
    }
    // "Everything" includes the commands run from the field (`shell::store`). Said, not logged,
    // when it fails: the user was told everything would go.
    {
        use tauri::Manager;
        if let Some(shell) = app.try_state::<Arc<crate::shell::Shell>>() {
            shell
                .erase()
                .map_err(|e| format!("Your clips were erased, but the shell history was not: {e}"))?;
            // Only successful shell erasure clears the live blocks. Plain Clear sends
            // `history:cleared` above but leaves commands.db and its on-screen rows intact.
            events::emit(&app, DibsEvent::SHELL_ERASED, ());
        }
    }
    tracing::info!(
        "history erased: {} clips, {} blobs",
        report.removed_ids.len(),
        report.blobs_removed
    );
    Ok(u32::try_from(report.removed_ids.len()).unwrap_or(u32::MAX))
}

/// Permanently erase the shell's saved commands and output without touching clipboard clips.
///
/// This is the way out when a damaged or newer-schema `commands.db` prevents a clip erase from
/// redacting derived output. The Clear sheet asks separately and names that there is no undo.
#[tauri::command(async)]
pub async fn reset_shell_history(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || crate::store::trash::reset_shell_history(&store))
        .await
        .map_err(|error| format!("The shell history reset did not finish: {error}"))?
        .map_err(|error| error.to_string())?;
    events::emit(&app, DibsEvent::SHELL_ERASED, ());
    tracing::info!("shell history reset on request from the Clear sheet");
    Ok(())
}

/// How much the delete window holds — what Settings › Storage and the panel's ⌘Z hint name.
#[derive(Debug, Clone, Copy, Serialize, serde::Deserialize, ts_rs::TS, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct DeletedItems {
    pub count: u32,
    /// The disk a delete has not given back yet. `number`, not `bigint`: a byte count a person
    /// reads is far inside 2^53, and the renderer formats it with arithmetic.
    #[ts(type = "number")]
    pub bytes: u64,
    /// `clipboard.keepDeletedForDays`.
    pub keep_days: u32,
    /// Deleted boards in the window — what ⌘Z in `@boards` reaches (final hunt 040 #5).
    pub boards: u32,
    /// Deleted snippets in the window, bodies and all — what ⌘Z in `;` reaches.
    pub snippets: u32,
}

impl DeletedItems {
    fn of(held: crate::store::trash::Held, keep_days: u32) -> Self {
        let n = |count: u64| u32::try_from(count).unwrap_or(u32::MAX);
        Self {
            count: n(held.count),
            bytes: held.bytes,
            keep_days,
            boards: n(held.boards),
            snippets: n(held.snippets),
        }
    }
}

/// What the delete window holds right now.
///
/// `async`: it reads the store under its lock, and the boards and snippets hooks ask it after each
/// of their deletes and ⌘Zs (final hunt 040 #5) — on the main thread it would wait out any long
/// write holding that lock, a Clear's chunks among them.
#[tauri::command(async)]
pub fn deleted_items(state: State<'_, AppState>) -> Result<DeletedItems, String> {
    let keep_days = crate::store::trash::keep_days(&state.settings);
    let cutoff = crate::store::trash::expiry_cutoff(std::time::SystemTime::now(), keep_days);
    let held = crate::store::trash::held(&state.store, &cutoff).map_err(|e| e.to_string())?;
    Ok(DeletedItems::of(held, keep_days))
}

/// Erase everything in the delete window now — Settings' "Erase deleted items now", which
/// asks first. Returns what was erased, measured in the same transaction's terms as
/// [`deleted_items`] so the confirmation can say exactly what went.
///
/// No event: the erased clips were already off every list.
#[tauri::command(async)]
pub fn erase_deleted_items(state: State<'_, AppState>) -> Result<DeletedItems, String> {
    let before = crate::store::trash::held(&state.store, "").map_err(|e| e.to_string())?;
    let erased = crate::store::trash::erase_window_counted(&state.store).map_err(|e| e.to_string())?;
    tracing::info!(
        "deleted items erased now: {} clips, {} blobs, {} boards, {} snippets",
        erased.clips.removed_ids.len(),
        erased.clips.blobs_removed,
        erased.boards,
        erased.snippets
    );
    let erased = crate::store::trash::Held {
        count: erased.clips.removed_ids.len() as u64,
        bytes: before.bytes,
        boards: erased.boards as u64,
        snippets: erased.snippets as u64,
    };
    Ok(DeletedItems::of(
        erased,
        crate::store::trash::keep_days(&state.settings),
    ))
}

/// Quit.
///
/// Dibs has no Dock icon (`ActivationPolicy::Accessory`), so before this the
/// only way out was the menu bar item — and a status item can be invisible under
/// a notch or behind a menu-bar manager. "I cannot quit this app" is a worse
/// first impression than any missing feature.
#[tauri::command]
pub fn quit_app(app: AppHandle) -> Result<(), String> {
    tracing::info!("quitting on request from a surface");
    quit_by_user(&app)
}

/// Quit because the user asked to — the tray's Quit, the footer's Quit and ⌘Q (the last two
/// arrive as [`quit_app`]). With `clipboard.clearHistoryOnQuit` on, the history is erased
/// first, the delete window included (`trash::forget_on_quit`).
///
/// **Only the user's quit doors call this. Never wire it to `RunEvent::Exit` or any other
/// exit hook:** Dibs also quits itself to hand over to another build, and the updater
/// restarts it, and neither is the user saying "forget my clipboard".
///
/// A failed erase does not quit: the setting promised the history would not outlive the app,
/// so the app stays, and the error goes back to the surface that asked, which shows it.
pub fn quit_by_user(app: &AppHandle) -> Result<(), String> {
    use tauri::Manager;
    // Before anything: an open sticky may hold typing it has not written. Each is asked to write it,
    // and this quit goes on — on the main thread, through here again — once they have answered;
    // one that cannot write keeps Dibs running and says why (`stickies::commands`, re-check #3).
    if crate::stickies::commands::hold_quit_for_stickies(app) {
        return Ok(());
    }
    // First, before the erase below can keep the main thread busy: a launch from now on waits for
    // this copy to be gone and then starts, rather than hand itself to a copy on its way out
    // (`instance`, "A running copy that does not answer"). Undone if the quit is refused.
    crate::instance::begin_quitting();
    // Not while handing over: a Quit pressed in the handover's stop-capture window would empty
    // the history the successor is about to open. The handover is already on its way out, and
    // this exits with it.
    let erase_on_quit = !crate::instance::is_handing_over();
    if let Some(state) = app.try_state::<AppState>().filter(|_| erase_on_quit) {
        // Capture first, and settled, not merely asked to stop: a copy recorded between
        // the erase and the exit would be the one clip that outlives "clear on quit". A
        // pause, not a stop, so a refused quit can resume capturing. The settle runs only
        // when the setting is on (`forget_on_quit` calls it), so an ordinary quit is not
        // made to wait.
        let poller = app.try_state::<crate::capture::PollerHandle>();
        let was_paused = poller.as_ref().is_some_and(|p| p.is_paused());
        let resume = || {
            if let (Some(poller), false) = (&poller, was_paused) {
                poller.resume();
            }
        };
        let settle = || {
            poller
                .as_ref()
                .is_none_or(|p| p.pause_and_settle(std::time::Duration::from_secs(2)))
        };
        match crate::store::trash::forget_on_quit(&state.store, &state.settings, settle) {
            Ok(crate::store::trash::QuitErase::Erased(report)) => tracing::info!(
                "clearHistoryOnQuit: erased {} clips and {} blobs before quitting",
                report.removed_ids.len(),
                report.blobs_removed
            ),
            Ok(crate::store::trash::QuitErase::Off) => {}
            Ok(crate::store::trash::QuitErase::CaptureStillRunning) => {
                tracing::warn!("clearHistoryOnQuit: capture did not settle within 2 s; not quitting");
                crate::store::trash::abandon_pending_forget(&state.store);
                resume();
                crate::instance::resume_answering_after_refused_quit();
                return Err("Dibs did not quit, because “Clear history when Dibs quits” is on \
                            and a clip was still being recorded — erasing now would leave it \
                            behind. Nothing was erased. Quit again in a moment."
                    .into());
            }
            Err(e) => {
                tracing::error!("clearHistoryOnQuit: could not erase the history: {e}");
                // Refused, so Dibs keeps running: the marker that would have the next launch
                // finish this erase must not outlive the refusal.
                crate::store::trash::abandon_pending_forget(&state.store);
                resume();
                crate::instance::resume_answering_after_refused_quit();
                return Err(format!(
                    "Dibs did not quit, because “Clear history when Dibs quits” is on and \
                     the history could not be erased: {e}"
                ));
            }
        }
    }
    app.exit(0);
    Ok(())
}

/// Hide a surface. Used by Escape and by click-away.
///
/// `Ask` is redirected to the hub, because Ask is no longer a window — it is ⌘3
/// inside the clipboard window. Its own ⎋ handler asks to hide `ask`, which used
/// to hide the ask panel and now hides a panel nobody can see, leaving the hub on
/// screen with a dismissed-looking Ask inside it.
///
/// Redirected here rather than fixed in the Ask surface deliberately: Ask is
/// self-contained and correct about its own intent — "dismiss me" — and it is this
/// layer that knows "me" is now a mode of something else. A surface that had to
/// know whether it was currently a window would be a surface that breaks the next
/// time that changes.
#[tauri::command]
pub fn hide_surface(state: State<'_, AppState>, surface: SurfaceId) {
    let target = match surface {
        SurfaceId::Ask => SurfaceId::Clipboard,
        other => other,
    };
    state.panels.hide(target);
}

/// Applications for the hub's Apps mode.
///
/// Separate from `list_actions` because the two answer different questions. The
/// ⌘K palette asks "what can I do to this clip", and its source deliberately
/// offers nothing for an empty filter so that `→` shows six verbs rather than six
/// hundred applications. Apps mode asks "what can I launch", where an empty filter
/// is the *first* thing it shows — and routing it through the palette's rule left
/// ⌘3 blank on arrival, which reads as broken rather than as empty.
///
/// Frecency-ordered, so the applications you actually open are at the top before
/// you type anything.
///
/// `limit` bounds **one payload** and nothing else. The default of 50 is a floor for
/// a caller that did not think about it; the surface sends an explicit bound well
/// above any real machine (`launcherIpc::BROWSE_LIMIT`) and *discloses* it when the
/// reply arrives at exactly that length, because the report this command exists to
/// answer asked for all of them. A list that quietly stopped at 50 would be the same
/// defect as the blank one, wearing a different hat.
///
/// Note the asymmetry, because it is deliberate and it is a trap for the next
/// caller: the empty branch is bounded only by `limit`, while the typed branch goes
/// through `rank_all` and is therefore *also* bounded by
/// `ranking::MAX_DISCOVERED_ROWS`, which is 12. So an empty filter can answer with
/// 140 rows and `"a"` can answer with 12 — a list that visibly shrinks below the
/// number of matches. Nothing in the app reaches that today: Apps mode browses once
/// and narrows in the webview (`launcherIpc::filterApps`), so the typed branch has no
/// production caller. It is kept because the command's signature promises it, and the
/// cap is right for the surface `rank_all` was written for — but a caller that wants
/// Rust's fuzzy ranking over *all* applications needs a ranking path that does not
/// apply a cap built to stop discovered rows displacing registry verbs, and this
/// command returns no verbs at all.
#[tauri::command]
pub fn list_apps(
    state: State<'_, AppState>,
    filter: Option<String>,
    limit: Option<u32>,
) -> Vec<crate::actions::ranking::RankedAction> {
    // A thin wrapper over `apps_to_list`, and that split is the whole reason the
    // behaviour below has tests: `State` cannot be constructed outside a running Tauri
    // app, so anything written inside this signature is unreachable from `cargo test`.
    // The staleness refresh lived here and could be deleted with all five gates still
    // green — found by mutation, which is the only way an absence of coverage shows up.
    apps_to_list(
        &state.apps,
        state.frecency.as_ref(),
        &filter.unwrap_or_default(),
        limit,
        std::time::SystemTime::now(),
    )
}

/// `list_apps` with its arguments passed in, so it can be called from a test.
pub(crate) fn apps_to_list(
    apps: &Arc<crate::actions::apps::AppCatalog>,
    frecency: &dyn crate::actions::frecency::FrecencyStore,
    filter: &str,
    limit: Option<u32>,
    now: std::time::SystemTime,
) -> Vec<crate::actions::ranking::RankedAction> {
    let limit = limit.unwrap_or(50).max(1) as usize;

    // The browse is one call per mode entry — the same cadence `list_actions`'
    // catalogue fetch has, and the same argument applies, now with more force. This is
    // the only place the application list is read in bulk, so it is the right place to
    // notice that it is stale and the wrong place to wait for a fresh one: a user who
    // installs something while Dibs is running and opens the Launcher would
    // otherwise see the launch-time snapshot for as long as the process lives. The
    // walk goes to its own thread; this call answers from whatever is already there
    // and the next entry picks up the new set.
    //
    // `refresh_if_stale` rather than `is_stale` plus a `spawn` here, because two of its
    // three refusals are ones this call site kept getting wrong: a disabled launcher is
    // stale permanently, and "stale" stays true for the whole duration of the walk that
    // is about to clear it — so the Launcher's cold-open retries each spawned their own
    // walk of several hundred `read_dir` calls.
    apps.refresh_if_stale(now);

    // A typed filter goes through the real ranking, so fuzzy matching, affinity and
    // frecency all apply exactly as they do in the palette. Only the empty case is
    // special, and only because "show me everything" has no fuzzy score to sort by.
    let ranked = if filter.trim().is_empty() {
        crate::actions::ranking::unfiltered_descriptors(
            &apps.browse(),
            crate::actions::ranking::CandidateSource::Discovered,
            frecency,
            now,
        )
    } else {
        let ctx = crate::actions::ActionContext::global();
        crate::actions::ranking::rank_descriptors_all(
            &crate::actions::Registry::new(),
            apps.as_ref(),
            &ctx,
            filter,
            frecency,
            now,
        )
    };

    ranked.into_iter().take(limit).collect()
}

/// One application's own icon, as a `data:image/png;base64,…` URL, or `null`.
///
/// "the applications in the list of launcher items should show their icons". A separate
/// command rather than a field on `RankedAction`, and that is the whole design: the
/// launcher is a full IPC round trip per keystroke, so an icon inlined into the list would
/// be re-serialised on every key for up to twelve rows. The row paints with its glyph
/// immediately and asks for the picture afterwards — the same split `get_clip_image` makes
/// against a clip's thumbnail.
///
/// **An id, never a path.** `appicon::for_app` resolves through `AppCatalog::noun`, which
/// is the one route from an id to a path and therefore the boundary that keeps this from
/// becoming an arbitrary-file read primitive for the webview. `null` is an ordinary answer
/// (no readable icon); an unknown id is an error, because those are different things.
///
/// `async` so Tauri takes it off the main thread, and `spawn_blocking` for the extraction
/// itself: the first rasterisation of a bundle is 13–50 ms of AppKit, which has no
/// business on the thread that answers the next keystroke. A cache hit never gets that
/// far — it is a hash lookup, answered inline.
#[tauri::command]
pub async fn get_app_icon(
    state: State<'_, AppState>,
    id: String,
) -> Result<Option<String>, String> {
    let noun = state
        .apps
        .noun(&id)
        .ok_or_else(|| format!("no application with id '{id}'"))?;

    if let Some(known) = state.icons.cached(&noun.path) {
        return Ok(known.map(|url| url.to_string()));
    }

    let icons = state.icons.clone();
    tokio::task::spawn_blocking(move || icons.data_url(&noun.path))
        .await
        .map_err(|e| e.to_string())
        .map(|url| url.map(|u| u.to_string()))
}

/// The applications installed where the launcher looks, by name, with their bundle ids: what
/// Settings offers for `clipboard.ignoredApps` and `sync.excludeApps`, which store the ids.
///
/// Read when Settings asks (`actions::apps::installed_apps`), whether or not the launcher is on —
/// listing a bundle is not launching it — and off the main thread: it walks the search paths and
/// reads each bundle's `Info.plist`. Each `id` is the launcher's for that bundle, so a row's icon is
/// `get_app_icon`'s, the same boundary as the launcher's rows.
#[tauri::command]
pub async fn list_installed_apps(state: State<'_, AppState>) -> Result<Vec<crate::actions::apps::InstalledApp>, String> {
    let roots = state.apps.search_paths();
    tokio::task::spawn_blocking(move || crate::actions::apps::installed_apps(&roots))
        .await
        .map_err(|e| e.to_string())
}

// ─── The bridges between surfaces ─────────────────────────────────────────────
//
// These commands were all being called by the front end and none of them existed. They are
// also, between them, most of what made Ask and Clipboard feel like two unrelated apps: without
// a selection read there is no context chip — `ask_selection` now, which replaced
// `get_selected_text` and its ungated read (0.3.0) — and without `push_clip` an answer cannot
// become a clip.

pub(crate) fn announce_new_clip(app: &AppHandle, store: &Store, outcome: crate::capture::CaptureOutcome) {
    use tauri::Manager as _;
    match outcome {
        crate::capture::CaptureOutcome::Inserted { clip, evicted, trim_notice } => {
            if let Some(index) = app.try_state::<Arc<crate::boards::index::BoardIndex>>() {
                index.after_copy(store, &clip);
            }
            crate::ipc::events::emit_clip_added(app, &clip);
            crate::sync::service::tell_capture(app, &clip.id);
            if !evicted.is_empty() {
                crate::sync::service::evicted(app, &evicted);
            }
            for gone in evicted {
                crate::ipc::events::emit_clip_removed(app, &gone);
            }
            if let Some(notice) = trim_notice {
                crate::ipc::events::emit_history_trimmed(app, notice);
            }
        }
        crate::capture::CaptureOutcome::Deduped { clip } => {
            crate::ipc::events::emit_clip_updated(app, &clip);
            crate::sync::service::tell_capture(app, &clip.id);
        }
        crate::capture::CaptureOutcome::Refused { .. } => {
            unreachable!("record_new_clip turns a refusal into a visible error")
        }
    }
}

/// The independent clipboard/history result returned to every surface that asks for both.
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CopyOutcome {
    pub copied: bool,
    pub kept: bool,
    pub message: String,
}

impl CopyOutcome {
    fn copied_and_kept() -> Self {
        Self {
            copied: true,
            kept: true,
            message: "Copied and kept in your history.".into(),
        }
    }

    fn copied_not_kept(reason: crate::self_write::HistoryRefusal) -> Self {
        Self {
            copied: true,
            kept: false,
            message: reason.copied_message().into(),
        }
    }

    fn kept_not_copied(error: &str) -> Self {
        Self {
            copied: false,
            kept: true,
            message: format!("Kept in your history, but not copied — {error}"),
        }
    }

    fn neither(reason: &str) -> Self {
        Self {
            copied: false,
            kept: false,
            message: format!("Neither copied nor kept — {reason}"),
        }
    }
}

/// "Copy text from image" adds the Vision line count to the same four-way outcome. `None` means
/// Vision found no text, so no copy or history operation was attempted.
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ImageCopyOutcome {
    pub lines: usize,
    pub outcome: Option<CopyOutcome>,
}

fn image_copy_outcome(
    copied: crate::recall::image_text::CopyResult,
) -> (ImageCopyOutcome, Option<crate::capture::CaptureOutcome>) {
    let crate::recall::image_text::CopyResult {
        lines,
        recorded,
        history_refusal,
        copy_error,
    } = copied;
    let copy = copy_error.map_or(Ok(()), Err);
    let (outcome, recorded) = match (recorded, history_refusal) {
        (Some(recorded), None) => finish_copy(
            crate::self_write::NewClipRecord::Kept(Box::new(recorded)),
            copy,
        ),
        (None, Some(reason)) => finish_copy(
            crate::self_write::NewClipRecord::NotKept(reason),
            copy,
        ),
        _ => (
            CopyOutcome::neither("Dibs could not determine the image text's history outcome"),
            None,
        ),
    };
    (
        ImageCopyOutcome {
            lines,
            outcome: Some(outcome),
        },
        recorded,
    )
}

fn finish_copy(
    history: crate::self_write::NewClipRecord,
    copy: Result<(), String>,
) -> (CopyOutcome, Option<crate::capture::CaptureOutcome>) {
    match (history, copy) {
        (crate::self_write::NewClipRecord::Kept(recorded), Ok(())) => {
            (CopyOutcome::copied_and_kept(), Some(*recorded))
        }
        (crate::self_write::NewClipRecord::Kept(_), Err(error))
            if crate::self_write::erase_started(&error) =>
        {
            (CopyOutcome::neither(&error), None)
        }
        (crate::self_write::NewClipRecord::Kept(recorded), Err(error)) => {
            (CopyOutcome::kept_not_copied(&error), Some(*recorded))
        }
        (crate::self_write::NewClipRecord::NotKept(reason), Ok(())) => {
            (CopyOutcome::copied_not_kept(reason), None)
        }
        (crate::self_write::NewClipRecord::NotKept(reason), Err(error)) => (
            CopyOutcome::neither(&format!(
                "{}; the clipboard write failed: {error}",
                reason.reason()
            )),
            None,
        ),
    }
}

fn push_clip_on(
    store: &Store,
    clipboard: &dyn crate::platform::Clipboard,
    focused_app: &dyn crate::platform::FocusedApp,
    settings: &Settings,
    folder: &std::path::Path,
    flavors: &[(String, Vec<u8>)],
    provenance: crate::self_write::WriteProvenance,
) -> (CopyOutcome, Option<crate::capture::CaptureOutcome>) {
    let history = match crate::self_write::record_new_clip(
        store,
        focused_app,
        settings,
        folder,
        flavors,
        provenance.clone(),
    ) {
        Ok(history) => history,
        Err(error) => return (CopyOutcome::neither(&error), None),
    };
    let copy = crate::self_write::write(store, clipboard, flavors, provenance);
    finish_copy(history.verified_after_clipboard_write(store), copy)
}

/// Put text in history and on the clipboard.
/// The row and all of its ancestry metadata commit before the suppress-only copy. A non-secrecy
/// history rule refuses only the row; the copy still happens. The returned value names both
/// independent outcomes, so a row event cannot make the surface report success before the
/// clipboard half finishes.
///
/// `async` so Tauri moves the command off the main thread, with the insert and eviction explicitly
/// in the blocking pool. A multi-megabyte field answer must not freeze the next key or repaint.
#[tauri::command]
pub async fn push_clip(
    app: AppHandle,
    state: State<'_, AppState>,
    text: String,
) -> Result<CopyOutcome, String> {
    if text.is_empty() {
        return Err("nothing to push".into());
    }
    let provenance = crate::sync::derived::shared()
        .provenance_of_answer(&|turn| crate::ai::answered::shared().check(turn, &text).is_ok());
    let write_provenance =
        crate::self_write::WriteProvenance::from_parts(provenance.sources, provenance.unknown);
    let folder = crate::shortcuts::deliver::history_folder(crate::data_dir::current(&app))?;
    let flavors = vec![(crate::capture::classify::UTI_TEXT.to_owned(), text.into_bytes())];
    let (store, flavors, write_provenance) = (state.store.clone(), flavors, write_provenance);
    let clipboard = state.clipboard.clone();
    let focused_app = state.focused_app.clone();
    let settings = state.settings.clone();
    let (outcome, recorded) = tokio::task::spawn_blocking(move || {
        push_clip_on(
            &store,
            clipboard.as_ref(),
            focused_app.as_ref(),
            &settings,
            &folder,
            &flavors,
            write_provenance,
        )
    })
    .await
    .map_err(|error| error.to_string())?;
    if let Some(recorded) = recorded {
        announce_new_clip(&app, &state.store, recorded);
    }
    Ok(outcome)
}

/// "Copy text from image" (`recall::image_text`): the text in image `clip_id`, read here by id —
/// by Vision now, as written — put on the clipboard as a new clip made from the image
/// (`image_text::copy`, which notes it so the clip inherits the image's sync exclusion). The lines
/// copied; `0` when the picture has no text, and nothing was copied. Refused, with a sentence, for a
/// hidden image, one too large, and where there is no Vision.
///
/// On a blocking thread, whole: Vision can take a second on a large screenshot.
#[tauri::command]
pub async fn copy_image_text(
    app: AppHandle,
    webview: tauri::Webview,
    clip_id: String,
) -> Result<ImageCopyOutcome, String> {
    require_panel(webview.label())?;
    tauri::async_runtime::spawn_blocking(move || {
        answered("copy_image_text", || {
            use tauri::Manager as _;
            let state = app.try_state::<AppState>().ok_or("Dibs is still starting. Try again in a moment.")?;
            let Some(text) = crate::recall::image_text::read_for(&app, &state.store, &clip_id)? else {
                return Ok(ImageCopyOutcome {
                    lines: 0,
                    outcome: None,
                });
            };
            let folder = crate::shortcuts::deliver::history_folder(crate::data_dir::current(&app))?;
            let copied = crate::recall::image_text::copy(
                &state.store,
                state.clipboard.as_ref(),
                state.focused_app.as_ref(),
                &state.settings,
                &folder,
                &clip_id,
                &text,
            )?;
            let (outcome, recorded) = image_copy_outcome(copied);
            if let Some(recorded) = recorded {
                announce_new_clip(&app, &state.store, recorded);
            }
            Ok(outcome)
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Put text on the clipboard as Dibs's own write, *without* recording it.
///
/// The opposite policy from `push_clip`, and the difference is the user's intent:
/// "copy this" is Dibs acting on their behalf, so recording it would inflate the
/// clip's copy count and float it up the last-copied sort. "Push this into my
/// history" is the request to record.
#[tauri::command]
pub fn copy_text(
    state: State<'_, AppState>,
    text: String,
    turn_id: Option<String>,
) -> Result<(), String> {
    let provenance = match turn_id {
        Some(turn) => {
            crate::ai::answered::shared().check(&turn, &text)?;
            let source = crate::sync::derived::shared().provenance_of_answer(&|id| id == turn);
            crate::self_write::WriteProvenance::from_parts(source.sources, source.unknown)
        }
        None => crate::self_write::WriteProvenance::default(),
    };
    crate::self_write::write_on_main_thread(
        &state.store,
        state.clipboard.as_ref(),
        &[(crate::capture::classify::UTI_TEXT.to_owned(), text.into_bytes())],
        provenance,
    )
    .map_err(|e| e.to_string())
}

/// Open a link in the user's browser.
///
/// The scheme allowlist is the security control, not a formality. This command is
/// reachable from model output rendered in a webview, so without it a prompt
/// injection could hand `file:///…` or a custom scheme registered by some other
/// installed app to Launch Services. `http`, `https` and `mailto` are the three a
/// link in an answer can legitimately be.
#[tauri::command]
pub fn open_url(url: String) -> Result<(), String> {
    let allowed = ["http://", "https://", "mailto:"];
    if !allowed.iter().any(|prefix| url.starts_with(prefix)) {
        return Err("only http, https and mailto links can be opened".into());
    }

    std::process::Command::new("/usr/bin/open")
        .arg("--")
        .arg(&url)
        .spawn()
        .map(|_| ())
        // The URL is not quoted back: it came from a webview and may be long or
        // hostile, and the user already knows which link they clicked.
        .map_err(|e| format!("could not open the link: {e}"))
}

/// Recent Ask conversations, newest first — what ⌘Y lists, and All's chat rows.
///
/// `questions_only` is All's: it searches on every keystroke, so it reads titles and questions and
/// leaves the answers to ⌘Y (`conversations::Within`). `async`, off the main thread, because the
/// search is a `LIKE` over the archive on the store's one lock.
#[tauri::command(async)]
pub fn list_conversations(
    state: State<'_, AppState>,
    query: Option<String>,
    limit: Option<u32>,
    questions_only: Option<bool>,
) -> Result<Vec<crate::store::conversations::ConversationSummary>, String> {
    use crate::store::conversations::Within;
    let within = if questions_only == Some(true) { Within::Questions } else { Within::Everything };
    crate::store::conversations::list_summaries(&state.store, query.as_deref().unwrap_or(""), limit.unwrap_or(50), within)
        .map_err(|e| e.to_string())
}

/// One stored Ask message as the webview resumes it: visible content plus the vault gate's
/// durable outcomes. They are display-only and cannot be sent back as note references.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AskStoredMessage {
    pub id: String,
    pub conversation_id: String,
    pub role: crate::ai::provider::Role,
    pub content: String,
    pub created_at: String,
    pub usage: Option<crate::ai::provider::Usage>,
    pub vault_outcomes: Vec<crate::vault::ask::VaultOutcome>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AskLoadedConversation {
    pub conversation: crate::store::conversations::Conversation,
    pub messages: Vec<AskStoredMessage>,
}

/// One conversation with its messages, for resuming a thread. Off the main thread: a long thread
/// is a long read.
#[tauri::command(async)]
pub fn get_conversation(
    state: State<'_, AppState>,
    id: String,
) -> Result<Option<AskLoadedConversation>, String> {
    let loaded = crate::store::conversations::load(&state.store, &id).map_err(|e| e.to_string())?;
    Ok(loaded.map(|loaded| AskLoadedConversation {
        conversation: loaded.conversation,
        messages: loaded
            .messages
            .into_iter()
            .map(|message| {
                let (content, vault_outcomes) = crate::vault::ask::decode_kept(&message.content);
                AskStoredMessage {
                    id: message.id,
                    conversation_id: message.conversation_id,
                    role: message.role,
                    content,
                    created_at: message.created_at,
                    usage: message.usage,
                    vault_outcomes,
                }
            })
            .collect(),
    }))
}

/// Delete a kept conversation and its messages, for good — ⌘Y's delete, after it has asked.
/// `true` if there was one.
///
/// Forgotten first (`ai::kept::forget`), then its turn stopped, then deleted: the open thread may
/// still be streaming, and the stopped turn ends with a `finished` that would otherwise write the
/// thread straight back.
#[tauri::command(async)]
pub fn delete_conversation(state: State<'_, AppState>, id: String) -> Result<bool, String> {
    crate::ai::kept::forget(&id);
    state.ai.cancel(&id);
    crate::store::conversations::delete(&state.store, &id).map_err(|e| e.to_string())
}

/// How many kept Ask conversations cite a clip — asked by the hub just before it hides one, so
/// its toast can say what hiding took out of them (`conversations::redact_clip_on`, which runs in
/// `set_clip_secret`'s own transaction). Off the main thread: it reads the archive.
#[tauri::command(async)]
pub fn conversations_citing_clip(state: State<'_, AppState>, clip_id: String) -> Result<u32, String> {
    crate::store::conversations::citing_clip(&state.store, &clip_id).map_err(|e| e.to_string())
}

/// The user's saved prompts, for the Ask surface's keyword expansion. Off AppKit's thread because
/// a long hide can hold the one history connection while it redacts saved conversations.
#[tauri::command(async)]
pub fn list_saved_prompts(
    state: State<'_, AppState>,
) -> Result<Vec<crate::store::conversations::SavedPrompt>, String> {
    crate::store::conversations::list_prompts(&state.store).map_err(|e| e.to_string())
}

// ─── QuickNotes ──────────────────────────────────────────────────────────────
//
// Six commands over `store::notes`, deliberately shaped like the clip commands
// rather than like a document API: list returns previews, and the body is fetched
// by id only when an editor opens. The alternative — one `notes` command returning
// every body — would send the user's entire written corpus on every keystroke of
// the shared search field.

/// Notes for the ⌘4 list, pinned first then most recently edited.
///
/// Off AppKit's thread because a long hide can hold the one history connection while it redacts
/// saved conversations.
///
/// `query` is matched by Rust (FTS5 over title and body) rather than in the
/// webview, unlike clips: a clip's searchable text is already in the row the UI
/// holds, and a note's body is not.
#[tauri::command(async)]
pub fn list_notes(
    state: State<'_, AppState>,
    query: Option<String>,
    limit: Option<u32>,
) -> Result<Vec<crate::store::notes::NoteSummary>, String> {
    answered("list_notes", || {
        crate::store::notes::list(
            &state.store,
            query.as_deref().unwrap_or(""),
            limit.unwrap_or(200),
        )
        .map_err(|e| e.to_string())
    })
}

/// One note with its full body — what opening the editor costs. Off AppKit's thread because it
/// waits for the same history connection as a long hide.
#[tauri::command(async)]
pub fn get_note(
    state: State<'_, AppState>,
    id: String,
) -> Result<Option<crate::store::notes::Note>, String> {
    answered("get_note", || {
        crate::store::notes::get(&state.store, &id).map_err(|e| e.to_string())
    })
}

/// Start a note. Empty, because QuickNotes is "press the key and type". Off AppKit's thread
/// because creating the row waits for the same history connection as a long hide.
#[tauri::command(async)]
pub fn create_note(state: State<'_, AppState>) -> Result<crate::store::notes::Note, String> {
    answered("create_note", || {
        crate::store::notes::create(&state.store).map_err(|e| e.to_string())
    })
}

/// Save a note's title and body — a compare-and-set when the editor says which copy it started
/// from (`base`, that copy's `updated_at`; `store::notes::update_if_unchanged`).
///
/// `Gone` when the id is gone, which the editor treats as "it was deleted elsewhere" rather than
/// as an error, and `Changed` when someone else wrote the note after `base` — the main notes
/// view, a sticky, Ask, another Mac — with the note as it is now, and nothing written. Both are
/// races, not failures: an `Err` would make one look like a failed write and invite the UI to
/// retry it, and a retry from the same copy would be refused again. Without a `base` the write is
/// unguarded, the last writer's (`store::notes::update`).
#[tauri::command(async)]
pub fn update_note(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    title: String,
    body: String,
    base: Option<String>,
) -> Result<crate::store::notes::Saved, String> {
    answered("update_note", || {
        use crate::store::notes::{self, Saved};
        let saved = match base.as_deref() {
            Some(base) => notes::update_if_unchanged(&state.store, &id, &title, &body, base),
            None => notes::update(&state.store, &id, &title, &body)
                .map(|note| note.map_or(Saved::Gone, |note| Saved::Written { note })),
        }
        .map_err(|e| e.to_string())?;
        if let Saved::Written { note } = &saved {
            crate::sync::service::tell(&app, || Some(crate::sync::service::note_saved(note)));
        }
        Ok(saved)
    })
}

/// Delete a note. `false` when it was already gone. A sticky of it closes with it
/// (`stickies::commands::note_deleted`).
#[tauri::command(async)]
pub fn delete_note(app: AppHandle, state: State<'_, AppState>, id: String) -> Result<bool, String> {
    answered("delete_note", || {
        let deleted = crate::store::notes::delete(&state.store, &id).map_err(|e| e.to_string())?;
        if deleted {
            crate::sync::service::tell(&app, || Some(crate::sync::local::LocalChange::NoteRemoved { id: id.clone() }));
        }
        crate::stickies::commands::note_deleted(&app, &id);
        Ok(deleted)
    })
}

/// Pin or unpin a note — ordering only. Notes are never evicted.
#[tauri::command(async)]
pub fn set_note_pinned(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    pinned: bool,
) -> Result<Option<crate::store::notes::Note>, String> {
    answered("set_note_pinned", || {
        let note = crate::store::notes::set_pinned(&state.store, &id, pinned).map_err(|e| e.to_string())?;
        if let Some(note) = &note {
            crate::sync::service::tell(&app, || Some(crate::sync::service::note_saved(note)));
        }
        Ok(note)
    })
}

// ─── Ask / BYOK AI ───────────────────────────────────────────────────────────

/// One message on the way to a provider.
///
/// The thread is assembled by the caller rather than read from the store here,
/// because the Ask surface already owns the visible conversation. That keeps this
/// command honest about what it does: it sends exactly the turn it was handed. What
/// is kept for ⌘Y is the newest question alone (`kept_question`, `ai::kept`), never
/// the thread again.
#[derive(Debug, serde::Deserialize)]
pub struct AskMessage {
    pub role: String,
    pub content: String,
    /// Explicit vault note identities for this question. `ask_turn` accepts them only from the
    /// newest user message, so earlier turns cannot be reread by a follow-up.
    #[serde(default)]
    pub vault: Vec<crate::vault::ask::VaultRef>,
    /// Unicode-scalar insertion offsets in `content`, parallel to `vault`. Missing positions keep
    /// the old append behavior, so an older webview cannot put a note somewhere unintended.
    #[serde(default, rename = "vaultOffsets")]
    pub vault_offsets: Vec<usize>,
}

/// The question a turn keeps (`ai::kept`): the thread's last user message.
///
/// Ordinary attachments are already in `content`. Vault identities are not encoded here: the
/// provider gate records its sent/not-sent outcome in the turn's shared ledger, and `Keeping`
/// appends that result only when the turn ends.
fn kept_question(messages: &[AskMessage]) -> Option<String> {
    messages.iter().rev().find(|m| m.role == "user").map(|m| m.content.clone())
}

/// Store an API key for a provider.
///
/// Nothing in this file can read a key back. `AiService` exposes `set`, `has` and
/// `delete` and no accessor for the material, and `ApiKey` has no `Serialize`, so
/// a command that tried to return one would not compile. That is the invariant
/// (AGENTS.md rule 6) made structural rather than remembered.
///
/// Announces `ai:providers-changed` once the Keychain has the key, and only then: Settings
/// › Ask and the Ask tab share a window, and a refused write that was announced anyway
/// would send both to re-read a catalogue in which nothing changed.
#[tauri::command]
pub fn set_ai_key(
    app: AppHandle,
    state: State<'_, AppState>,
    provider: String,
    key: String,
) -> Result<(), String> {
    let id = crate::ai::ProviderId::from_str_opt(&provider)
        .ok_or_else(|| format!("unknown provider `{provider}`"))?;
    state.ai.set_key(id, key).map_err(|e| e.to_string())?;
    events::emit_ai_providers_changed(&app, id.as_str());
    Ok(())
}

/// Forget a provider's key, then announce `ai:providers-changed` — after the delete, for
/// [`set_ai_key`]'s reason.
#[tauri::command]
pub fn delete_ai_key(
    app: AppHandle,
    state: State<'_, AppState>,
    provider: String,
) -> Result<(), String> {
    let id = crate::ai::ProviderId::from_str_opt(&provider)
        .ok_or_else(|| format!("unknown provider `{provider}`"))?;
    state.ai.delete_key(id).map_err(|e| e.to_string())?;
    events::emit_ai_providers_changed(&app, id.as_str());
    Ok(())
}

/// Every provider, whether it is usable, and the models it currently offers.
///
/// `label` is emitted alongside the service's own `displayName` because the Ask
/// surface's `types.ts` reads `label`. Serving both spellings here is cheaper and
/// safer than renaming a field on either side: the picker keeps working whichever
/// one it reaches for, and neither module has to change to suit the other.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiModelDto {
    pub id: String,
    pub label: String,
    pub display_name: String,
    pub provider: String,
    pub local: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiProviderDto {
    #[serde(flatten)]
    pub status: crate::ai::service::ProviderStatus,
    pub models: Vec<AiModelDto>,
    pub error: Option<String>,
}

/// `for_settings` is Settings › Ask on screen, where Amazon Bedrock's row says whether its AWS
/// profile exists. Everyone else — the Ask tab at launch, ⌘M — leaves it out, and then `~/.aws`
/// is read only if Bedrock is the provider Ask uses (`ai::service::ListedFor`).
#[tauri::command]
pub async fn list_ai_providers(
    state: State<'_, AppState>,
    for_settings: Option<bool>,
) -> Result<Vec<AiProviderDto>, String> {
    let listed_for = if for_settings == Some(true) {
        crate::ai::service::ListedFor::Settings
    } else {
        crate::ai::service::ListedFor::Ask
    };
    Ok(state
        .ai
        .catalog_for(listed_for)
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|entry| AiProviderDto {
            status: entry.status,
            models: entry
                .models
                .into_iter()
                .map(|m| AiModelDto {
                    id: m.id,
                    label: m.display_name.clone(),
                    display_name: m.display_name,
                    provider: m.provider,
                    local: m.local,
                })
                .collect(),
            error: entry.error,
        })
        .collect())
}

/// Send a turn and stream the answer back as `ai:delta` / `ai:done` / `ai:error`.
///
/// Returns as soon as the request is in flight. `begin` fails **only** on
/// pre-flight problems — no key, an unknown model, a refused endpoint — and
/// leaves the event sink untouched when it does, so rejecting here cannot
/// double-report a failure the panel is also about to hear about.
///
/// `turn_id` is the caller's name for this turn, echoed on every event of it. A
/// conversation's turns share its id, and a stopped turn still sends `ai:done`, so
/// without it the panel could not tell the end of a turn it had stopped from the end
/// of the one it sent next.
// Each argument is a field of the command's wire shape, which Tauri matches by name; a struct
// would change what the webview sends for the sake of a count.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn ask_send(
    app: AppHandle,
    state: State<'_, AppState>,
    conversation_id: String,
    messages: Vec<AskMessage>,
    provider: Option<String>,
    model: Option<String>,
    system: Option<String>,
    turn_id: Option<String>,
) -> Result<(), String> {
    refuse_unless_ai_on(&state.settings)?;
    // The question-source set is kept for sync provenance. Provider authorization is deliberately
    // not performed here: the one send gate derives sources from the final payload after every
    // redaction and tool result has been applied.
    let asked_clips = asked_about_clips(&messages);
    // The clips this thread's questions handed over or attached (`asked_about_clips`), and those its
    // conversation began with (a verb's clip, before a follow-up): an answer kept as a clip inherits
    // their sync exclusion (`sync::derived`). Read from the thread as the panel holds it, before a
    // clip hidden since is taken out of what is sent (`resendable`): the answer then stays on this
    // Mac, as one made from the hidden clip would.
    // A thread with earlier questions this run never saw begin has sources it cannot name.
    let resumed = messages.iter().filter(|m| m.role == "user").count() > 1;
    if let Some(turn) = &turn_id {
        crate::sync::derived::shared().note_ask(&conversation_id, turn, &asked_clips, resumed);
    }
    let noting = (conversation_id.clone(), turn_id.clone());
    // The clips the question itself handed over ("Ask AI about this"): the answer's citation of them
    // is Rust's, since the provider is not shown their ids (`without_handed_clip_links`).
    let ForTheProvider { handed, attached, .. } = messages
        .iter()
        .rev()
        .find(|m| m.role == "user")
        .map(|m| without_handed_clip_links(&m.content))
        .unwrap_or_default();
    // SQLite is synchronous and the Tauri command executor also owns the hub's
    // input. Keep every follow-up store read in one blocking task; otherwise each
    // cited clip can pause the keyboard while its row and flavor metadata load.
    let store = state.store.clone();
    let PreparedAskSend { messages, handed, .. } = tokio::task::spawn_blocking(move || {
        prepare_ask_send(&store, messages, handed, attached)
    })
    .await
    .map_err(|e| e.to_string())??;
    // Every clip the thread as sent cites, so one hidden before the answer ends takes the kept turn
    // (`conversations::keep_turn`). Wider than the turn's sources above, on purpose: those decide
    // sync and the note tools, where an `@note` body's own citations would over-refuse; this
    // decides what a hide redacts, where taking too much loses less than keeping a hidden clip.
    // After `resendable`: an answer to a thread sent without the hidden clip did not see it, and is
    // kept, as a resumed thread's is (REREVIEW2 N9).
    let sent_clips = crate::sync::derived::cited_clips(messages.iter().map(|m| m.content.as_str()));
    // Read before `ask_turn` takes the messages, and only while the switch is on: a question asked
    // with history off is never held, so switching it back on cannot write it later.
    let question = crate::ai::keep_history(&state.settings).then(|| kept_question(&messages)).flatten();
    let mut turn = ask_turn(&state.ai, conversation_id, messages, provider, model, system)?
        .with_source_clips(handed.clone());
    // Per question, so switching `ai.tools` off changes the very next one. Each tool notes the
    // clips its look-ups hand to the model as the turn's sources (`NotingTool`).
    turn = turn.with_tools(noting_tools(
        ask_tools(&app, &state, noting.1.clone()),
        state.store.clone(),
        state.settings.clone(),
        noting.0,
        noting.1,
    ));
    let vault_outcomes = turn.vault_outcomes();
    // Recording each finished answer under its turn, which is what `paste_text` checks against.
    let sink = crate::ai::answered::Recording::new(crate::ai::service::TauriEventSink::new(app, turn_id.clone()), turn_id);
    let sink = CitingHanded::new(sink, state.store.clone(), handed.clone());
    // Kept for ⌘Y when the turn ends (`ai::kept`) — outermost, so a turn that could not be kept
    // says so on the answer before the panel hears it end. The write is in the turn's own task.
    let sink: Arc<dyn crate::ai::service::AiEventSink> = match question {
        Some(question) => Arc::new(crate::ai::kept::Keeping::new(
            sink,
            state.store.clone(),
            &turn.conversation_id,
            turn.provider.as_str(),
            &turn.model,
            question,
            sent_clips,
        )
        .with_vault_outcomes(vault_outcomes)),
        None => Arc::new(sink),
    };
    state.ai.begin(turn, sink).map(|_| ()).map_err(|e| e.to_string())
}

/// The clips a question handed over, shown on its answer as a card with a way back to each — the
/// answer's citation of them (the UI re-check, #25).
///
/// "Ask AI about this" sends the clip as the question's context, and the model used to see its link
/// and could cite it, which drew a chip in the answer. The provider is not shown Dibs's ids any
/// more (`without_handed_clip_links`), so it cannot; the card says instead what the model was given
/// from the user's own clips, as a search's card does, and it is drawn whatever the model writes.
/// Before the turn's first event, from the turn's own task — so it never blocks
/// the command executor, and never arrives after `ai:done`, which the panel would
/// no longer hear it for.
/// A clip gone or hidden since is not shown.
struct CitingHanded<S> {
    inner: S,
    store: Arc<Store>,
    handed: std::sync::Mutex<Option<Vec<String>>>,
}

impl<S> CitingHanded<S> {
    fn new(inner: S, store: Arc<Store>, handed: Vec<String>) -> Self {
        Self { inner, store, handed: std::sync::Mutex::new((!handed.is_empty()).then_some(handed)) }
    }
}

impl<S: crate::ai::service::AiEventSink> CitingHanded<S> {
    fn cite_once(&self, conversation_id: &str) {
        let handed = self.handed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        if let Some(card) = handed.and_then(|ids| handed_citation(&self.store, &ids)) {
            self.inner.tool(conversation_id, &card);
        }
    }
}

impl<S: crate::ai::service::AiEventSink> crate::ai::service::AiEventSink for CitingHanded<S> {
    fn delta(&self, conversation_id: &str, delta: &str) {
        self.cite_once(conversation_id);
        self.inner.delta(conversation_id, delta);
    }
    fn alive(&self, conversation_id: &str) {
        self.cite_once(conversation_id);
        self.inner.alive(conversation_id);
    }
    fn tool(&self, conversation_id: &str, card: &crate::ai::tools::ToolCard) {
        self.cite_once(conversation_id);
        self.inner.tool(conversation_id, card);
    }
    fn vault(&self, conversation_id: &str, outcomes: &[crate::vault::ask::VaultOutcome]) {
        self.cite_once(conversation_id);
        self.inner.vault(conversation_id, outcomes);
    }
    fn finished(&self, conversation_id: &str, outcome: crate::ai::service::TurnOutcome) {
        self.cite_once(conversation_id);
        self.inner.finished(conversation_id, outcome);
    }
}

/// The card [`CitingHanded`] shows: each handed clip as the list draws it, with its link.
fn handed_citation(store: &Store, handed: &[String]) -> Option<crate::ai::tools::ToolCard> {
    use crate::ai::tools::{retrieval, CardItem, Policy, ToolCard, ToolPhase};
    let items: Vec<CardItem> = handed
        .iter()
        .filter_map(|id| crate::store::clips::get(store, id).ok().flatten())
        // A clip hidden since it was handed over is not cited: the card would draw it on the answer,
        // with a way back (`tests/privacy.rs`'s census).
        .filter(|clip| {
            let cited_though_hidden = crate::store::clips::is_secret(clip);
            !cited_though_hidden
        })
        .map(|clip| {
            let hit = retrieval::clip_hit(&clip);
            CardItem { cite: Some(hit.cite), label: crate::ai::tools::one_line(&hit.title, 80), detail: hit.app }
        })
        .collect();
    let first = items.first()?;
    Some(ToolCard {
        call_id: "handed".into(),
        tool: HANDED_TOOL.into(),
        policy: Policy::Auto,
        phase: ToolPhase::Done,
        summary: if items.len() == 1 { format!("Asked about “{}”", first.label) } else { format!("Asked about {} clips", items.len()) },
        outcome: None,
        items,
        preview: None,
        approval_id: None,
        sent: None,
    })
}

/// The handed clip's card's `tool`: no tool the model can call, so no provider is told of it; the
/// panel draws it with the context chip's glyph (`ToolCards.tsx`).
const HANDED_TOOL: &str = "handed_clip";

/// A tool that notes, as the turn's sources, the clips its look-ups hand to the model — its result's
/// items' `dibs://clip/<id>` cites — so an answer kept as a clip inherits their sync exclusion
/// (`sync::derived`). A note tool refuses a turn made from what sync keeps here ([`note_refusal`]).
/// Everything else is the wrapped tool's.
struct NotingTool {
    inner: Arc<dyn crate::ai::tools::LocalTool>,
    store: Arc<Store>,
    settings: Arc<Settings>,
    conversation: String,
    turn: Option<String>,
}

/// The tools that write what a turn made into a note: Dibs's notes, which sync, and the vault,
/// a note the user may sync by other means (`ai::tools::builtin`).
const NOTE_WRITING_TOOLS: &[&str] = &["create_note", "append_note", "append_to_obsidian"];

/// Why a note tool refuses `turn`, if it does: made from anything sync keeps on this Mac, by the rule
/// a note made from one clip follows (`stickies::from_clip::kept_here` — a password manager's or a
/// marked clip, one made from a clip kept here, one from an app in `sync.excludeApps`; a copied
/// file's paths allowed), or hidden — or a turn whose sources cannot be told at all, which sync
/// also keeps here (`sync::derived`'s unknown provenance): a thread reopened after a relaunch, or
/// one the registry's bounds have let go of.
///
/// The sources are the clips the turn began with and those a look-up handed the model
/// (`NotingTool::run` notes its items' cites). A source that is gone or cannot be read is kept
/// here, as sync counts it, so a store error refuses rather than allows.
fn note_refusal(store: &Store, settings: &Settings, turn: &str) -> Option<&'static str> {
    let provenance = crate::sync::derived::shared().provenance_of_answer(&|t| t == turn);
    if provenance.unknown {
        return Some(UNKNOWN_TO_NOTE);
    }
    let excluded = crate::stickies::from_clip::excluded_apps(settings);
    for id in &provenance.sources {
        let Ok(Some(clip)) = crate::store::clips::get(store, id) else {
            return Some(UNCERTAIN_TO_NOTE);
        };
        if crate::store::clips::is_secret(&clip) || crate::stickies::from_clip::kept_here(&clip, &excluded).is_some() {
            return Some(UNCERTAIN_TO_NOTE);
        }
    }
    None
}

impl NotingTool {
    fn writes_a_note(&self) -> bool {
        NOTE_WRITING_TOOLS.contains(&self.inner.spec().name.as_str())
    }

    /// [`note_refusal`], off the executor — it reads the store. A read that cannot finish refuses,
    /// and so does a turn with no id: nothing was noted under it, so its sources cannot be told
    /// (fix round 4, the principle of round 3's ruling 1).
    async fn refused_as_kept_here(&self) -> Option<&'static str> {
        let Some(turn) = self.turn.clone() else { return Some(UNKNOWN_TO_NOTE) };
        let (store, settings) = (self.store.clone(), self.settings.clone());
        tokio::task::spawn_blocking(move || note_refusal(&store, &settings, &turn)).await.unwrap_or(Some(UNCERTAIN_TO_NOTE))
    }
}

#[async_trait::async_trait]
impl crate::ai::tools::LocalTool for NotingTool {
    fn spec(&self) -> crate::ai::tools::ToolSpec {
        self.inner.spec()
    }
    fn describe(&self, input: &serde_json::Value) -> String {
        self.inner.describe(input)
    }
    fn check(&self, input: &serde_json::Value) -> Option<String> {
        self.inner.check(input)
    }
    /// A note tool refuses here, before an approval card is drawn, in a turn made from anything sync
    /// keeps on this Mac (review I4): the note would carry its text to every other Mac.
    async fn preflight(&self, input: &serde_json::Value) -> Option<String> {
        if self.writes_a_note() {
            if let Some(why) = self.refused_as_kept_here().await {
                return Some(why.into());
            }
        }
        self.inner.preflight(input).await
    }
    async fn run(&self, input: &serde_json::Value) -> Result<crate::ai::tools::ToolOutput, String> {
        // Again at the write: the turn's sources can grow between the card and the approval.
        if self.writes_a_note() {
            if let Some(why) = self.refused_as_kept_here().await {
                return Err(why.into());
            }
        }
        let mut out = self.inner.run(input).await;
        if let (Ok(output), Some(turn)) = (&mut out, &self.turn) {
            // The clips it handed the model: its items' cites. Not every clip link in the text it
            // returned — a note or a vault file citing a clip hands over the note, not the clip, and
            // one evicted since would make every later note of the turn refuse (fix round 3).
            let found = crate::sync::derived::cited_clips(output.items.iter().filter_map(|item| item.cite.as_deref()));
            output.source_clips = found.clone();
            crate::sync::derived::shared().note_found(&self.conversation, turn, &found);
        } else if let Ok(output) = &mut out {
            // A turn with history off still needs provider-boundary provenance even though there is
            // no kept turn for `sync::derived` to annotate.
            output.source_clips = crate::sync::derived::cited_clips(
                output.items.iter().filter_map(|item| item.cite.as_deref()),
            );
        }
        out
    }
}

/// `registry` with every tool wrapped in a [`NotingTool`] for this turn.
fn noting_tools(
    registry: crate::ai::tools::Registry,
    store: Arc<Store>,
    settings: Arc<Settings>,
    conversation: String,
    turn: Option<String>,
) -> crate::ai::tools::Registry {
    registry.specs().into_iter().filter_map(|spec| registry.get(&spec.name)).fold(crate::ai::tools::Registry::new(), |out, inner| {
        out.with(Arc::new(NotingTool {
            inner,
            store: store.clone(),
            settings: settings.clone(),
            conversation: conversation.clone(),
            turn: turn.clone(),
        }))
    })
}

/// Why a clip whose secrecy is uncertain is not sent to an AI provider (review I4).
/// True of a clip made from one too (`derivedFromUncertain`, `derivedFromApps`), whose own app may
/// be Dibs's or none (fix round 3, ruling 4).
const UNCERTAIN_TO_AI: &str = "This clip came from a password manager or was marked private by its app, or was made from \
     such a clip, so it is never sent to an AI provider.";

/// Why a note tool refuses a turn made from something sync keeps here: a note syncs, and so may a
/// vault, and what it was made from must not.
const UNCERTAIN_TO_NOTE: &str = "This answer was made from something sync keeps on this Mac, and a note — in Dibs or in \
     your vault — can reach your other Macs, so none is made from it.";

/// Why a note tool refuses a turn whose sources cannot be told (`sync::derived`'s unknown provenance,
/// which sync keeps here). Not "reopened": the registry also lets go of a thread after
/// `CONVERSATIONS_KEPT` others, and of a turn after `TURNS_KEPT`. Not "ask again" either: a thread
/// stays unknown for every later turn, so only a new conversation can make a note (fix round 4).
const UNKNOWN_TO_NOTE: &str = "Dibs can no longer tell what this conversation was made from, and a note syncs. \
     Copy the answer instead, or ask in a new conversation.";

/// "Ask AI about this" handed these clips over: refused if any of them must never reach a provider.
/// The front end puts the clip's text in the question; this is Rust's own gate on it, as `@clip`'s
/// is on an attachment. A clip that is gone is the citation's business (`handed_citation`).
fn refuse_handed_clips(store: &Store, handed: &[String]) -> Result<(), String> {
    for id in handed {
        let Some(flags) = crate::store::clips::secrecy_flags(store, id).map_err(|e| e.to_string())? else { continue };
        // A hidden one too, which the hub refuses first: the webview wrote its text, so this is the
        // only gate of Rust's on it (fix round 3). Its own name, because the privacy census finds
        // this gate by this line (`HIDDEN_CLIP_READS`) and every gate's line must occur once.
        let handed_though_hidden = flags.hidden;
        if handed_though_hidden {
            return Err("Hidden clips are never sent to an AI provider.".into());
        }
        if flags.uncertain() {
            return Err(UNCERTAIN_TO_AI.into());
        }
    }
    Ok(())
}

/// The thread an open panel resends, as it may reach a provider: each earlier message a clip hidden
/// since took out of the kept archive goes as the sentence the archive keeps in its place
/// (`conversations::redaction`), so a follow-up sends what the same thread resumed from ⌘Y would.
/// The panel holds the thread in its memory, and hiding a clip scrubs only the archive: before
/// this, the next follow-up sent the hidden clip to the provider again (the 0.5.0 bug hunt's
/// release blocker; the privacy page says Ask sends "Never a hidden clip").
///
/// A clip whose secrecy is uncertain counts as hidden here — Ask never reads one, and no question
/// should have held one. One whose flags cannot be read counts too, as the archive counts it; one
/// gone for good cannot be hidden, and its text stays, as it does in the archive. The newest
/// question is the user's own and is not rewritten: what it hands over or attaches is refused
/// first (`refuse_handed_clips`).
fn resendable(store: &Store, mut messages: Vec<AskMessage>) -> Vec<AskMessage> {
    let newest = messages.iter().rposition(|m| m.role == "user").unwrap_or(messages.len());
    let earlier = &messages[..newest];
    let mut taken: Vec<String> = Vec::new();
    for id in crate::store::conversations::clips_cited(earlier.iter().map(|m| m.content.as_str())) {
        let take = match crate::store::clips::secrecy_flags(store, &id) {
            Err(_) => true,
            Ok(None) => false,
            Ok(Some(flags)) => {
                let resent_though_hidden = flags.hidden;
                resent_though_hidden || flags.uncertain()
            }
        };
        if take {
            taken.push(id);
        }
    }
    if taken.is_empty() {
        return messages;
    }
    let thread = earlier.iter().map(|m| (m.role == "user", m.content.as_str()));
    let redacted = crate::store::conversations::redaction(thread, |id| taken.iter().any(|t| t == id));
    for (message, with) in messages.iter_mut().zip(redacted) {
        if let Some(with) = with {
            message.content = with.to_owned();
            message.vault.clear();
        }
    }
    messages
}

struct PreparedAskSend {
    messages: Vec<AskMessage>,
    handed: Vec<String>,
}

/// Every store read needed before an Ask follow-up can begin.
///
/// This runs as one blocking task because the store has one synchronous SQLite
/// connection. Splitting these checks across the async command would put each
/// cited clip's read back onto the command executor between awaits.
fn prepare_ask_send(
    store: &Store,
    messages: Vec<AskMessage>,
    handed: Vec<String>,
    attached: Vec<String>,
) -> Result<PreparedAskSend, String> {
    refuse_handed_clips(store, &handed)?;
    refuse_handed_clips(store, &attached)?;
    Ok(PreparedAskSend {
        messages: resendable(store, messages),
        handed,
    })
}

/// `ask_send`'s first line, read from the settings themselves.
///
/// Defence in depth: `AiService::resolve` refuses with Ask AI off too, and that is the check
/// that matters. This one is at the command, ahead of everything, so the switch holds even if a
/// later change reorders or bypasses the service's own — a question must never leave the Mac
/// while the user has Ask AI off.
fn refuse_unless_ai_on(settings: &Settings) -> Result<(), String> {
    if crate::ai::enabled(settings) {
        Ok(())
    } else {
        Err(crate::ai::provider::AiError::Disabled.to_string())
    }
}

/// Resolve Ask's copy-tool provenance when the tool actually runs. Look-ups can add clip sources
/// during a turn, so capturing this at registry construction would miss them.
pub(crate) fn copy_provenance_for_turn(
    turn_id: Option<String>,
) -> Arc<dyn Fn() -> crate::self_write::WriteProvenance + Send + Sync> {
    Arc::new(move || {
        let Some(turn_id) = &turn_id else {
            return crate::self_write::WriteProvenance::default();
        };
        let source = crate::sync::derived::shared()
            .provenance_of_answer(&|id| id == turn_id);
        crate::self_write::WriteProvenance::from_parts(source.sources, source.unknown)
    })
}

/// The tools an Ask question may use ([`question_tools`]) — each part found in the app's state
/// now, per question.
fn ask_tools(
    app: &AppHandle,
    state: &AppState,
    turn_id: Option<String>,
) -> crate::ai::tools::Registry {
    use tauri::Manager;
    let clock: Arc<dyn crate::ai::clock::Clock> = Arc::new(crate::ai::clock::SystemClock);
    let next = NextTools {
        store: state.store.clone(),
        settings: state.settings.clone(),
        clock: clock.clone(),
        live: app.try_state::<Arc<crate::answers::live::Service>>().map(|s| s.inner().clone()),
        recall: app.try_state::<Arc<crate::recall::Recall>>().map(|s| s.inner().clone()),
        vault: crate::vault::shared(),
    };
    question_tools(
        crate::ai::tools_enabled(&state.settings),
        || {
            crate::ai::tools::builtin::standard(crate::ai::tools::builtin::Parts {
                store: state.store.clone(),
                clock,
                clipboard: state.clipboard.clone(),
                copy_provenance: copy_provenance_for_turn(turn_id.clone()),
                apps: state.apps.clone(),
                launcher: Arc::new(crate::actions::apps::LaunchServices),
                // A note Ask wrote: sync hears of it, and an open sticky reads it again (#12).
                notes_changed: Some({
                    let app = app.clone();
                    Arc::new(move |note: &crate::store::notes::Note| {
                        crate::sync::service::tell(&app, || Some(crate::sync::service::note_saved(note)));
                        crate::stickies::commands::note_changed_here(&app, &note.id);
                    })
                }),
            })
        },
        next,
    )
}

/// What one question may call.
///
/// - **Always** (Ask AI is on, or there is no question): the offline calculators — `calculate`,
///   `convert` and `time_in` ([`with_calculators`]). They reveal nothing but the question
///   itself, which is already going to the provider: arithmetic, units, zones and dates are
///   worked out on the Mac, and currency only from the day's rate table with `answers.live` on.
/// - **With look-ups on** (`ai.tools`, off by default): everything else — Dibs's own searches
///   and writes (`standard`) and the other parts' ([`with_next_tools`]) — because what those find
///   or change is the user's own data.
pub fn question_tools(
    look_ups: bool,
    standard: impl FnOnce() -> crate::ai::tools::Registry,
    next: NextTools,
) -> crate::ai::tools::Registry {
    if look_ups {
        with_next_tools(standard(), next)
    } else {
        with_calculators(crate::ai::tools::Registry::new(), &next)
    }
}

/// `registry` with the field's grammars as `calculate`, `convert` and `time_in`
/// (`answers::ask::RouterCalculator`): offline, currency only with `answers.live` on, never a
/// forecast. `calculate` replaces `builtin::DibsCalc`, whose grammar is the router's first.
pub fn with_calculators(registry: crate::ai::tools::Registry, next: &NextTools) -> crate::ai::tools::Registry {
    use crate::ai::tools::builtin::{calculator_tool, CALCULATE, CONVERT, TIME_IN};
    use crate::answers::ask::{RouterCalculator, CALCULATE_KINDS, CONVERT_KINDS, TIME_KINDS};
    let router = |kinds, what| Arc::new(RouterCalculator::new(kinds, what, next.live.clone(), next.settings.clone()));
    registry
        .with(calculator_tool(CALCULATE, router(CALCULATE_KINDS, "calculation")))
        .with(calculator_tool(CONVERT, router(CONVERT_KINDS, "conversion")))
        .with(calculator_tool(TIME_IN, router(TIME_KINDS, "time")))
}

/// What the tools beyond Dibs's own are built from; each part is `None` where it is not
/// running.
pub struct NextTools {
    pub store: Arc<Store>,
    pub settings: Arc<Settings>,
    pub clock: Arc<dyn crate::ai::clock::Clock>,
    /// The field's live answers (`answers::live`), for `convert`'s currencies.
    pub live: Option<Arc<crate::answers::live::Service>>,
    pub recall: Option<Arc<crate::recall::Recall>>,
    pub vault: Option<Arc<crate::vault::Vault>>,
}

/// `registry` with the calculators ([`with_calculators`]); recall's `semantic_search` while
/// `recall.semantic` is on; and, while there is a vault, the ask-first `append_to_obsidian`
/// (`vault::ask`). A part that is not running offers no tool, so the model is never told about
/// one that cannot run. Every search goes through `search_with`, whose store check drops any hit
/// citing a hidden or deleted clip. Obsidian notes are never searched by a model; decision 12
/// requires the user to attach the note.
pub fn with_next_tools(registry: crate::ai::tools::Registry, next: NextTools) -> crate::ai::tools::Registry {
    use crate::ai::tools::builtin::{append_to_obsidian, search_with, SEMANTIC_SEARCH};
    let mut registry = with_calculators(registry, &next);
    if let Some(recall) = next.recall.filter(|_| crate::recall::worker::semantic_enabled(&next.settings)) {
        let meaning = crate::recall::ask::MeaningRetriever::new(next.store.clone(), recall, next.settings.clone(), next.clock.clone());
        registry = registry.with(search_with(SEMANTIC_SEARCH, Arc::new(meaning), next.clock.clone(), next.store.clone()));
    }
    if let Some(vault) = next.vault.filter(|vault| vault.is_available()) {
        registry = registry.with(append_to_obsidian(Arc::new(crate::vault::ask::ObsidianWriter::new(vault))));
    }
    registry
}

/// The user's ✓ (`approved`) or ✗ on an ask-first tool call — the card's buttons.
///
/// `false` when nothing is waiting on `approval_id`: it was answered already, it timed out, or
/// its turn was stopped. Never an error, for `ask_cancel`'s reason: a late click is ordinary.
#[tauri::command]
pub fn ask_tool_decision(state: State<'_, AppState>, approval_id: String, approved: bool) -> bool {
    state.ai.decide(&approval_id, approved)
}

/// One thing an @-chip can attach. The vault variant is structurally unable to carry note text:
/// it crosses IPC only as a root identity and relative path.
#[derive(Debug, Serialize)]
#[serde(tag = "contentKind", rename_all = "camelCase")]
pub enum AskAttachmentDto {
    Text {
        cite: String,
        label: String,
        detail: Option<String>,
        text: String,
        chars: usize,
        truncated: bool,
    },
    Vault {
        cite: String,
        label: String,
        detail: Option<String>,
        chars: usize,
        truncated: bool,
        reference: crate::vault::ask::VaultRef,
    },
}

/// The most text one attachment carries; `ai.contextCharLimit` then applies to the question.
const ATTACHMENT_MAX_CHARS: usize = 64 * 1024;

/// What `@clip`, `@note`, `@recent` and `@vault` attach. `kind` is `clip` (with `id`), `note`
/// (with `id`), `recent` (with `count`, at most 20) or `vault` (with `id`, the note's
/// vault-relative path, and an optional `heading`).
///
/// Read here, in Rust, rather than from what the webview holds, so that **a hidden clip cannot
/// be attached**: the picker leaves them out, and this refuses one by id whatever asked. A vault
/// note is read from its file the same way, so a note marked private is refused and a passage
/// that looks like a credential is left out (`Vault::attachment`) — the picker shows the field's
/// own search, which has neither rule because it never leaves the Mac.
///
/// `file` (with `id`, the file's path) reads a file from the field's `~`/`/` rows
/// (`files::attach`): from the panel's page only; never a key, an `.env` or Dibs's own; a
/// placeholder only with `download`; the passages that look like a credential left out.
#[allow(clippy::too_many_arguments)]
#[tauri::command(async)]
pub fn ask_attachment(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    kind: String,
    id: Option<String>,
    vault_id: Option<crate::vault::ask::VaultId>,
    heading: Option<String>,
    count: Option<u32>,
    download: Option<bool>,
) -> Result<Vec<AskAttachmentDto>, String> {
    if kind == "file" {
        use tauri::Manager;
        require_panel(webview.label())?;
        let files = webview.state::<Arc<crate::actions::fileverbs::FileDeps>>();
        return file_attachment(&state.settings, &files, id.as_deref(), download.unwrap_or(false));
    }
    if kind == "vault" {
        let vault = crate::vault::shared().ok_or("No Obsidian vault is connected to Dibs.")?;
        return vault_attachment(&vault, id.as_deref(), vault_id.as_ref(), heading.as_deref());
    }
    attachment(&state.store, &crate::ai::clock::SystemClock, &kind, id.as_deref(), count)
}

/// A file's attachment (`files::attach`), as an @-chip carries one.
fn file_attachment(
    settings: &crate::settings::Settings,
    files: &crate::actions::fileverbs::FileDeps,
    path: Option<&str>,
    download: bool,
) -> Result<Vec<AskAttachmentDto>, String> {
    let path = path.ok_or("which file?")?;
    let ignored = settings.get_string_list("clipboard.ignoredRegexps").unwrap_or_default();
    let download = if download { crate::files::read::Download::Allow } else { crate::files::read::Download::Refuse };
    let got = crate::files::attach::attach(path, files.files.own_folders(), &files.files.fence(), &ignored, files.shell.as_ref(), download)
        .map_err(|e| e.to_string())?;
    Ok(vec![AskAttachmentDto::Text {
        cite: got.cite,
        label: got.name,
        detail: Some(got.detail),
        chars: got.text.chars().count(),
        truncated: got.truncated,
        text: got.text,
    }])
}

/// `@vault`'s chip: one note, or its part under `heading`.
fn vault_attachment(
    vault: &crate::vault::Vault,
    path: Option<&str>,
    expected_vault: Option<&crate::vault::ask::VaultId>,
    heading: Option<&str>,
) -> Result<Vec<AskAttachmentDto>, String> {
    let path = path.ok_or("which note?")?;
    let expected_vault = expected_vault
        .ok_or("Dibs could not identify which Obsidian vault that note came from. Search the vault again, then attach it.")?;
    let current = vault.ask_id()?;
    if expected_vault != &current {
        return Err(crate::vault::ask::VAULT_ID_CHANGED.to_owned());
    }
    let found = vault.attachment(path, heading, ATTACHMENT_MAX_CHARS).map_err(|e| e.to_string())?;
    let detail = match found.withheld {
        0 => found.rel.clone(),
        1 => format!("{} · 1 passage left out: it looks like a password or key", found.rel),
        n => format!("{} · {n} passages left out: they look like passwords or keys", found.rel),
    };
    let label = match found.heading.as_deref() {
        Some(h) => format!("{} › {h}", found.title),
        None => found.title.clone(),
    };
    Ok(vec![AskAttachmentDto::Vault {
        cite: crate::vault::ask::cite(&found.rel, found.heading.as_deref()),
        label: label.clone(),
        detail: Some(detail),
        chars: found.text.chars().count(),
        truncated: found.truncated,
        reference: crate::vault::ask::VaultRef {
            vault_id: current,
            path: found.rel,
            heading: found.heading,
            label,
            max_chars: ATTACHMENT_MAX_CHARS,
            presentation: crate::vault::ask::VaultPresentation::Attachment,
        },
    }])
}

fn attachment(
    store: &Store,
    clock: &dyn crate::ai::clock::Clock,
    kind: &str,
    id: Option<&str>,
    count: Option<u32>,
) -> Result<Vec<AskAttachmentDto>, String> {
    use crate::ai::tools::{clip_text, one_line, retrieval};
    let when = |at: &str| crate::ai::clock::parse_utc(at).map(|epoch| clock.local(epoch).short());
    let clip_dto = |clip: &Clip, text: String| {
        let (text, cut) = clip_text(&text, ATTACHMENT_MAX_CHARS);
        let detail: Vec<String> = [when(&clip.last_copied_at), clip.source.app_name.clone()].into_iter().flatten().collect();
        AskAttachmentDto::Text {
            cite: crate::links::clip(&clip.id),
            label: retrieval::clip_label(clip).unwrap_or_else(|| one_line(&clip.preview_text, 60)),
            detail: (!detail.is_empty()).then(|| detail.join(" · ")),
            chars: text.chars().count(),
            truncated: cut,
            text,
        }
    };
    match kind {
        "clip" => {
            let id = id.ok_or("which clip?")?;
            let clip = crate::store::clips::get(store, id)
                .map_err(|e| e.to_string())?
                .ok_or("that clip is no longer in the history")?;
            // `@clip`'s gate, censused in `tests/privacy.rs`: the picker leaves hidden clips out,
            // and this refuses one by id whatever asked.
            let hidden = crate::store::clips::is_secret(&clip);
            if hidden {
                return Err("Hidden clips are never sent to an AI provider.".into());
            }
            if crate::capture::secrecy::clip_is_uncertain(&clip) {
                return Err(UNCERTAIN_TO_AI.into());
            }
            let text = crate::store::clips::plain_text(store, id)
                .map_err(|e| e.to_string())?
                .unwrap_or_else(|| clip.preview_text.clone());
            Ok(vec![clip_dto(&clip, text)])
        }
        "note" => {
            let id = id.ok_or("which note?")?;
            let note = crate::store::notes::get(store, id)
                .map_err(|e| e.to_string())?
                .ok_or("that note is gone")?;
            let (text, cut) = clip_text(&note.body, ATTACHMENT_MAX_CHARS);
            Ok(vec![AskAttachmentDto::Text {
                cite: crate::links::note(&note.id),
                label: if note.title.trim().is_empty() { one_line(&note.body, 60) } else { note.title.clone() },
                detail: when(&note.updated_at).map(|w| format!("edited {w}")),
                chars: text.chars().count(),
                truncated: cut,
                text,
            }])
        }
        "recent" => {
            let wanted = count.unwrap_or(5).clamp(1, 20) as usize;
            let mut recent: Vec<Clip> = crate::store::search::search(
                store,
                crate::store::search::SearchMode::Exact,
                "",
                crate::store::search::SortBy::LastCopiedAt,
                400,
            )
            .map_err(|e| e.to_string())?
            .into_iter()
            // `@recent`'s gate, censused in `tests/privacy.rs`.
            .filter(|recent_clip| !crate::store::clips::is_secret(recent_clip))
            // Nor a clip whose secrecy is uncertain (review I4).
            .filter(|recent_clip| !crate::capture::secrecy::clip_is_uncertain(recent_clip))
            .collect();
            // Newest first, pins included where they fall: "recent" is about time.
            recent.sort_by(|a, b| b.last_copied_at.cmp(&a.last_copied_at).then_with(|| b.id.cmp(&a.id)));
            Ok(recent
                .into_iter()
                .take(wanted)
                .map(|clip| {
                    let text = clip.preview_text.clone();
                    clip_dto(&clip, text)
                })
                .collect())
        }
        other => Err(format!("'{other}' is not something Ask can attach")),
    }
}

/// Everything [`ask_send`] does before it hands the turn to a sink: resolve the provider
/// and model, translate the messages, attach the system prompt.
///
/// Split out so the command's own route — not a reconstruction of it — can be tested
/// without an `AppHandle`, which is the only thing the sink needs.
fn ask_turn(
    ai: &crate::ai::service::AiService,
    conversation_id: String,
    messages: Vec<AskMessage>,
    provider: Option<String>,
    model: Option<String>,
    system: Option<String>,
) -> Result<crate::ai::service::Turn, String> {
    use crate::ai::provider::Message;

    let selection = ai
        .resolve(provider.as_deref(), model.as_deref())
        .map_err(|e| e.to_string())?;

    let newest_user = messages.iter().rposition(|message| message.role == "user");
    let mut vault_segments = Vec::new();
    let messages: Vec<Message> = messages
        .into_iter()
        .enumerate()
        .map(|(index, m)| {
            if Some(index) == newest_user {
                let append_at = without_handed_clip_links(&m.content).text.chars().count();
                let mut offsets = m.vault_offsets.into_iter();
                vault_segments.extend(m.vault.into_iter().map(|reference| {
                    let at = offsets
                        .next()
                        .map(|at| provider_offset(&m.content, at))
                        .unwrap_or(append_at);
                    crate::vault::ask::ProviderSegment::placed(reference, index, at)
                }));
            }
            match m.role.as_str() {
                "assistant" => Message::assistant(m.content),
                "system" => Message::system(m.content),
                // Anything unrecognised is treated as the user's own words. The
                // alternative — rejecting the turn — would lose a question over a
                // typo'd role, and a provider will not care.
                _ => Message::user(without_handed_clip_links(&m.content).text),
            }
        })
        .collect();

    if messages.is_empty() {
        return Err("nothing to send".into());
    }

    let mut turn = crate::ai::service::Turn::new(conversation_id, &selection, messages)
        .with_vault_segments(vault_segments);
    if let Some(system) = system.filter(|s| !s.trim().is_empty()) {
        turn = turn.with_system(system);
    }
    Ok(turn)
}

/// A user message as the provider reads it: without the link `composeUserContent`
/// (`src/surfaces/ask/context.ts`) gives a clip handed to Ask (final hunt 040 nit) — and which
/// clips those links named.
///
/// The link is there for Rust: [`ask_send`] reads the clips it names as the answer's sources
/// before it gets here ([`asked_about_clips`]), so an answer kept as a clip stays on this Mac when
/// the clip it was made from does. It told the model nothing it could use — the clip's
/// text is in the message — and it put Dibs's own ids in front of the provider. The answer is
/// given its citation of the handed clip by Rust instead ([`handed_citation`]).
///
/// **Found by the composer's own layout, from the end** (the UI re-check, #18). The composer writes
/// the user's words, then at most one of a `Context…:` block or a `(Quoted above…)` line, then the
/// @-chips' `Attached …:` blocks, each fenced by `"""` lines, a blank line between, and no `"""`
/// inside a fence (`unfence`). So the blocks are peeled off the end, and only their header lines
/// are read; then the last line left may be the quoted line. A first version toggled "in a fence"
/// on every `"""` line, so a stray one in the user's own words left the real header looking fenced,
/// and its link went through.
/// - `Context from Notes (dibs://clip/<id>):`, a block's header, loses the link;
/// - `(Quoted above from Notes: dibs://clip/<id>)`, a saved prompt's citation of the clip it
///   quoted, goes, with the blank line before it.
///
/// An @-chip's `Attached clip “…” (dibs://clip/<id>, …):` keeps its link: an answer cites the clip
/// by it (`ai::system_prompt`), and the citation drawn in the answer is made from that. Its id is
/// read too ([`ForTheProvider::attached`]). What the user typed, and what is inside a fence, goes as
/// it is — and is never read for a clip.
#[derive(Default)]
struct ForTheProvider {
    text: String,
    /// The clips the taken-out links named, in the order they were written.
    handed: Vec<String>,
    /// The clips the @-chips' `Attached clip “…”` headers name, in the order they were written.
    attached: Vec<String>,
}

/// The clips a thread's questions gave Ask, for its turn's sources: those their hand-over and
/// @-chip headers name ([`without_handed_clip_links`]), not every `dibs://clip/` link in them. An
/// `@note` or `@vault` attachment's body goes in verbatim (`attachments.ts`), and a note Ask made
/// cites the clips it was made from: counting those refused "@Parcels add today's tracking number"
/// for a clip evicted since, which the note's text no longer needs (fix round 4, ruling 6). An
/// answer's own citations are not read: what a look-up found is the conversation's already
/// (`NotingTool`), and a thread this run never saw is unknown.
fn asked_about_clips(messages: &[AskMessage]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for message in messages.iter().filter(|m| m.role == "user") {
        let read = without_handed_clip_links(&message.content);
        for id in read.handed.into_iter().chain(read.attached) {
            if !out.contains(&id) {
                out.push(id);
            }
        }
    }
    out
}

fn provider_offset(content: &str, at: usize) -> usize {
    let boundary = content
        .char_indices()
        .nth(at)
        .map_or(content.len(), |(byte, _)| byte);
    without_handed_clip_links(&content[..boundary]).text.chars().count()
}

fn without_handed_clip_links(content: &str) -> ForTheProvider {
    const CITE: &str = crate::links::CLIP;
    const FENCE: &str = "\"\"\"";
    // An id as `cited_clips` reads one, and then exactly the text that closes it.
    fn cited<'a>(after: &'a str, closing: &str) -> Option<&'a str> {
        after
            .strip_suffix(closing)
            .filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
    }
    let mut lines: Vec<String> = content.split('\n').map(str::to_owned).collect();
    let mut handed = Vec::new();
    let mut attached = Vec::new();
    // `lines[..end]` is what is left once the blocks after it are peeled.
    let mut end = lines.len();
    while end >= 3 && lines[end - 1] == FENCE {
        let Some(open) = lines[..end - 1].iter().rposition(|line| line == FENCE) else { break };
        let Some(header) = open.checked_sub(1) else { break };
        let unlinked = lines[header].strip_prefix("Context").and_then(|_| {
            let (named, rest) = lines[header].split_once(&format!(" ({CITE}"))?;
            cited(rest, "):").map(|id| (format!("{named}:"), id.to_owned()))
        });
        if let Some((unlinked, id)) = unlinked {
            lines[header] = unlinked;
            handed.push(id);
        } else if let Some(id) = attached_clip(&lines[header]) {
            attached.push(id);
        }
        end = header;
        if end == 0 || !lines[end - 1].is_empty() {
            break;
        }
        end -= 1;
    }
    if end >= 2 && lines[end - 2].is_empty() && lines[end - 1].starts_with("(Quoted above") {
        let id = lines[end - 1].split_once(&format!(": {CITE}")).and_then(|(_, rest)| cited(rest, ")")).map(str::to_owned);
        if let Some(id) = id {
            lines.drain(end - 2..end);
            handed.push(id);
        }
    }
    // Peeled from the end; said in the order they were written.
    handed.reverse();
    attached.reverse();
    ForTheProvider { text: lines.join("\n"), handed, attached }
}

/// The clip an @-chip's header names — `Attached clip “…” (dibs://clip/<id>):`, or with `, <detail>`
/// after the id (`composeAttachments`) — or `None` for any other line, an `@note`'s included.
fn attached_clip(header: &str) -> Option<String> {
    let rest = header.strip_prefix("Attached clip “")?;
    let (_, after) = rest.split_once(&format!(" ({}", crate::links::CLIP))?;
    let id: String = after.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    let closed = after[id.len()..].starts_with([',', ')']);
    (!id.is_empty() && closed && header.ends_with(':')).then_some(id)
}

/// Stop a streaming answer. `None` stops every one of them — what ⎋ in a panel
/// that has lost track of its conversation id should do.
///
/// Returns whether anything was actually streaming, never an error: cancelling a
/// finished turn is a no-op the user cannot distinguish from success.
#[tauri::command]
pub fn ask_cancel(state: State<'_, AppState>, conversation_id: Option<String>) -> bool {
    match conversation_id {
        Some(id) => state.ai.cancel(&id),
        None => state.ai.cancel_all() > 0,
    }
}

// ─── Ask: Apple's on-device model, the selection, the one-key verbs (0.3.0) ──────

/// Ask's state on this Mac's own model — what the Tour's first-run card (under its Ask AI switch),
/// Settings › Ask and Ask's card draw (`ai::on_device`). Looks at the model again first, so a model that became ready since
/// launch turns Ask on now, and the screen is never a launch old.
///
/// Never refused while Ask AI is off: it reads the model's availability — a property, no model
/// loaded — and sends nothing. `take_notice` is the hub's alone: it takes the one-time sentence
/// Dibs leaves when it turned Ask on by itself, which is then never said again.
#[tauri::command(async)]
pub fn ask_on_device_status(
    app: AppHandle,
    on_device: State<'_, Arc<crate::ai::on_device::OnDevice>>,
    take_notice: Option<bool>,
) -> crate::ai::on_device::OnDeviceStatus {
    on_device.check(&ask_setting_writer(&app));
    on_device.status(take_notice.unwrap_or(false))
}

/// How Dibs writes a setting it decided on itself: through [`set_setting`], so the tray's Ask
/// item and the Ask chord move as they do when the user flips the switch, and every surface hears
/// `settings:changed`. `lib.rs` hands the same writer to the launch-time watch.
pub fn ask_setting_writer(app: &AppHandle) -> impl Fn(&str, Value) -> Result<(), String> + Send + Sync + 'static {
    let app = app.clone();
    move |key: &str, value: Value| {
        use tauri::Manager;
        set_setting(app.clone(), app.state::<AppState>(), key.to_owned(), value)
    }
}

/// A place in System Settings Ask's cards send the user to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AskSettingsPane {
    /// System Settings › Apple Intelligence & Siri — where Apple Intelligence is switched on.
    AppleIntelligence,
    /// System Settings › General › Language & Region — where Translation Languages are downloaded.
    TranslationLanguages,
}

impl AskSettingsPane {
    fn url(self) -> &'static str {
        match self {
            Self::AppleIntelligence => "x-apple.systempreferences:com.apple.Siri-Settings.extension",
            Self::TranslationLanguages => "x-apple.systempreferences:com.apple.Localization-Settings.extension",
        }
    }
}

/// Open the System Settings pane a card's button names. The URLs are a closed list here; the
/// webview names a pane, never a URL.
#[tauri::command]
pub fn ask_open_settings_pane(pane: AskSettingsPane) -> Result<(), String> {
    std::process::Command::new("open")
        .arg(pane.url())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("could not open System Settings: {e}"))
}

/// The Selection row: the frontmost app's selection, read **once** while the panel is up and Ask
/// is on, behind every gate in `ai::selection` (an ignored app, a secure field, a credential, 32
/// KiB), and dropped when the panel hides.
///
/// `fresh` is the panel's `surface:shown`: an opening that did not follow a hide — the panel
/// brought back from behind another app — is a new opening all the same. Every other caller in
/// the same opening gets the same answer without a second read. Off the main thread (`async`):
/// the read is Accessibility messages to another application, which may be hung.
#[tauri::command(async)]
pub fn ask_selection(
    app: AppHandle,
    state: State<'_, AppState>,
    fresh: Option<bool>,
) -> Option<crate::ai::selection::AskSelection> {
    let cache = crate::ai::selection::shared();
    // Ask switched off since this opening's read: what was read for it goes too.
    if !crate::ai::enabled(&state.settings) {
        cache.forget();
        return None;
    }
    // A read for a panel nobody can see is a read for nobody, and its answer would outlive the
    // opening it was made for.
    let up = state
        .panels
        .get(SurfaceId::Clipboard)
        .is_some_and(|panel| panel.is_visible());
    if !up {
        return None;
    }
    let own = app.config().identifier.clone();
    let read = || ask_selection_read(state.focused_app.as_ref(), &state.settings, &own);
    if fresh.unwrap_or(false) {
        cache.refresh(read)
    } else {
        cache.get_or_read(read)
    }
}

/// [`ask_selection`]'s read, over a `FocusedApp` a test can fake.
fn ask_selection_read(
    focused: &dyn crate::platform::FocusedApp,
    settings: &Settings,
    own: &str,
) -> Option<crate::ai::selection::AskSelection> {
    match crate::ai::selection::read(focused, settings, own) {
        Ok(selection) => Some(selection),
        Err(why) => {
            // The kind only; never the text.
            tracing::debug!(?why, "no selection offered");
            None
        }
    }
}

/// What a one-key verb works on, as the webview names it — never the text of a clip or a note,
/// which Rust reads itself so a hidden clip cannot be handed in.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AskVerbSource {
    Clip { id: String },
    Note { id: String },
    Vault {
        id: String,
        #[serde(rename = "vaultId")]
        vault_id: crate::vault::ask::VaultId,
        #[serde(default)]
        heading: Option<String>,
    },
    /// This opening's selection, as `ask_selection` read it.
    Selection,
    /// Text the user typed or was shown — the field's own words, an answer.
    Text {
        text: String,
        #[serde(default)]
        label: Option<String>,
    },
}

/// What `ask_verb` answers when it started: the card's heading, and what is being worked on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AskVerbStarted {
    /// Always `true`: the webview's union is tagged on it.
    pub started: bool,
    /// "Summary", "Rewrite", "Translation into French".
    pub title: String,
    /// Who is doing it: "Apple on-device model · Apple on-device", "On-device translation".
    pub via: String,
    /// Nothing leaves the Mac.
    pub on_device: bool,
    pub source_label: String,
    pub chars: usize,
    pub truncated: bool,
}

/// What `ask_verb` answers when it could not start and there is a System Settings door to offer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AskVerbBlocked {
    /// Always `false`.
    pub started: bool,
    pub message: String,
    /// `appleIntelligence` or `translationLanguages`, for `ask_open_settings_pane`.
    pub settings_pane: Option<&'static str>,
    /// Who could do it instead, when nothing was sent because that would take the text off the
    /// Mac: "Claude Sonnet 5 · Anthropic". The card's ↵ asks `ask_verb` again with `via_model`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offer: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum AskVerbResult {
    Started(AskVerbStarted),
    Blocked(AskVerbBlocked),
}

/// The sentence a verb on a hidden clip gets — the same as `@clip`'s, because it is the same
/// promise.
const ASK_VERB_HIDDEN: &str = "Hidden clips are never sent to an AI provider.";

/// ⌘⇧R, ⌘⇧S, ⌘⇧T: rewrite, summarise or translate `source`, streamed like an ask (`ai:delta`,
/// `ai:done`, `ai:error` under `conversation_id` and `turn_id`) and recorded when it finishes, so
/// `paste_text` pastes it as it pastes an answer.
///
/// The verb is sent **bare** (`ai::presets`): its own instructions and the text, nothing of Ask's.
/// A translation is made on the Mac when the Translation framework can (`translate::route`), and
/// needs no Ask then; otherwise every verb needs Ask AI on. Rejected before anything streams for
/// a hidden clip, a source with no text, Ask off, or no model; `started: false` for a refusal with
/// a System Settings door (a translation language not downloaded), and for a translation this Mac
/// cannot make that would go to a model off it: the card says why and offers the model, and only
/// `via_model` — the user's ↵ — sends it (`ask_verb_model_consent`). Apple's model is not asked about.
// Each argument is a field of the command's wire shape, which Tauri matches by name.
#[allow(clippy::too_many_arguments)]
#[tauri::command(async)]
pub fn ask_verb(
    app: AppHandle,
    state: State<'_, AppState>,
    conversation_id: String,
    turn_id: String,
    verb: String,
    source: AskVerbSource,
    provider: Option<String>,
    model: Option<String>,
    target: Option<String>,
    via_model: Option<bool>,
) -> Result<AskVerbResult, String> {
    use crate::ai::presets::Verb;
    let verb = Verb::from_wire(&verb).ok_or_else(|| format!("'{verb}' is not one of Ask's verbs"))?;
    if verb.needs_ask() {
        refuse_unless_ai_on(&state.settings)?;
    }
    // The source is still checked here for an immediate command refusal. The provider-boundary
    // send gate independently derives it from the final turn, so every model path shares one
    // authorization and cancellation mechanism.
    let text = ask_verb_text(&state.store, &source)?;
    // A rewrite, summary or translation of a clip, kept with ⌘C, inherits the clip's sync
    // exclusion and hidden flag (`sync::derived`).
    if let AskVerbSource::Clip { id } = &source {
        crate::sync::derived::shared().note_ask(&conversation_id, &turn_id, std::slice::from_ref(id), false);
    }
    // Recorded under its turn for `paste_text`, and — while Ask and its history switch are on —
    // kept for ⌘Y as "<title>: <source>", the two strings the card is handed (`ai::kept`). Who
    // answers is known only once the route is, so each branch below names its own.
    let recording = crate::ai::answered::Recording::new(
        crate::ai::service::TauriEventSink::new(app, Some(turn_id.clone())),
        Some(turn_id),
    );
    let keep = crate::ai::keep_history(&state.settings).then(|| (state.store.clone(), text.label.clone(), source.clone()));
    let sink_for = move |
        conversation_id: &str,
        provider: &str,
        model: &str,
        title: &str,
        vault_outcomes: crate::vault::ask::VaultOutcomeLedger,
    | -> Arc<dyn crate::ai::service::AiEventSink> {
        match keep {
            Some((store, label, source)) => Arc::new(crate::ai::kept::Keeping::new(
                recording,
                store,
                conversation_id,
                provider,
                model,
                kept_verb_question(title, &label, &source),
                verb_sent_clips(&source),
            )
            .with_vault_outcomes(vault_outcomes)),
            None => Arc::new(recording),
        }
    };
    let mut target = target.filter(|t| !t.trim().is_empty());
    // Set when a translation this Mac cannot make goes to a model instead.
    let mut model_why: Option<String> = None;
    if verb == Verb::Translate {
        let preferred = state.ai.facts().locale.languages;
        let translator = crate::translate::system_translator();
        match crate::translate::route(translator.as_ref(), &text.text, target.as_deref(), &preferred, crate::ai::enabled(&state.settings)) {
            crate::translate::Route::OnDevice { source: from, target: into } => {
                // Made on this Mac with no model, so kept as Apple's: a resumed thread's follow-ups
                // then stay on the Mac too, rather than going to whichever provider is chosen now.
                let title = Verb::Translate.title(Some(&into));
                let sink = sink_for(
                    &conversation_id,
                    crate::ai::ProviderId::Apple.as_str(),
                    crate::ai::apple::MODEL_ID,
                    &title,
                    crate::vault::ask::VaultOutcomeLedger::default(),
                );
                let blocking = state
                    .ai
                    .begin_blocking(conversation_id.clone(), verb_sent_clips(&source));
                return Ok(ask_verb_on_device(
                    translator,
                    sink,
                    blocking,
                    conversation_id,
                    text,
                    from,
                    into,
                ));
            }
            crate::translate::Route::Model { target: into, why } => {
                target = Some(into);
                model_why = Some(why);
            }
            crate::translate::Route::Refused { message, settings_pane } => {
                return Ok(AskVerbResult::Blocked(AskVerbBlocked { started: false, message, settings_pane, offer: None }));
            }
        }
        // To the model from here, which needs Ask on.
        refuse_unless_ai_on(&state.settings)?;
    }
    let (mut turn, via, went) = ask_verb_turn(&state.ai, conversation_id, verb, &text.text, target.as_deref(), provider, model)?;
    let vault_segments = verb_vault_segments(&source, &text.label, went.unwrap_or(text.chars));
    if !vault_segments.is_empty() {
        // The text was needed to size Apple's request. Rust's provider-boundary composer replaces
        // it from the typed identity, so the sizing preview must not remain as a bypass or citation.
        turn.messages[0].content.clear();
    }
    let turn = turn.with_source_clips(verb_sent_clips(&source));
    let turn = turn.with_vault_segments(vault_segments);
    if let Some(why) = &model_why {
        let compatible_url = state.settings.get_str(crate::ai::COMPATIBLE_BASE_URL_KEY).unwrap_or_default();
        if let Some(blocked) = ask_verb_model_consent(why, &turn, &via, via_model.unwrap_or(false), &compatible_url) {
            return Ok(AskVerbResult::Blocked(blocked));
        }
    }
    let on_device = turn.provider.on_device();
    // Apple's model with Apple Intelligence switched off: the switch's place, as a button, rather
    // than a turn that can only fail.
    if on_device {
        if let Some(blocked) = ask_verb_blocked_on_device(&state.ai.on_device_model().availability()) {
            return Ok(AskVerbResult::Blocked(blocked));
        }
    }
    let title = verb.title(target.as_deref());
    let vault_outcomes = turn.vault_outcomes();
    let sink = sink_for(
        &turn.conversation_id,
        turn.provider.as_str(),
        &turn.model,
        &title,
        vault_outcomes,
    );
    state.ai.begin(turn, sink).map_err(|e| e.to_string())?;
    Ok(AskVerbResult::Started(AskVerbStarted {
        started: true,
        title,
        via,
        on_device,
        source_label: text.label,
        // What the model is given, which on Apple's model can be less than what was read.
        chars: went.unwrap_or(text.chars),
        truncated: text.truncated || went.is_some(),
    }))
}

/// The clips a verb sent, for `keep_turn`'s rule: its clip, when it worked on one.
fn verb_sent_clips(source: &AskVerbSource) -> Vec<String> {
    match source {
        AskVerbSource::Clip { id } => vec![id.clone()],
        _ => Vec::new(),
    }
}

/// A vault row a one-key verb works on. The prompt built above is only a sizing preview; the
/// provider-boundary composer replaces it with a fresh read from this typed identity.
fn verb_vault_segments(
    source: &AskVerbSource,
    label: &str,
    max_chars: usize,
) -> Vec<crate::vault::ask::ProviderSegment> {
    match source {
        AskVerbSource::Vault { id, vault_id, heading } => vec![crate::vault::ask::ProviderSegment::explicit(
            crate::vault::ask::VaultRef {
                vault_id: vault_id.clone(),
                path: id.clone(),
                heading: heading.clone(),
                label: label.to_owned(),
                max_chars,
                presentation: crate::vault::ask::VaultPresentation::Bare,
            },
            0,
        )],
        _ => Vec::new(),
    }
}

/// The question a one-key verb's thread is kept with (`ai::kept`): the two strings its card is
/// handed, "Summary: <source>" — and, for a clip, the clip's link on the quoted line
/// `composeUserContent` writes, so hiding the clip finds the thread (`conversations::redact_clip_on`).
/// The label alone is the clip's first sixty characters, which is exactly what must not outlive the
/// hide. `unfold.ts` hides the line on resume, and `without_handed_clip_links` keeps it from the
/// provider.
fn kept_verb_question(title: &str, label: &str, source: &AskVerbSource) -> String {
    match source {
        AskVerbSource::Clip { id } => format!("{title}: {label}\n\n(Quoted above: {})", crate::links::clip(id)),
        _ => format!("{title}: {label}"),
    }
}

/// The refusal a verb for Apple's model gets when the model cannot answer — with the System
/// Settings button where the user can fix it (Apple Intelligence off), and without one where they
/// cannot. `None` when it can answer.
fn ask_verb_blocked_on_device(availability: &crate::ai::apple::Availability) -> Option<AskVerbBlocked> {
    let reason = availability.reason()?;
    Some(AskVerbBlocked {
        started: false,
        message: reason.objection(),
        settings_pane: (reason == &crate::ai::apple::Reason::AppleIntelligenceNotEnabled).then_some("appleIntelligence"),
        offer: None,
    })
}

/// A translation this Mac cannot make, about to go to a model instead: the card that asks first,
/// or `None` when it may go now — the user said so with `via_model`, or the model is Apple's,
/// which answers on this Mac too.
///
/// It says where the text goes: a hosted provider by name; an OpenAI-compatible server by the
/// address in `compatible_url` — "the local server at localhost:11434", which the text does not
/// leave this Mac for (`compatible::is_local_base_url`), or the host of any other.
fn ask_verb_model_consent(
    why: &str,
    turn: &crate::ai::service::Turn,
    via: &str,
    via_model: bool,
    compatible_url: &str,
) -> Option<AskVerbBlocked> {
    use crate::ai::compatible::{address_of, is_local_base_url};
    if via_model || turn.provider.on_device() {
        return None;
    }
    let goes = match (turn.provider, address_of(compatible_url)) {
        (crate::ai::ProviderId::Compatible, Some(at)) if is_local_base_url(compatible_url) => {
            format!("the local server at {at}; the text doesn’t leave this Mac")
        }
        (crate::ai::ProviderId::Compatible, Some(host)) => format!("the text is sent to {host}"),
        (provider, _) => format!("the text is sent to {}", provider.display_name()),
    };
    Some(AskVerbBlocked {
        started: false,
        message: format!("{why} ↵ translates it with {via} instead — {goes}."),
        settings_pane: None,
        offer: Some(via.to_owned()),
    })
}

/// A verb's text, read from where `source` names, behind the same gates as `@clip` and `@vault`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskVerbText {
    pub label: String,
    pub text: String,
    pub chars: usize,
    pub truncated: bool,
}

fn ask_verb_text(store: &Store, source: &AskVerbSource) -> Result<AskVerbText, String> {
    use crate::ai::tools::{clip_text, one_line, retrieval};
    let (label, text, cut) = match source {
        AskVerbSource::Clip { id } => {
            let clip = crate::store::clips::get(store, id)
                .map_err(|e| e.to_string())?
                .ok_or("that clip is no longer in the history")?;
            // The verbs' gate, censused in `tests/privacy.rs`: the panel refuses one too, and
            // this holds against a stale panel or a hand-typed command. Worded unlike every other
            // gate in this file: the census finds each by its text, and a line shared with the
            // preview pane's or `@clip`'s would make their rows point at two places.
            let refused_as_hidden = crate::store::clips::is_secret(&clip);
            if refused_as_hidden {
                return Err(ASK_VERB_HIDDEN.into());
            }
            if crate::capture::secrecy::clip_is_uncertain(&clip) {
                return Err(UNCERTAIN_TO_AI.into());
            }
            if !crate::actions::carries_text(clip.kind) {
                return Err("An image or a file has no text to work on.".into());
            }
            let text = crate::store::clips::plain_text(store, id)
                .map_err(|e| e.to_string())?
                .unwrap_or_else(|| clip.preview_text.clone());
            (retrieval::clip_label(&clip).unwrap_or_else(|| one_line(&clip.preview_text, 60)), text, false)
        }
        AskVerbSource::Note { id } => {
            let note = crate::store::notes::get(store, id).map_err(|e| e.to_string())?.ok_or("that note is gone")?;
            let label = if note.title.trim().is_empty() { one_line(&note.body, 60) } else { note.title.clone() };
            (label, note.body, false)
        }
        AskVerbSource::Vault { id, vault_id, heading } => {
            let vault = crate::vault::shared().ok_or("No Obsidian vault is connected to Dibs.")?;
            if vault.ask_id()? != *vault_id {
                return Err(crate::vault::ask::VAULT_ID_CHANGED.to_owned());
            }
            let found = vault
                .attachment(id, heading.as_deref(), ATTACHMENT_MAX_CHARS)
                .map_err(|error| error.to_string())?;
            let label = match found.heading.as_deref() {
                Some(heading) => format!("{} › {heading}", found.title),
                None => found.title,
            };
            (label, found.text, found.truncated)
        }
        AskVerbSource::Selection => {
            let selection = crate::ai::selection::shared()
                .cached()
                .ok_or("There is no selection to work on — select some text, then open Dibs.")?;
            let label = match &selection.app_name {
                Some(app) => format!("Selection in {app}"),
                None => "Selection".to_owned(),
            };
            (label, selection.text, selection.truncated)
        }
        AskVerbSource::Text { text, label } => (
            label.clone().filter(|l| !l.trim().is_empty()).unwrap_or_else(|| one_line(text, 60)),
            text.clone(),
            false,
        ),
    };
    if text.trim().is_empty() {
        return Err("There is no text to work on.".into());
    }
    let (text, capped) = clip_text(&text, crate::ai::presets::MAX_SOURCE_CHARS);
    Ok(AskVerbText { label, chars: text.chars().count(), text, truncated: cut || capped })
}

/// A verb's turn to a model: the saved provider and model, the verb's instructions alone, and an
/// answer cap that fits it — and, for Apple's on-device model, the characters it is given when
/// that is less than the text (`None` when it is all of it).
///
/// Apple's model reads about 4,096 tokens, instructions, text and answer together, and a rewrite
/// is as long as what it rewrites — so its text is capped where the rewrite still fits
/// (`ON_DEVICE_VERB_TOKENS`) **before** the prompt is made, rather than cut by the budget from the
/// end: the card can then say exactly how much was worked on, and the model never sees a cut
/// marker it would rewrite into the answer.
fn ask_verb_turn(
    ai: &crate::ai::service::AiService,
    conversation_id: String,
    verb: crate::ai::presets::Verb,
    text: &str,
    target: Option<&str>,
    provider: Option<String>,
    model: Option<String>,
) -> Result<(crate::ai::service::Turn, String, Option<usize>), String> {
    use crate::ai::presets::Verb;
    use crate::ai::provider::Message;
    let selection = ai.resolve(provider.as_deref(), model.as_deref()).map_err(|e| e.to_string())?;
    let (text, went) = if selection.provider.on_device() {
        let room = match verb {
            Verb::Summarise => ON_DEVICE_SUMMARY_TOKENS,
            Verb::Rewrite | Verb::Translate => ON_DEVICE_VERB_TOKENS,
        };
        let (prefix, cut) = crate::ai::apple::budget::prefix_within(text, room);
        (prefix, cut.then(|| prefix.chars().count()))
    } else {
        (text, None)
    };
    let via = if selection.provider.on_device() {
        crate::ai::apple::MODEL_NAME.to_owned()
    } else {
        format!("{} · {}", selection.model, selection.provider.display_name())
    };
    // A model that thinks before it answers spends the thinking out of the same cap — Claude and
    // GPT-5 at their own default effort, Gemini 2.5 and 3 (asked to think briefly, `gemini::
    // thinking_ladder`), a local Qwen — so the cap is the answer's room and the thinking's.
    // Apple's model does not think, and its window has to hold the cap.
    //
    // Never past `DEFAULT_MAX_TOKENS`, what every Ask question asks for: a model whose output
    // stops there (gpt-4-turbo, claude-3-haiku, many an OpenAI-compatible server) refuses a
    // request for more with a 400, so the room comes out of what is left under it. A long text's
    // cap is at that ceiling already; an answer the room was too small for ends cut short, said so.
    let cap = verb.max_tokens(text);
    let thinking = if selection.provider.on_device() { 0 } else { VERB_THINKING_ROOM };
    let turn = crate::ai::service::Turn::new(conversation_id, &selection, vec![Message::user(crate::ai::presets::prompt(text))])
        .bare(verb.instructions(target))
        .with_max_tokens((cap + thinking).min(cap.max(crate::ai::provider::DEFAULT_MAX_TOKENS)));
    Ok((turn, via, went))
}

/// What a verb's cap allows a hosted model for thinking first, within `DEFAULT_MAX_TOKENS`: twice
/// Gemini 2.5's low budget (1,024), and more than a rewrite or a summary takes at a model's own
/// default effort.
const VERB_THINKING_ROOM: u32 = 2_048;

/// The most of a text a rewrite or a translation on Apple's model works on: its answer, about as
/// long, must fit in the answer's room (`apple::budget::MAX_RESPONSE_TOKENS`, 1,536) beside it.
const ON_DEVICE_VERB_TOKENS: usize = 1_300;

/// The most of a text a summary on Apple's model works on: the answer is short, so the text may
/// take most of the window.
const ON_DEVICE_SUMMARY_TOKENS: usize = 3_000;

/// A translation made on the Mac: on a thread of its own, then the whole of it as one `ai:delta`
/// and `ai:done` — the events an ask ends with, so the card and `paste_text` treat it as one.
fn ask_verb_on_device(
    translator: Arc<dyn crate::translate::Translator>,
    sink: Arc<dyn crate::ai::service::AiEventSink>,
    turn: crate::ai::service::BlockingTurn,
    conversation_id: String,
    text: AskVerbText,
    from: String,
    into: String,
) -> AskVerbResult {
    use crate::ai::service::TurnOutcome;
    let started = AskVerbStarted {
        started: true,
        title: crate::ai::presets::Verb::Translate.title(Some(&into)),
        via: "On-device translation".to_owned(),
        on_device: true,
        source_label: text.label.clone(),
        chars: text.chars,
        truncated: text.truncated,
    };
    let body = text.text;
    // The caller registered this turn before its final clip authorization. It stays held by the
    // worker through delivery, so a hide or erase closes the output gate.
    let spawned = std::thread::Builder::new().name("dibs-translate".into()).spawn({
        let sink = sink.clone();
        let conversation_id = conversation_id.clone();
        move || {
            let outcome = match translator.translate(&body, &from, &into) {
                Ok(answer) => crate::ai::service::TurnOutcome::Done { answer, usage: None },
                Err(message) => crate::ai::service::TurnOutcome::Failed { answer: String::new(), message, status: None },
            };
            let delivered = turn.complete(|| {
                if let TurnOutcome::Done { answer, .. } = &outcome {
                    sink.delta(&conversation_id, answer);
                }
                sink.finished(&conversation_id, outcome.clone());
            });
            if !delivered {
                // Cancellation already owns the outcome. Deregister before announcing it so an
                // observer that hears the terminal event cannot still find a live translation.
                drop(turn);
                sink.finished(&conversation_id, TurnOutcome::Cancelled { answer: String::new() });
            }
        }
    });
    if let Err(e) = spawned {
        sink.finished(
            &conversation_id,
            TurnOutcome::Failed { answer: String::new(), message: format!("could not start translating: {e}"), status: None },
        );
    }
    AskVerbResult::Started(started)
}

// ─── Favourites, naming, deletion ────────────────────────────────────────────

/// Favourite a clip, or un-favourite it.
///
/// Pinning is not decoration: all three eviction budgets select
/// `WHERE pinned = 0`, so a pin is the only thing that makes a clip survive the
/// user's next 999 copies. That is why naming implies pinning in
/// `clips::set_label`, and why this command exists before any of the polish.
///
/// `pinned` is the state the panel means, and it always sends it (`clipboardIpc.togglePinned`): a
/// press repeated because the first "may still finish" is then the same request, not a second flip
/// (the UI re-check, #9). Without it, the old flip.
#[tauri::command(async)]
pub fn toggle_pin(app: AppHandle, state: State<'_, AppState>, clip_id: String, pinned: Option<bool>) -> Result<Clip, String> {
    answered("toggle_pin", || {
        // One statement, and the clip as it left it (`clips::pin_to`, `clips::toggle_pinned`): off the
        // main thread, a read then a write let two ⌥P at once both pin (final hunt 040 #3).
        let updated = match pinned {
            Some(pinned) => crate::store::clips::pin_to(&state.store, &clip_id, pinned),
            None => crate::store::clips::toggle_pinned(&state.store, &clip_id),
        }
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("clip {clip_id} is gone"))?;

        events::emit_clip_updated(&app, &updated);
        crate::sync::service::tell(&app, || Some(crate::sync::service::pinned(&updated)));
        Ok(updated)
    })
}

/// Give a clip a name — the feature that makes a pinned API token read
/// "Prod deploy token" instead of forty characters of base64.
///
/// The name goes in `meta.label`, deliberately **not** in `pin_alias`.
/// `pin_alias` is specified as a single character invoked with `⌥<letter>`
/// (`contracts.rs`, spec §5.1), and the frontend's `pinAliasLetter` only ever
/// yields one letter — so putting a sentence there would silently cost the clip
/// its ⌥ shortcut and make the contract's own comment false. Naming and
/// shortcut-assignment are two features; they get two fields.
///
/// `None`, empty, or whitespace-only clears the name. One spelling for "no
/// name", because `Option` already provides it and a second would be a bug
/// generator.
#[tauri::command(async)]
pub fn set_clip_label(
    app: AppHandle,
    state: State<'_, AppState>,
    clip_id: String,
    label: Option<String>,
) -> Result<Clip, String> {
    answered("set_clip_label", || {
        let updated = crate::store::clips::set_label(&state.store, &clip_id, label.as_deref())
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("clip {clip_id} is gone"))?;
        // The name is part of what its vector is made of (`recall::worker`).
        {
            use tauri::Manager;
            if let Some(recall) = app.try_state::<Arc<crate::recall::Recall>>() {
                recall.touch_clip(&clip_id);
            }
        }

        events::emit_clip_updated(&app, &updated);
        crate::sync::service::tell(&app, || Some(crate::sync::service::renamed(&updated)));
        Ok(updated)
    })
}

/// Mark a clip secret, or take the mark off.
///
/// "there is still no feature to be able to set a named text clip to a secret or change
/// it back from a secret."
///
/// A toggle expressed as an explicit boolean rather than a `toggle_secret`: the caller is a
/// keyboard chord on a row it can already see the state of, and a blind toggle would flip the
/// wrong way whenever the list the user is looking at is one event behind. `toggle_pin`
/// predated that lesson, and takes the state too now.
///
/// What it does to the stored row — and, importantly, what it does *not* do (this is not
/// encryption at rest) — is in `store::clips::set_secret`.
#[tauri::command(async)]
pub fn set_clip_secret(
    app: AppHandle,
    state: State<'_, AppState>,
    clip_id: String,
    secret: bool,
) -> Result<Clip, String> {
    answered("set_clip_secret", || {
        let updated = crate::store::clips::set_secret(&state.store, &clip_id, secret)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("clip {clip_id} is gone"))?;
        // Its vector goes now, not at the worker's next reconcile (`recall::worker`).
        // Hidden: its vector goes now, not at the worker's next sweep. Shown again: its vector and
        // its image text are made again (`recall::worker`).
        {
            use tauri::Manager;
            if let Some(recall) = app.try_state::<Arc<crate::recall::Recall>>() {
                if secret {
                    recall.forget_clip(&clip_id);
                } else {
                    recall.touch_clip(&clip_id);
                }
            }
        }

        events::emit_clip_updated(&app, &updated);
        crate::sync::service::tell(&app, || Some(crate::sync::service::hidden(&state.store, &updated)));
        Ok(updated)
    })
}

/// Assign a clip its `⌥<letter>` shortcut. The other half of `set_clip_label` —
/// this one is the accelerator, not the name (spec §7.3 lists ⌥+letter aliases
/// as their own parity item).
#[tauri::command(async)]
pub fn set_clip_alias(
    app: AppHandle,
    state: State<'_, AppState>,
    clip_id: String,
    alias: Option<String>,
) -> Result<Clip, String> {
    let updated = crate::store::clips::set_alias(&state.store, &clip_id, alias.as_deref())
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("clip {clip_id} is gone"))?;

    events::emit_clip_updated(&app, &updated);
    crate::sync::service::tell(&app, || Some(crate::sync::service::aliased(&updated)));
    Ok(updated)
}

/// Delete one clip — ⌥⌫.
///
/// Into the delete window (`store::trash`), where ⌘Z can put it back for
/// `clipboard.keepDeletedForDays`; a hidden clip is erased, row and blobs, at once.
/// Either way the bytes leave the disk: now, or when the window's purge runs. A
/// delete that only stopped unlinking would be the shape of Maccy's 10 GB complaint,
/// and one that never erased would be its DL-07.
const HIDDEN_DELETE_CONFIRMATION_REQUIRED: &str = "hidden clip deletion requires confirmation";

#[tauri::command(async)]
pub fn delete_clip(
    app: AppHandle,
    state: State<'_, AppState>,
    clip_id: String,
    hidden_confirmed: Option<bool>,
) -> Result<DeleteOutcome, String> {
    // The hash first: a hidden clip's row is erased by the delete, and the tombstone names it.
    let hashes = crate::sync::service::hashes_of(&state.store, std::slice::from_ref(&clip_id));
    let report = match crate::store::clips::delete_checked(
        &state.store,
        &clip_id,
        hidden_confirmed == Some(true),
    ) {
        Err(crate::store::StoreError::HiddenDeleteConfirmationRequired) => {
            return Err(HIDDEN_DELETE_CONFIRMATION_REQUIRED.to_owned());
        }
        result => result.map_err(|e| e.to_string())?,
    };

    if report.removed() > 0 {
        events::emit_clip_removed(&app, &clip_id);
        crate::sync::service::deleted(&app, hashes);
    }
    Ok(DeleteOutcome::of(
        &report,
        crate::store::trash::keep_days(&state.settings),
    ))
}

/// The full-resolution image for the preview pane, as a data URL.
///
/// Separate from the 48 px thumbnail in `meta.thumbnail` on purpose. That one is
/// bounded at 16 KiB precisely because it is carried in `meta_json` for *every*
/// row of every `list_clips` — re-serialised on each search keystroke. The
/// preview wants real pixels, and it wants them for exactly one clip, so it asks
/// for them separately rather than making the list pay.
///
/// `Ok(None)` when the clip has no image flavour: an image-only preview of a text
/// clip is not an error.
#[tauri::command]
pub fn get_clip_image(state: State<'_, AppState>, clip_id: String) -> Result<Option<String>, String> {
    clip_image_data_url(&state.store, &clip_id)
}

/// [`get_clip_image`]'s whole decision, reachable without a running app.
///
/// Split out so the gate below can be held by a test. `privacy.rs`'s census recorded this
/// command for weeks as the one read of a hidden clip's contents that **nothing** gated, and
/// its `held_by` column said `NOTHING` — a gate nothing asserts is the same defect one step
/// later, so the gate and the test arrive together.
pub fn clip_image_data_url(store: &Store, clip_id: &str) -> Result<Option<String>, String> {
    let Some((uti, bytes)) = clip_image_bytes(store, clip_id)? else {
        return Ok(None);
    };
    let mime = mime_for_uti(&uti);
    Ok(Some(format!(
        "data:{mime};base64,{}",
        crate::actions::codec::encode_base64_bytes(&bytes)
    )))
}

/// The one image an image clip shows, as `(uti, bytes)` — what the preview pane paints and
/// what *Save image as…* writes, so the two cannot disagree about which picture it is, and
/// so the gate on a hidden clip below covers both.
pub fn clip_image_bytes(store: &Store, clip_id: &str) -> Result<Option<(String, Vec<u8>)>, String> {
    let clip = match crate::store::clips::get(store, clip_id).map_err(|e| e.to_string())? {
        Some(clip) => clip,
        None => return Ok(None),
    };

    // **The gate on a clip the user hid.** `DIBS-111` criterion 10: every read of a clip's
    // contents that reaches a surface is gated on `meta.secret`. This one is the
    // full-resolution original, fetched for exactly one clip, and the pane paints it — so
    // marking a screenshot of a password vault drew a lock on the row and the picture in the
    // pane.
    //
    // Here rather than at the two render sites, for the reason the opener guard gives: it is a
    // property of what the read *is*, not of one caller, and a second caller gets it for free.
    // `Ok(None)` and not an error because the command's own contract above says `Ok(None)` is
    // what "no image for you" means, and a hidden clip is not a failure.
    //
    // It does **not** close the 48 px `meta.thumbnail`, which survives marking by design
    // (`DIBS-111` criterion 9) and is painted by `ClipPreview.tsx` outside its own `secret ?`
    // ternary. That is a separate leak in a file this change does not touch.
    if crate::store::clips::is_secret(&clip) {
        return Ok(None);
    }

    // The first image flavour in the copy's order — the order `extract_meta` drew the row's
    // thumbnail from — except that a screenshot's 17 MB TIFF gives way to its PNG, the same
    // picture (`capture::rebuild::image_to_show`).
    let Some(flavor) = crate::capture::rebuild::image_to_show(&clip.flavors, shown_image_uti)
    else {
        return Ok(None);
    };

    let bytes = read_flavor_bytes(store, clip_id, &flavor.uti).map_err(|e| e.to_string())?;
    Ok(bytes.map(|bytes| (flavor.uti.clone(), bytes)))
}

/// Whether a flavour is one [`clip_image_bytes`] will hand out — the preview pane's picture,
/// and what *Save image as…* can write. Public so the verb is offered only on a clip this
/// read can serve (`actions::save`), rather than offered and then failing.
pub fn shown_image_uti(uti: &str) -> bool {
    uti.starts_with("public.") && is_image_uti(uti)
}

fn is_image_uti(uti: &str) -> bool {
    matches!(
        uti,
        "public.png" | "public.jpeg" | "public.tiff" | "public.heic" | "com.compuserve.gif"
    )
}

fn mime_for_uti(uti: &str) -> &'static str {
    match uti {
        "public.jpeg" => "image/jpeg",
        "public.tiff" => "image/tiff",
        "public.heic" => "image/heic",
        "com.compuserve.gif" => "image/gif",
        _ => "image/png",
    }
}

/// One flavour's bytes, inline or from disk.
fn read_flavor_bytes(
    store: &Store,
    clip_id: &str,
    uti: &str,
) -> Result<Option<Vec<u8>>, String> {
    let conn = store.conn();
    let mut stmt = conn
        .prepare("SELECT inline_blob, file_path FROM clip_flavors WHERE clip_id = ?1 AND uti = ?2")
        .map_err(|e| e.to_string())?;
    let mut rows = stmt
        .query(rusqlite::params![clip_id, uti])
        .map_err(|e| e.to_string())?;

    let Some(row) = rows.next().map_err(|e| e.to_string())? else {
        return Ok(None);
    };

    let inline: Option<Vec<u8>> = row.get(0).map_err(|e| e.to_string())?;
    let path: Option<String> = row.get(1).map_err(|e| e.to_string())?;

    match (inline, path) {
        (Some(bytes), _) => Ok(Some(bytes)),
        (None, Some(path)) => std::fs::read(&path)
            .map(Some)
            .map_err(|e| format!("blob unreadable: {e}")),
        (None, None) => Ok(None),
    }
}

// ─── ⌘K action panel ─────────────────────────────────────────────────────────

/// One clip by id — the ⌘K panel's noun.
///
/// The panel is opened on a specific clip and must keep acting on *that* clip
/// even as the list reorders underneath it, so it resolves by id rather than
/// holding the row it was opened from.
///
/// An absent clip is an error rather than `Ok(None)`: unlike a list, this is
/// asked for a clip the caller believes in, and a silent `null` would leave the
/// panel showing actions with no noun to apply them to.
#[tauri::command(async)]
pub fn get_clip(state: State<'_, AppState>, id: String) -> Result<Clip, String> {
    crate::store::clips::get(&state.store, &id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("clip {id} is gone"))
}

// NOTE: there is deliberately no `list_action_usage` / `record_action_use`.
//
// Frecency is read and written entirely inside `list_actions` / `run_action`,
// because ranking lives in Rust — `applies_to` is arbitrary Rust that cannot
// cross IPC, so a client-side ranking would always be working from less
// information. A frontend `record_action_use` would additionally double-count
// every run against `run_action`'s own record. Both calls are best-effort on the
// client and degrade to an empty list, which is the correct outcome for a ranking
// path that is no longer authoritative.

/// A file noun as the webview named it, with the folders it may not be in. No `Debug`: it holds
/// the raw path, and nothing should be able to print it (`FileNoun`'s own `Debug` says why).
#[derive(Clone, Copy)]
struct FileArg<'a> {
    path: &'a str,
    own_folders: &'a [std::path::PathBuf],
}

/// Dibs's own folders, which no file verb may act on (`FileNoun::from_wire`): the history,
/// settings, blobs and sidecar databases (`app_config_dir`, and the data folders Tauri names
/// beside it, which on macOS are the same folder), the caches (`vault-index.db`), and the
/// diagnostic log. Asked of Tauri's own resolver rather than spelled out, so the folders this
/// refuses are the folders the app actually writes.
fn dibs_own_folders(webview: &tauri::Webview) -> Vec<std::path::PathBuf> {
    use tauri::Manager;
    let paths = webview.path();
    let state = webview.state::<AppState>();
    own_folders_from(
        [
            paths.app_config_dir(),
            paths.app_data_dir(),
            paths.app_local_data_dir(),
            paths.app_cache_dir(),
        ]
        .into_iter()
        .filter_map(Result::ok)
        // The history's folder as `data_dir` names it, listed once with the folders above.
        .chain(paths.app_config_dir().map(|dir| crate::data_dir::own_folders(&dir)).unwrap_or_default())
        // Dibs Sync's folders, as Settings › Sync has them now (`sync::service::own_folders`).
        .chain(crate::sync::service::own_folders(
            crate::sync::service::icloud_root(paths.home_dir().ok().as_deref()).as_deref(),
            &state.settings,
        )),
        paths.home_dir().ok().as_deref(),
    )
}

/// [`dibs_own_folders`]' judgement, apart from the `Webview` a unit test cannot build:
/// the app's folders, the diagnostic log's beside them, each once.
pub(crate) fn own_folders_from(
    app_folders: impl IntoIterator<Item = std::path::PathBuf>,
    home: Option<&std::path::Path>,
) -> Vec<std::path::PathBuf> {
    let mut own: Vec<std::path::PathBuf> = app_folders.into_iter().collect();
    own.extend(crate::diagnostics::default_log_dir(home));
    own.sort();
    own.dedup();
    own
}

/// A file noun's path and Dibs's own folders, accepted from the panel's page and no other.
///
/// The same gate as the `files_*` commands (`require_panel`): a file noun is a path the
/// clipboard panel's field found, and no other page has a file row to name one from — Ask's
/// draws model output, which must not be able to point a verb at the disk. Nothing is asked
/// of Tauri's path resolver when there is no file, so a call without one is the call it was.
fn file_request(
    webview: &tauri::Webview,
    file_path: Option<String>,
) -> Result<Option<(String, Vec<std::path::PathBuf>)>, String> {
    let Some(path) = file_path else { return Ok(None) };
    require_panel(webview.label())?;
    Ok(Some((path, dibs_own_folders(webview))))
}

impl<'a> FileArg<'a> {
    fn of(request: &'a Option<(String, Vec<std::path::PathBuf>)>) -> Option<Self> {
        request.as_ref().map(|(path, own_folders)| FileArg { path, own_folders })
    }
}

/// How much of a clip's text an action context carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClipText {
    /// All of it, for a run: a transform works on the full text, never the preview.
    Full,
    /// None, for a verdict. `Action::applies_to` judges the `Clip` row, and the ranking
    /// reads the clip's kind and the query; nothing that decides what the palette offers
    /// reads the text. `list_actions` used to read it anyway — the whole of it, megabytes
    /// for a large clip, in a sync command, which Tauri runs on the main thread — and
    /// threw it away.
    Unread,
}

/// Build the context an action runs in.
///
/// One place, because `list_actions` and `run_action` must agree exactly: if the
/// palette ranks against a context with a clip and the run uses one without, an
/// action can be offered and then refuse itself. `applies_to` is consulted on
/// both sides from the same inputs — the clip row, which both read; only the run
/// reads the text as well (`ClipText`).
///
/// `Grants::none()` is deliberate. Every registered built-in is a pure text
/// transform needing no permission, so nothing is granted until there is a
/// consent flow to grant it — a `needs`-carrying action refuses rather than
/// silently acquiring capability.
fn action_context(
    store: &Store,
    apps: &crate::actions::apps::AppCatalog,
    clip_id: Option<&str>,
    app_id: Option<&str>,
    file: Option<FileArg<'_>>,
    query: &str,
    text: ClipText,
) -> Result<crate::actions::ActionContext, String> {
    use crate::actions::ActionContext;

    // A file noun: the one noun named by a path from the webview, so it is *checked* here
    // rather than resolved — absolute, no `..`, there, and not one of Dibs's own files
    // (`FileNoun::from_wire`). Alone, too: one context with a file and a clip would be a verb
    // list for neither, and a caller that sends both has a bug worth hearing about.
    if let Some(file) = file {
        if clip_id.is_some() || app_id.is_some() {
            return Err("A verb acts on one thing at a time: a file, an application or a clip.".into());
        }
        let noun = crate::actions::FileNoun::from_wire(file.path, file.own_folders)
            .map_err(|refusal| refusal.to_string())?;
        return Ok(ActionContext::for_file(noun).with_query(query));
    }

    // An application noun, resolved **by id against the catalogue** — never from a path
    // sent over the wire. That is the whole boundary: `app.trash` moves a directory to
    // the Trash, and the set of directories it can be pointed at must be the set the
    // launcher itself found under the configured search paths. A `path` parameter here
    // would let the webview name `~/Documents`.
    if let Some(id) = app_id {
        let app = apps
            .noun(id)
            .ok_or_else(|| format!("no application with id '{id}'"))?;
        return Ok(ActionContext::for_app(app).with_query(query));
    }

    let Some(id) = clip_id else {
        return Ok(ActionContext::for_query(query));
    };

    let clip = crate::store::clips::get(store, id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("clip {id} is gone"))?;

    // The FULL text, never `preview_text`. A hash of a truncation is
    // indistinguishable from a correct hash, and reformatting a cut-off document
    // fails on valid input.
    let text = match text {
        ClipText::Full => crate::store::clips::plain_text(store, id)
            .map_err(|e| e.to_string())?
            .unwrap_or_default(),
        ClipText::Unread => String::new(),
    };

    Ok(ActionContext::for_clip(clip, text).with_query(query))
}

/// The palette minus any verb it must hold back right now — today, the `ai.*` verbs
/// while Ask AI is off ([`crate::ai::withholds_verb`]).
///
/// Applied to both of `list_actions`' answers, the catalogue and the ranked list,
/// because the panel fetches the first and narrows it locally: filtering only the
/// ranked path would leave "Ask AI about this" in the list the user actually sees.
fn withhold_verbs(
    actions: Vec<crate::actions::ranking::RankedAction>,
    settings: &crate::settings::Settings,
) -> Vec<crate::actions::ranking::RankedAction> {
    let mut actions = actions;
    actions.retain(|action| {
        !crate::ai::withholds_verb(settings, &action.id) && !crate::shell::withholds_verb(settings, &action.id)
    });
    actions
}

/// Refuse to run a verb the palette is holding back, with a message that says why.
///
/// The palette not offering it is the user-facing half; this is the half that holds
/// against a stale catalogue, a recorded frecency row or a hand-typed `run_action`.
fn refuse_withheld_verb(id: &str, settings: &crate::settings::Settings) -> Result<(), String> {
    if crate::ai::withholds_verb(settings, id) {
        return Err(crate::ai::provider::AiError::Disabled.to_string());
    }
    if crate::shell::withholds_verb(settings, id) {
        return Err(crate::shell::ShellError::Disabled.to_string());
    }
    Ok(())
}

/// The ⌘K palette: every action that applies, already ordered.
///
/// The returned order **is** the answer — `score` rides along for a debug view,
/// not for the UI to sort on. Ranking lives in Rust because `applies_to` is
/// arbitrary Rust that cannot cross IPC, so any client-side reordering would be
/// working from strictly less information.
/// Called two ways, and both are legitimate:
///
/// - **No arguments** — the catalog. The panel fetches once on open and then
///   narrows locally as the user types, because ranking every keystroke over IPC
///   would put a round trip between the key and the list. Every descriptor
///   carries `appliesToKinds` so that local narrowing is honest.
/// - **With a clip and/or a filter** — the ranked answer, `applies_to` applied
///   for real, for a caller that wants Rust's full judgement.
///
/// Optional arguments rather than two commands because the two differ only in how
/// much context the caller has, and a second command would need the same body
/// with a different name.
///
/// `file_path` is the File noun (`ActionKind::File`), from the panel's page only and checked
/// before anything is offered for it (`action_context`, `FileNoun::from_wire`).
///
/// `async`, so it runs off the main thread: checking a file noun is a `realpath` and a `stat`
/// of every folder above it, and on a network volume or a cloud folder one of those can wait.
#[tauri::command(async)]
pub fn list_actions(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    clip_id: Option<String>,
    app_id: Option<String>,
    file_path: Option<String>,
    query: Option<String>,
    filter: Option<String>,
) -> Result<Vec<crate::actions::ranking::RankedAction>, String> {
    let now = std::time::SystemTime::now();
    let file = file_request(&webview, file_path)?;

    // No context at all means the catalog. Going through `rank_descriptors` here
    // would filter to a query context and silently drop every clip action, which
    // is exactly what made the panel come back empty.
    if clip_id.is_none() && app_id.is_none() && file.is_none() && query.is_none() && filter.is_none() {
        // The catalogue fetch is the one call per panel open, so it is the right
        // place to notice a stale application list — and the wrong place to wait
        // for one. The refresh goes to its own thread; this open uses whatever is
        // already there and the next keystroke picks up the new set.
        //
        // The same call `list_apps` makes, and one method rather than this block
        // written twice: a palette open and a Launcher open can land together, and
        // two copies of "if stale, spawn" start two walks of the same disk.
        state.apps.refresh_if_stale(now);

        // Registry-only, deliberately. Applications reach the palette only through
        // the ranked path below, because "show applications once something is
        // typed" is a membership rule and this fetch has no filter to apply it to.
        // Six hundred apps in a payload the panel fetches whole would also hand
        // their ordering to a client that cannot see `applies_to`.
        return Ok(withhold_verbs(
            crate::actions::ranking::catalog_descriptors(
                &state.actions,
                state.frecency.as_ref(),
                now,
            ),
            &state.settings,
        ));
    }

    let query = query.unwrap_or_default();
    let ctx = action_context(
        &state.store,
        &state.apps,
        clip_id.as_deref(),
        app_id.as_deref(),
        FileArg::of(&file),
        &query,
        ClipText::Unread,
    )?;
    Ok(withhold_verbs(
        crate::actions::ranking::rank_descriptors_all(
            &state.actions,
            // The applications, and the Shortcuts as verbs on a clip (`shortcuts::catalog`).
            &crate::shortcuts::catalog::Both(state.apps.as_ref(), &crate::shortcuts::commands::verbs(&webview)),
            &ctx,
            &filter.unwrap_or_default(),
            state.frecency.as_ref(),
            now,
        ),
        &state.settings,
    ))
}

fn finish_action_delivery(
    result: crate::contracts::ActionResult,
    record_use: impl FnOnce(),
) -> Result<crate::contracts::ActionResult, String> {
    if matches!(
        result,
        crate::contracts::ActionResult::Toast {
            variant: crate::contracts::ToastVariant::Error,
            ..
        }
    ) {
        return Ok(result);
    }
    record_use();
    Ok(result)
}

/// Run one action and report what it produced.
///
/// Usage is recorded only on success, which is why it happens here rather than
/// inside `Registry::run`: teaching the ranking to promote an action that just
/// failed would make a broken action climb the palette every time someone
/// retried it.
///
/// `NewClip` and `ReplaceClip` are inserted synchronously through the one direct-record helper.
/// Their ancestry commits with the row under the secrecy-transition lock; a later pasteboard copy
/// is suppress-only. The command therefore returns success only after the row exists.
///
/// `file_path` is the File noun, gated and checked exactly as in [`list_actions`].
#[tauri::command]
pub async fn run_action(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    id: String,
    clip_id: Option<String>,
    app_id: Option<String>,
    file_path: Option<String>,
    query: String,
) -> Result<crate::contracts::ActionResult, String> {
    let file = file_request(&webview, file_path)?;
    refuse_withheld_verb(&id, &state.settings)?;
    // A shortcut runs from the clipboard panel's page alone, as the field's runs do
    // (`shortcuts::deliver::refuse_off_the_panel`).
    crate::shortcuts::deliver::refuse_off_the_panel(webview.label(), &id)?;

    // Resolve across the registry *and* the app catalogue, then take the grants
    // from whichever provided the action.
    //
    // The grant must not go on the context. `ActionSource::grants` exists exactly
    // so that permitting the launcher to start applications does not also hand
    // `Shell` to the next *registry* action that declares it — `json.jq` runs an
    // arbitrary binary over clipboard content, and it must stay refused until
    // there is a consent flow of its own. `actions` has a test named for that:
    // `a_registry_action_never_inherits_a_capability_granted_for_a_source`.
    // Each source resolved on its own, so each action gets its own source's grant and no other's
    // (`shortcuts::catalog::Both` grants nothing, so it can never be resolved through).
    let resolved = crate::actions::resolve(&state.actions, state.apps.as_ref(), &id)
        .or_else(|| crate::actions::resolve(&state.actions, &crate::shortcuts::commands::verbs(&webview), &id))
        .ok_or_else(|| format!("no action with id '{id}'"))?;

    // The `system.*` verbs that spawn a helper declare `Permission::Shell`, and `resolve`
    // hands every registry action `Grants::none()` — so without this the seven of them
    // refuse themselves. Scoped to the namespace on purpose rather than granted to the
    // registry at large: a future `json.jq`, which runs an arbitrary binary over clipboard
    // content, must stay refused until it has a consent flow of its own. That is what
    // `a_registry_action_never_inherits_a_capability_granted_for_a_source` is about, and it
    // still holds.
    let grants = if id.starts_with("system.") {
        crate::actions::system::grants()
    } else if id.starts_with("obsidian.") {
        // The vault root and nothing else, for the vault's own verbs (`actions::obsidian`).
        crate::vault::shared()
            .map(|vault| crate::actions::obsidian::grants(&vault))
            .unwrap_or_default()
    } else {
        resolved.grants
    };
    let ctx = action_context(
        &state.store,
        &state.apps,
        clip_id.as_deref(),
        app_id.as_deref(),
        FileArg::of(&file),
        &query,
        ClipText::Full,
    )?
    .with_grants(grants);

    // A shortcut can run for minutes; what the user copies meanwhile is not overwritten by its
    // result (`shortcuts::deliver`).
    let copied_at_start = crate::shortcuts::catalog::shortcut_id(&id).map(|_| state.clipboard.change_count());
    let result = crate::actions::run_checked(resolved.action.as_ref(), &ctx)
        .await
        .map_err(|e| e.to_string())?;

    // Made from a clip — a transform, a shortcut's output on it: direct insertion below receives
    // that source id and commits its sync/privacy inheritance with the row. A file's contents are
    // not a clip, so a file verb's new clip is ordinary.
    use tauri::Manager;
    // Where a large result's bytes go — the capture poller's own folder. Not found, it is an error
    // said, never the current folder (`deliver::history_folder`).
    let blobs = crate::shortcuts::deliver::history_folder(crate::data_dir::current(&webview));
    let source_clips: Vec<String> = clip_id.iter().cloned().collect();
    let (result, recorded) = crate::shortcuts::deliver::deliver(
        result,
        crate::shortcuts::deliver::DeliveryOrigin::new(copied_at_start, &source_clips),
        state.clipboard.as_ref(),
        state.focused_app.as_ref(),
        &state.store,
        &state.settings,
        blobs.as_deref().map_err(String::as_str),
    )?;
    if let Some(recorded) = recorded {
        announce_new_clip(webview.app_handle(), &state.store, recorded);
    }
    finish_action_delivery(result, || {
        crate::actions::ranking::record_use(
            state.frecency.as_ref(),
            resolved.action.as_ref(),
            &ctx,
            std::time::SystemTime::now(),
        );
    })
}

// ─── Stacks ──────────────────────────────────────────────────────────────────

/// The stack after an event, plus what that event asked the shell to do.
///
/// Both halves are returned because the UI needs them for different things: the
/// state drives the badges, the effect drives the toast. Deriving one from the
/// other would mean re-deciding "what just happened" from "where we ended up",
/// and `Mark` versus `Unmark` are indistinguishable that way.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StackApplied {
    pub state: crate::stacks::StackState,
    pub effect: crate::stacks::StackEffect,
}

/// Serializes every mutating stack command across the preview, clipboard effect, and commit.
///
/// Drain and join run on Tauri's worker runtime, so AppKit no longer serializes them with mark and
/// clear for us. This guard preserves the one-at-a-time behavior without holding the stack's own
/// state mutex while a clipboard write waits.
static STACK_TRANSITIONS: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn stack_transition() -> std::sync::MutexGuard<'static, ()> {
    STACK_TRANSITIONS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[tauri::command]
pub fn stack_state(state: State<'_, AppState>) -> crate::stacks::StackState {
    state.stacks.state()
}

#[tauri::command(async)]
pub fn stack_mark(state: State<'_, AppState>, clip_id: String) -> StackApplied {
    let _transition = stack_transition();
    let (next, effect) = state.stacks.apply(crate::stacks::StackEvent::Mark(clip_id));
    StackApplied {
        state: next,
        effect,
    }
}

#[tauri::command(async)]
pub fn stack_clear(state: State<'_, AppState>) -> StackApplied {
    let _transition = stack_transition();
    let (next, effect) = state.stacks.apply(crate::stacks::StackEvent::Clear);
    StackApplied {
        state: next,
        effect,
    }
}

/// Apply one stack event after its clipboard effect succeeds.
///
/// Drain and join run on Tauri's worker runtime because loading clip bodies can wait for the one
/// history connection. Keeping the write outside the stack mutex lets the UI read the still-
/// retryable state while a slow capture finishes.
fn apply_stack_with_write(
    stacks: &crate::stacks::Stacks,
    event: crate::stacks::StackEvent,
    write: impl FnOnce(&crate::stacks::StackEffect) -> Result<(), String>,
) -> Result<StackApplied, String> {
    let _transition = stack_transition();
    let (_, preview) = stacks.state().apply(event.clone());
    write(&preview)?;
    let (next, effect) = stacks.apply(event);
    debug_assert_eq!(effect, preview, "the serialized stack changed before commit");
    Ok(StackApplied {
        state: next,
        effect,
    })
}

/// `⌘⇧V` — paste the next pending item and advance the cursor.
#[tauri::command(async)]
pub fn stack_drain_next(state: State<'_, AppState>) -> Result<StackApplied, String> {
    apply_stack_with_write(
        &state.stacks,
        crate::stacks::StackEvent::DrainNext,
        |effect| {
            if let crate::stacks::StackEffect::Paste { id, .. } = effect {
                let collected = collect_clip_texts(&state.store, std::slice::from_ref(id))?;
                write_text_to_clipboard(
                    &state,
                    &collected.texts.join(""),
                    std::slice::from_ref(id),
                )?;
            }
            Ok(())
        },
    )
}

/// `⌥⌘V` — join everything still pending and spend the stack.
#[tauri::command(async)]
pub fn stack_join(
    state: State<'_, AppState>,
    separator: Option<String>,
) -> Result<StackApplied, String> {
    // The separator arrives already unescaped by the caller, or falls back to the
    // module's default. `unescape_separator` is applied where the *setting* is
    // read, not here, so a literal backslash-n passed by an API client stays
    // literal.
    let separator =
        separator.unwrap_or_else(|| crate::stacks::DEFAULT_JOIN_SEPARATOR.to_owned());
    apply_stack_with_write(
        &state.stacks,
        crate::stacks::StackEvent::Join { separator },
        |effect| {
            if let crate::stacks::StackEffect::Join { ids, separator } = effect {
                let collected = collect_clip_texts(&state.store, ids)?;
                write_text_to_clipboard(
                    &state,
                    &crate::stacks::join_texts(&collected.texts, separator),
                    ids,
                )?;
            }
            Ok(())
        },
    )
}

/// Every clip's full text, in the order given, skipping any that has none.
///
/// Skipping rather than failing: a stack whose third item was an image should
/// still join the other four. A hard error would lose the whole stack to one
/// unjoinable member, and the stack is already spent by then.
struct CollectedStackText {
    texts: Vec<String>,
}

fn collect_clip_texts(store: &Store, ids: &[String]) -> Result<CollectedStackText, String> {
    let mut texts = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(text) = crate::store::clips::plain_text(store, id).map_err(|e| e.to_string())? {
            texts.push(text);
        }
    }
    Ok(CollectedStackText { texts })
}

/// Put text on the clipboard as Dibs's own write. Its source ids, rather than an earlier secrecy
/// verdict, reach `self_write` so the hide check and pasteboard write are one critical section.
fn clipboard_text_flavors(text: &str) -> Vec<(String, Vec<u8>)> {
    vec![(crate::capture::classify::UTI_TEXT.to_owned(), text.as_bytes().to_vec())]
}

fn write_text_to_clipboard(state: &AppState, text: &str, source_clips: &[String]) -> Result<(), String> {
    crate::self_write::write_on_main_thread(
        &state.store,
        state.clipboard.as_ref(),
        &clipboard_text_flavors(text),
        crate::self_write::WriteProvenance::from_clips(source_clips),
    )
    .map_err(|e| e.to_string())
}

// ─── Query latching ──────────────────────────────────────────────────────────
//
// Three commands over `store::latch`: learn, read, forget. The middle one is the
// only interesting shape.
//
// `list_query_latches` returns an **ordinal rank per target and no score**, and that
// is a deliberate constraint on the caller rather than a convenience. The same bug is
// open in three shipping competitors — Sol #315, Cerebro #313 (since May 2017),
// Kunkun #131 — and in every case it is a learned signal compared *before* the match
// score, so one historical pick outranks every exact prefix match forever: typing
// `cal` puts "Cap" above Calendar. Naive learning is worse than no learning.
//
// So the caller decides its match tiers first and uses `rank` only to order rows
// inside one tier. There is nothing on the wire it could add to a fuzzy score,
// because a number that can be added is a number that can jump a tier.
//
// Recording is a separate command rather than folded into `paste_clip` and
// `run_action`, unlike `record_action_use` — which is deliberately unregistered
// because `run_action` already records it. A latch needs the *query the row was
// chosen from*, and only the webview knows that: by the time Rust is asked to paste a
// clip, the search field is not part of the request.

/// Learn that `query` led to this target being chosen.
///
/// `false` when there was nothing to learn — an empty query, or an empty id. Reported
/// rather than swallowed so a caller is not told a latch exists where none does.
#[tauri::command]
pub fn record_query_choice(
    state: State<'_, AppState>,
    query: String,
    kind: crate::store::latch::LatchTargetKind,
    id: String,
) -> Result<bool, String> {
    crate::store::latch::record(&state.store, &query, kind, &id).map_err(|e| e.to_string())
}

/// The learned preferences relevant to `query`, most preferred first.
///
/// One call per query rather than one per candidate row: the containment rule means a
/// query inherits from every prefix of itself, so a per-row lookup would be one query
/// per row per keystroke.
#[tauri::command]
pub fn list_query_latches(
    state: State<'_, AppState>,
    query: String,
    limit: Option<u32>,
) -> Result<Vec<crate::store::latch::LatchedTarget>, String> {
    // Twenty, because that is roughly what a list shows: a latch on the
    // twenty-first-most-likely target for a query cannot change what the user sees.
    crate::store::latch::latched_for(&state.store, &query, limit.unwrap_or(20))
        .map_err(|e| e.to_string())
}

/// Forget what one query learned. Returns how many preferences went.
///
/// The escape hatch, and it is load-bearing: Raycast ships "Reset Ranking" per row
/// because one mis-aimed ↵ teaches the wrong answer, and a learned ranking with no way
/// to unlearn it is a permanent wrong answer the user can neither explain nor fix.
/// Scoped to the exact query — see `store::latch::clear` for why it deliberately does
/// not also clear the prefixes that query inherits from.
#[tauri::command]
pub fn clear_query_latches(state: State<'_, AppState>, query: String) -> Result<u32, String> {
    crate::store::latch::clear(&state.store, &query).map_err(|e| e.to_string())
}

// ─── Updates (`src/updates/`) ────────────────────────────────────────────────────────────────
//
// Four commands over one managed `Arc<Updates>`, which `lib.rs` manages on macOS only. Elsewhere
// Tauri answers each of these with "state not managed", which the surface's hooks treat as
// "this build has no updater" and draw nothing for — the same silence-on-absence rule
// `useDatabaseRecovery` follows.

/// What the updater knows, for About and the hub's banner.
#[tauri::command]
pub fn update_status(
    updates: State<'_, Arc<crate::updates::Updates>>,
) -> crate::updates::UpdateStatus {
    updates.status()
}

/// The About panel's "Check for updates". Never an `Err` for a failed check — that is a state
/// the status carries, and a rejected promise would turn it into a toast.
#[tauri::command]
pub async fn check_for_updates(
    updates: State<'_, Arc<crate::updates::Updates>>,
) -> Result<crate::updates::UpdateStatus, String> {
    Ok(updates.check(crate::updates::Trigger::Manual).await)
}

/// "Restart to update": download, verify and install — the old copy moved aside — then hand
/// over to the new version through `instance::hand_over`, the only way Dibs restarts, with the
/// moved-aside copy as the build to come back to if the new one never reports capturing. Returns
/// only if something failed, and by then the failure is on the banner.
#[tauri::command]
pub async fn install_update(
    app: AppHandle,
    updates: State<'_, Arc<crate::updates::Updates>>,
) -> Result<(), String> {
    let updates = updates.inner().clone();
    let installed = updates.install().await.map_err(|failure| format!("{failure:?}"))?;

    #[cfg(target_os = "macos")]
    {
        let reason = format!("installed Dibs {}", installed.version);
        if let Err(e) = crate::instance::hand_over(&app, crate::updates::update_handover(&installed, &reason)) {
            // Every way the handover can refuse — already under way, the waiter would not
            // start, a bundle it would not accept — leaves the new version on disk and this
            // process, the old one, running. Quitting and reopening finishes the job, and the
            // banner says exactly that (`InstallFailure::Relaunch`).
            let detail = e.to_string();
            updates.record_install_failure(crate::updates::InstallFailure::Relaunch, detail.clone());
            return Err(detail);
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (app, installed);
    Ok(())
}

/// "Later" on the banner: hide it for the version on offer, until the next launch.
#[tauri::command]
pub fn dismiss_update(
    updates: State<'_, Arc<crate::updates::Updates>>,
) -> crate::updates::UpdateStatus {
    updates.dismiss()
}

// ─── Screenshots stored twice ────────────────────────────────────────────────

/// Settings › Storage: screenshots stored as a PNG and a TIFF of one picture, from before a copy's
/// TIFF was rebuilt rather than stored (`capture::rebuild`), and the most reclaiming them gives
/// back. `async`, and the read on a blocking thread, because it reads every TIFF clip's meta.
#[tauri::command]
pub async fn screenshots_stored_twice(
    state: State<'_, AppState>,
) -> Result<crate::store::reclaim::StoredTwice, String> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || crate::store::reclaim::stored_twice(&store))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

/// Settings › Storage's "Reclaim", which asks first (`ReclaimRow.tsx`): keep each screenshot's PNG
/// alone where its TIFF is exactly the PNG's rebuild, a clip at a time (`store::reclaim` says what
/// it touches and in what order). Off the main thread — a Retina screenshot's check is tens of
/// milliseconds of AppKit, and a history holds hundreds.
///
/// `clip:updated` for each clip it changed, so a panel already open lists its types truthfully.
#[tauri::command]
pub async fn reclaim_screenshots(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<crate::store::reclaim::Reclaimed, String> {
    let (store, clipboard) = (state.store.clone(), state.clipboard.clone());
    let report = tokio::task::spawn_blocking(move || {
        crate::store::reclaim::reclaim(&store, clipboard.as_ref())
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;
    for id in &report.ids {
        if let Ok(Some(clip)) = crate::store::clips::get(&state.store, id) {
            events::emit_clip_updated(&app, &clip);
        }
    }
    let done = report.reclaimed;
    tracing::info!(
        "screenshots reclaimed: {} ({} bytes of TIFF); {} kept with their TIFF, {} skipped",
        done.clips,
        done.bytes,
        done.kept,
        done.skipped
    );
    Ok(done)
}

// ─── Recall (`recall/`, `next`'s G5) ─────────────────────────────────────────

/// The All list's "by meaning" group: the history searched by words, meaning, and plain date and
/// app words ("yesterday", "from Slack") — `recall::hybrid` — and the vault's notes by meaning.
/// Off the main thread: the query is embedded and every vector is scanned.
///
/// Meaning is used only while `recall.semantic` is on; the words and filters answer either way.
#[tauri::command(async)]
pub fn semantic_search(
    state: State<'_, AppState>,
    recall: State<'_, Arc<crate::recall::Recall>>,
    query: String,
    limit: Option<u32>,
) -> Result<crate::recall::hybrid::SemanticResults, String> {
    let limit = limit.unwrap_or(8).clamp(1, 50) as usize;
    let meaning = crate::recall::worker::semantic_enabled(&state.settings);
    let mut results = crate::recall::hybrid::search_clips(
        &state.store,
        &recall,
        meaning,
        &query,
        limit,
        crate::recall::query::now(),
        &crate::recall::query::LocalCalendar,
    );
    // The vault's notes by meaning, when the query named no date or app (a note has neither).
    if meaning && results.filters.is_empty() {
        if let Some(vault) = crate::vault::shared() {
            let ids = crate::recall::hybrid::vault_by_meaning(&recall, &query, limit);
            results.vault = vault.hits_for_chunks(&ids, limit);
        }
    }
    Ok(results)
}

/// ⌘O — *Open where I copied this*: the clip's page, scrolled to the copied text
/// (`recall::back::link_for`). Through [`open_url`], so its scheme allowlist is the last word on
/// what reaches Launch Services. A hidden clip, or one with no page, says why instead.
#[tauri::command]
pub fn open_clip_source(state: State<'_, AppState>, clip_id: String) -> Result<(), String> {
    let link = crate::recall::back::link_for(&state.store, &clip_id)?;
    open_url(link)
}

/// *Paste as quote with link*: `> the text` and `— [host](page#:~:text=…)`, pasted where the user
/// was typing, exactly as [`paste_clip`] pastes — same turn, same write, same keystroke — and as
/// Dibs's own write, so the quote is not recorded as a copy.
#[tauri::command]
pub async fn paste_clip_as_quote(app: AppHandle, state: State<'_, AppState>, clip_id: String) -> Result<(), String> {
    refuse_if_target_is_ourselves(state.focused_app.as_ref(), &app.config().identifier)?;
    let expected_target = paste_target(state.focused_app.as_ref(), &state.settings)?;
    let quote = crate::recall::back::quote_for(&state.store, &clip_id)?;
    let _turn = PASTING.lock().await;
    let main = |job: MainJob| app.run_on_main_thread(job).map_err(|e| e.to_string());
    deliver(
        &main,
        Delivery {
            store: state.store.clone(),
            clipboard: state.clipboard.clone(),
            paster: state.paster.clone(),
            focused_app: state.focused_app.clone(),
            expected_target,
            settings: state.settings.clone(),
            panels: state.panels.clone(),
            to_write: vec![(crate::capture::classify::UTI_TEXT.to_owned(), quote.into_bytes())],
            provenance: crate::self_write::WriteProvenance::from_clips(std::slice::from_ref(&clip_id)),
        },
    )
    .await
}

/// How far recall's background work has got, and whether its engines are on this Mac — for
/// Settings › Search and for checking a build on a Mac.
#[tauri::command]
pub fn recall_status(
    state: State<'_, AppState>,
    recall: State<'_, Arc<crate::recall::Recall>>,
) -> Result<crate::recall::RecallStatus, String> {
    crate::recall::status(&state.store, &recall, &state.settings)
}

// ─── Paste as structure ──────────────────────────────────────────────────────

/// A clip's `public.html` flavour as text, for the table verbs (`actions::structure`) —
/// `None` when it has none, when it is larger than the HTML reader will parse, or when the
/// clip is hidden or gone.
///
/// Gated on `meta.secret` here, like [`clip_image_bytes`], because it is a read of a clip's
/// contents and a property of the read rather than of one caller. Lossy UTF-8 because the
/// flavour is whatever the copying application wrote, and a table with one bad byte in a
/// cell is still the table the user saw.
pub fn clip_html(store: &Store, clip_id: &str) -> Result<Option<String>, String> {
    let Some(clip) = crate::store::clips::get(store, clip_id)
        .map_err(|e| e.to_string())?
        .filter(|clip| !crate::store::clips::is_secret(clip))
    else {
        return Ok(None);
    };
    let fits = clip.flavors.iter().any(|f| {
        f.uti == crate::capture::classify::UTI_HTML
            && f.byte_size <= crate::actions::structure::html::MAX_HTML_BYTES as u64
    });
    if !fits {
        return Ok(None);
    }
    Ok(read_flavor_bytes(store, clip_id, crate::capture::classify::UTI_HTML)?
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned()))
}

/// What the table verbs are built with in the app: the gated HTML read above, and the
/// user's model through `AiService` for `ai.structure`.
///
/// Here rather than in `lib.rs` because `lib.rs`'s setup is macOS-only and no Linux builder
/// compiles it; this is the same construction, compiled and type-checked everywhere.
///
/// With a `recognizer` — on macOS, `platform::macos::vision_text::MacTextRecognizer` —
/// `structure.fromImage` joins the family, reading the picture through [`clip_image_bytes`],
/// the same gated read the preview pane paints from. Without one it is not offered at all.
pub fn structure_deps(
    store: Arc<Store>,
    ai: Arc<crate::ai::service::AiService>,
    recognizer: Option<Arc<dyn crate::actions::structure::TextRecognizer>>,
) -> crate::actions::structure::Deps {
    let html_store = store.clone();
    let image: Option<crate::actions::save::ImageReader> = recognizer.as_ref().map(|_| {
        let reader: crate::actions::save::ImageReader =
            Arc::new(move |clip_id: &str| clip_image_bytes(&store, clip_id));
        reader
    });
    crate::actions::structure::Deps {
        html: Arc::new(move |clip_id: &str| clip_html(&html_store, clip_id)),
        asker: Some(Arc::new(crate::actions::structure::ai::ServiceAsker { ai })),
        recognizer,
        image,
    }
}

/// The table in one clip, read whole — what both the preview and the paste convert.
///
/// Refuses a hidden clip by name: the verbs that lead here are never offered on one, and
/// this holds against a stale panel or a hand-typed command. The full plain text, never the
/// preview, for `action_context`'s reason.
fn clip_table(store: &Store, clip_id: &str) -> Result<crate::actions::structure::Detection, String> {
    let clip = crate::store::clips::get(store, clip_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("clip {clip_id} is gone"))?;
    refuse_a_hidden_table(&clip)?;
    let text = crate::store::clips::plain_text(store, clip_id)
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    let html = clip_html(store, clip_id)?;
    crate::actions::structure::table_for(&text, html.as_deref()).map_err(|e| e.to_string())
}

fn refuse_a_hidden_table(clip: &Clip) -> Result<(), String> {
    if crate::store::clips::is_secret(clip) {
        return Err("This clip is hidden, so it is not converted.".to_owned());
    }
    Ok(())
}

fn structure_format(format: &str) -> Result<crate::actions::structure::Format, String> {
    crate::actions::structure::Format::from_wire(format)
        .ok_or_else(|| format!("'{format}' is not a format Dibs converts tables to"))
}

/// The "Paste table as…" preview: the start of the clip's table converted to `format`.
///
/// Async, on the blocking pool: up to 8 MB of parsing, which a sync command would run on the
/// main thread.
#[tauri::command]
pub async fn structure_preview(
    state: State<'_, AppState>,
    clip_id: String,
    format: String,
) -> Result<crate::actions::structure::Preview, String> {
    let format = structure_format(&format)?;
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        let found = clip_table(&store, &clip_id)?;
        Ok(crate::actions::structure::preview(&found, format))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Paste the clip's table as `format` into the app behind the panel.
///
/// Converted here from the clip itself, never from text the webview sends: the preview the
/// user looked at is the same function over the same clip, and a paste command that took
/// text would let the webview type anything into any application. Then `paste_clip`'s second
/// phase exactly — its lock, its refusal to paste into Dibs, its write as Dibs's own (so the
/// converted table does not land in the history as a copy), and its ⌘V once the panel has let
/// go of the keyboard.
#[tauri::command]
pub async fn paste_structure(
    app: AppHandle,
    state: State<'_, AppState>,
    clip_id: String,
    format: String,
) -> Result<(), String> {
    refuse_if_target_is_ourselves(state.focused_app.as_ref(), &app.config().identifier)?;
    let expected_target = paste_target(state.focused_app.as_ref(), &state.settings)?;
    let format = structure_format(&format)?;
    let _turn = PASTING.lock().await;

    let store = state.store.clone();
    let source_clip = clip_id.clone();
    let text = tokio::task::spawn_blocking(move || {
        let found = clip_table(&store, &clip_id)?;
        Ok::<_, String>(crate::actions::structure::convert(&found.table, format))
    })
    .await
    .map_err(|e| e.to_string())??;

    let main = |job: MainJob| app.run_on_main_thread(job).map_err(|e| e.to_string());
    deliver(
        &main,
        Delivery {
            store: state.store.clone(),
            clipboard: state.clipboard.clone(),
            paster: state.paster.clone(),
            focused_app: state.focused_app.clone(),
            expected_target,
            settings: state.settings.clone(),
            panels: state.panels.clone(),
            to_write: vec![(crate::capture::classify::UTI_TEXT.to_owned(), text.into_bytes())],
            provenance: crate::self_write::WriteProvenance::from_clips(std::slice::from_ref(&source_clip)),
        },
    )
    .await
}

// ─── Shell commands from the field (`shell/`, `next`'s G7) ───────────────────

/// The shell's clip reads: a clip's text for stdin and `{clipboard}`, refusing what the user hid.
///
/// A hidden (secret) clip is never handed to a command — the same rule as every verb and Ask
/// (AGENTS.md §1.4): its contents reach nothing but the paste the user asks for.
pub struct ShellClips {
    pub store: Arc<Store>,
    pub clipboard: Arc<dyn crate::platform::Clipboard>,
}

impl crate::shell::ClipText for ShellClips {
    fn text(&self, clip_id: &str) -> Result<String, String> {
        let clip = crate::store::clips::get(&self.store, clip_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "That clip is gone.".to_owned())?;
        shell_clip_text(&self.store, &clip)
    }

    fn pasteboard(&self) -> Result<String, String> {
        pasteboard_text(self.clipboard.as_ref())
    }

    /// Hidden, or one Ask never reads (`capture::secrecy::clip_is_uncertain`). A clip that cannot
    /// be read counts as kept: the run is then never asked about.
    fn kept_from_ai(&self, clip_id: &str) -> bool {
        match crate::store::clips::get(&self.store, clip_id) {
            Ok(Some(clip)) => never_sent_to_ai(&clip),
            Ok(None) | Err(_) => true,
        }
    }

    fn ask_privacy(&self, clip_id: &str) -> crate::shell::InputPrivacy {
        match crate::store::clips::get(&self.store, clip_id) {
            Ok(Some(clip)) if never_sent_to_ai(&clip) => crate::shell::InputPrivacy::KeptFromAi,
            Ok(Some(_)) => crate::shell::InputPrivacy::Allowed,
            Ok(None) | Err(_) => crate::shell::InputPrivacy::Unknown,
        }
    }

    /// Hidden now: what a run given it records is the hide's sentence, not its output
    /// (`Shell::finish`). Gone or unreadable is not hidden — a hide of it already took its runs'.
    fn hidden(&self, clip_id: &str) -> bool {
        matches!(crate::store::clips::get(&self.store, clip_id), Ok(Some(clip)) if crate::store::clips::is_secret(&clip))
    }

    fn newest(&self) -> Result<crate::shell::NewestClip, String> {
        let newest = crate::store::search::search(
            &self.store,
            crate::store::search::SearchMode::Exact,
            "",
            crate::store::search::SortBy::LastCopiedAt,
            1,
        )
        .map_err(|e| e.to_string())?;
        let clip = newest.into_iter().next().ok_or_else(|| "The clipboard history is empty.".to_owned())?;
        let text = shell_clip_text(&self.store, &clip)?;
        Ok(crate::shell::NewestClip { id: clip.id.clone(), text, kept_from_ai: never_sent_to_ai(&clip) })
    }
}

/// Hidden, or one Ask never reads (`capture::secrecy::clip_is_uncertain`): what a run given it, on
/// stdin or in `{clipboard}`, is never asked about (`Shell::ask_context`).
fn never_sent_to_ai(clip: &Clip) -> bool {
    crate::store::clips::is_secret(clip) || crate::capture::secrecy::clip_is_uncertain(clip)
}

/// The system clipboard's text, for a command that would run it (`pbpaste | sh`) — read only after
/// its types say it is not a password manager's copy, the capture pipeline's rule (§1.3).
fn pasteboard_text(clipboard: &dyn crate::platform::Clipboard) -> Result<String, String> {
    let types = clipboard.types();
    if types.iter().any(|t| crate::platform::CONCEALED_UTIS.iter().any(|c| c.eq_ignore_ascii_case(t))) {
        return Err("The clipboard holds something marked private, and this command would run it — so it does not run.".into());
    }
    match clipboard.read_at_most(crate::capture::classify::UTI_TEXT, crate::shell::MAX_UNSEEN as u64) {
        crate::platform::FlavorRead::Bytes(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        // Nothing on the clipboard is nothing to run; something that is not plain text is what
        // `pbpaste` would turn into text this check never saw.
        crate::platform::FlavorRead::Absent if types.is_empty() => Ok(String::new()),
        crate::platform::FlavorRead::Absent => Err(
            "The clipboard holds no plain text to show in full, and this command would run what pbpaste makes of it — so it does not run.".into(),
        ),
        crate::platform::FlavorRead::TooLarge { bytes } => Err(format!(
            "The clipboard holds {}, too much to show in full — and this command would run it, so it does not run.",
            crate::shell::output::human_bytes(bytes)
        )),
    }
}

/// Shell commands, file opens and their output are accepted from the clipboard panel's page and
/// no other — not Ask's, which draws model output, and not Settings'.
pub(crate) fn require_panel(label: &str) -> Result<(), String> {
    if label == crate::contracts::SurfaceId::Clipboard.label() {
        Ok(())
    } else {
        Err("That runs only from the clipboard panel.".into())
    }
}

fn shell_clip_text(store: &Store, clip: &Clip) -> Result<String, String> {
    if crate::store::clips::is_secret(clip) {
        return Err("That clip is hidden, so it is never handed to a command.".into());
    }
    crate::store::clips::plain_text(store, &clip.id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "That clip has no text to hand a command.".into())
}

/// What a command would do — the badge and the second-↵ rule, decided by local rules
/// (`shell::classify`). Pure, so the field can ask on every keystroke.
#[tauri::command]
pub fn shell_classify(
    command: String,
    provenance: Option<crate::shell::classify::ShellProvenance>,
) -> crate::shell::classify::ShellVerdict {
    crate::shell::classify::classify(&command, provenance.unwrap_or_default())
}

/// Run a command. Returns once it has started; its output, and how it ended, go to `on_event`
/// (a Tauri `Channel`, ordered and per call, so two runs' output can never interleave in one
/// listener). Refuses — before anything runs — with the shell off, an interactive command, and a
/// command that needed a second ↵ it did not get (`Shell::start`).
#[tauri::command]
pub async fn shell_run(
    webview: tauri::Webview,
    shell: State<'_, Arc<crate::shell::Shell>>,
    request: crate::shell::ShellRunRequest,
    on_event: tauri::ipc::Channel<crate::shell::ShellEvent>,
) -> Result<crate::shell::ShellStarted, String> {
    require_panel(webview.label())?;
    let sink: Arc<dyn Fn(crate::shell::ShellEvent) + Send + Sync> = Arc::new(move |event| {
        // A panel that has gone (a reload) drops the channel; the run carries on and is recorded.
        let _ = on_event.send(event);
    });
    shell.inner().start(request, sink).await.map_err(|e| e.to_string())
}

/// The first ↵: the verdict for where the command really came from, what it would run that the
/// field does not show (in full), and — when one ↵ is not enough — the token the second must
/// carry (`Shell::arm`). Off the main thread: it may read a clip, a run's output or the clipboard.
#[tauri::command(async)]
pub fn shell_arm(
    webview: tauri::Webview,
    shell: State<'_, Arc<crate::shell::Shell>>,
    request: crate::shell::ShellArmRequest,
) -> Result<crate::shell::ShellArmed, String> {
    require_panel(webview.label())?;
    shell.arm(&request).map_err(|e| e.to_string())
}

/// Turn shell commands on, after macOS's own dialog says yes — the one way on (`set_setting`
/// refuses). From the panel or Settings. `false` when the user said no.
#[tauri::command(async)]
pub fn shell_enable(
    app: AppHandle,
    webview: tauri::Webview,
    shell: State<'_, Arc<crate::shell::Shell>>,
) -> Result<bool, String> {
    let label = webview.label();
    if label != crate::contracts::SurfaceId::Settings.label() {
        require_panel(label)?;
    }
    let on = shell.enable().map_err(|e| e.to_string())?;
    if on {
        events::emit(
            &app,
            DibsEvent::SETTINGS_CHANGED,
            SettingsChangedPayload { key: crate::shell::KEY_ENABLED.to_owned(), value: Value::Bool(true) },
        );
    }
    Ok(on)
}

/// ⌃C: SIGINT to the run's process group, then SIGTERM and SIGKILL (`shell::run`).
#[tauri::command]
pub fn shell_kill(webview: tauri::Webview, shell: State<'_, Arc<crate::shell::Shell>>, run_id: String) -> bool {
    require_panel(webview.label()).is_ok() && shell.kill(&run_id)
}

/// "Keep running": one more `shell.timeoutSecs` from now.
#[tauri::command]
pub fn shell_keep_running(webview: tauri::Webview, shell: State<'_, Arc<crate::shell::Shell>>, run_id: String) -> bool {
    require_panel(webview.label()).is_ok() && shell.keep_running(&run_id)
}

/// The `!` scope's list: pinned commands, then the most recent, narrowed by `query`.
#[tauri::command(async)]
pub fn shell_history(
    webview: tauri::Webview,
    shell: State<'_, Arc<crate::shell::Shell>>,
    query: String,
    limit: Option<u32>,
) -> Result<Vec<crate::shell::store::ShellHistoryEntry>, String> {
    require_panel(webview.label())?;
    shell.history(&query, limit.unwrap_or(50) as usize).map_err(|e| e.to_string())
}

/// A run with its output and its `|` thread — held in memory while recent, else from `commands.db`.
#[tauri::command(async)]
pub fn shell_get_run(
    webview: tauri::Webview,
    shell: State<'_, Arc<crate::shell::Shell>>,
    run_id: String,
) -> Result<Option<crate::shell::store::ShellRunDetail>, String> {
    require_panel(webview.label())?;
    shell.detail(&run_id).map_err(|e| e.to_string())
}

/// `!!`: the last command, for the field to hold — never to run.
#[tauri::command(async)]
pub fn shell_last(webview: tauri::Webview, shell: State<'_, Arc<crate::shell::Shell>>) -> Result<Option<String>, String> {
    require_panel(webview.label())?;
    shell.last_command().map_err(|e| e.to_string())
}

/// ⌥P on a history row — or on a command never run, which is how one is saved.
#[tauri::command(async)]
pub fn shell_pin(
    webview: tauri::Webview,
    shell: State<'_, Arc<crate::shell::Shell>>,
    command: String,
    pinned: bool,
    provenance: Option<crate::shell::classify::ShellProvenance>,
) -> Result<(), String> {
    require_panel(webview.label())?;
    shell.pin(&command, pinned, provenance.unwrap_or_default()).map_err(|e| e.to_string())
}

/// Name a command (which pins it), or clear its name.
#[tauri::command(async)]
pub fn shell_alias(
    webview: tauri::Webview,
    shell: State<'_, Arc<crate::shell::Shell>>,
    command: String,
    alias: Option<String>,
    provenance: Option<crate::shell::classify::ShellProvenance>,
) -> Result<(), String> {
    require_panel(webview.label())?;
    shell.alias(&command, alias.as_deref(), provenance.unwrap_or_default()).map_err(|e| e.to_string())
}

/// ⌥⌫, confirmed: a command and every run of it. Returns how many runs went.
#[tauri::command(async)]
pub fn shell_delete(webview: tauri::Webview, shell: State<'_, Arc<crate::shell::Shell>>, command: String) -> Result<u32, String> {
    require_panel(webview.label())?;
    shell.delete(&command).map_err(|e| e.to_string())
}

/// Capture the login shell's environment again.
#[tauri::command]
pub async fn shell_env_refresh(
    webview: tauri::Webview,
    shell: State<'_, Arc<crate::shell::Shell>>,
) -> Result<crate::shell::ShellEnvInfo, String> {
    require_panel(webview.label())?;
    shell.refresh_env().await.map_err(|e| e.to_string())
}

/// The folder chip: resolved (Finder, the terminal, the last folder, home), or moved by `!cd`.
/// Off the main thread: Finder is asked through AppleScript.
#[tauri::command(async)]
pub fn shell_cwd(
    webview: tauri::Webview,
    shell: State<'_, Arc<crate::shell::Shell>>,
    cd: Option<String>,
    from: Option<String>,
) -> Result<crate::shell::cwd::ShellCwd, String> {
    require_panel(webview.label())?;
    shell.cwd(cd.as_deref(), from.as_deref()).map_err(|e| e.to_string())
}

/// A saved command's `{clipboard}`, `{selection}` and `{query}`, as positional arguments the field
/// shows before ↵. The selection is read only when the command names it, off the main thread, and
/// behind the Selection row's own refusals (`ai::selection::for_a_command`): a password manager's
/// selection, put in a command, reached the provider on ⌘↵ (fix round 5).
#[tauri::command(async)]
pub fn shell_expand(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    shell: State<'_, Arc<crate::shell::Shell>>,
    command: String,
    query: Option<String>,
) -> Result<crate::shell::ShellExpansion, String> {
    require_panel(webview.label())?;
    let own = app.config().identifier.clone();
    let selection = || crate::ai::selection::for_a_command(state.focused_app.as_ref(), &state.settings, &own);
    shell.expand(&command, query.as_deref().unwrap_or(""), &selection).map_err(|e| e.to_string())
}

/// ↵ on a finished run: its stdout pasted where the user was typing — [`paste_clip`]'s turn,
/// write and keystroke, and Dibs's own write, so it is not recorded as a copy.
#[tauri::command]
pub async fn shell_paste(
    app: AppHandle,
    webview: tauri::Webview,
    state: State<'_, AppState>,
    shell: State<'_, Arc<crate::shell::Shell>>,
    run_id: String,
) -> Result<(), String> {
    require_panel(webview.label())?;
    refuse_if_target_is_ourselves(state.focused_app.as_ref(), &app.config().identifier)?;
    let expected_target = paste_target(state.focused_app.as_ref(), &state.settings)?;
    let provenance = match shell.clips_given_to(&run_id) {
        Ok(ids) => crate::self_write::WriteProvenance::from_clips(&ids),
        Err(_) => crate::self_write::WriteProvenance::default(),
    };
    let text = shell.text_of(&run_id, crate::shell::ShellPart::Stdout).map_err(|e| e.to_string())?;
    if text.is_empty() {
        return Err("That command printed nothing to paste.".into());
    }
    let _turn = PASTING.lock().await;
    let main = |job: MainJob| app.run_on_main_thread(job).map_err(|e| e.to_string());
    deliver(
        &main,
        Delivery {
            store: state.store.clone(),
            clipboard: state.clipboard.clone(),
            paster: state.paster.clone(),
            focused_app: state.focused_app.clone(),
            expected_target,
            settings: state.settings.clone(),
            panels: state.panels.clone(),
            to_write: vec![(crate::capture::classify::UTI_TEXT.to_owned(), text.into_bytes())],
            provenance,
        },
    )
    .await
}

/// ⌘C (the output) and ⌘⇧C (the command), as Dibs's own write — what [`copy_text`] does, from
/// the text Rust holds rather than the panel's possibly shortened view of it.
#[tauri::command(async)]
pub fn shell_copy(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    shell: State<'_, Arc<crate::shell::Shell>>,
    run_id: String,
    part: crate::shell::ShellPart,
) -> Result<(), String> {
    require_panel(webview.label())?;
    let provenance = match shell.clips_given_to(&run_id) {
        Ok(ids) => crate::self_write::WriteProvenance::from_clips(&ids),
        Err(_) => crate::self_write::WriteProvenance::default(),
    };
    let text = shell.text_of(&run_id, part).map_err(|e| e.to_string())?;
    if text.is_empty() {
        return Err("There is nothing to copy.".into());
    }
    crate::self_write::write(
        &state.store,
        state.clipboard.as_ref(),
        &[(crate::capture::classify::UTI_TEXT.to_owned(), text.into_bytes())],
        provenance,
    )
    .map_err(|e| e.to_string())
}

/// ⌘↵ on a finished run: what goes to Ask with "why did this fail?" or "what does this mean?" —
/// the command, folder, result and last 4 KB of output, secrets taken out (`Shell::ask_context`).
#[tauri::command(async)]
pub fn shell_ask_context(
    webview: tauri::Webview,
    shell: State<'_, Arc<crate::shell::Shell>>,
    run_id: String,
) -> Result<String, String> {
    require_panel(webview.label())?;
    shell.ask_context(&run_id).map_err(|e| e.to_string())
}

/// The runs attributable to `clip_id`: all ids whose cards may need clearing, and how many still
/// have output the next hide will remove. Off the main thread: it reads `commands.db`. With the
/// shell off too — the file outlives the switch — and it never makes the file.
#[tauri::command(async)]
pub fn shell_runs_given_clip(
    webview: tauri::Webview,
    shell: State<'_, Arc<crate::shell::Shell>>,
    clip_id: String,
) -> Result<crate::shell::RunsGivenClip, String> {
    require_panel(webview.label())?;
    shell.runs_given_clip(&clip_id).map_err(|e| e.to_string())
}

/// ⌘T: the command in the user's terminal, in the chip's folder — classified and armed like a
/// run, one line only (`Shell::open_terminal`). Returns the terminal's name.
#[tauri::command(async)]
pub fn shell_open_terminal(
    webview: tauri::Webview,
    shell: State<'_, Arc<crate::shell::Shell>>,
    request: crate::shell::ShellTerminalRequest,
) -> Result<String, String> {
    require_panel(webview.label())?;
    shell.open_terminal(&request).map_err(|e| e.to_string())
}

/// Suggestions from Atuin and `$HISTFILE`, when `shell.importHistory` is on. Read, never copied.
#[tauri::command]
pub async fn shell_suggestions(
    webview: tauri::Webview,
    shell: State<'_, Arc<crate::shell::Shell>>,
    query: String,
    limit: Option<u32>,
) -> Result<Vec<crate::shell::history::ShellSuggestion>, String> {
    require_panel(webview.label())?;
    shell.suggestions(&query, limit.unwrap_or(8) as usize).await.map_err(|e| e.to_string())
}

/// Settings › Sync's Copy button beside the recovery code (sync-security #9): the code on the
/// clipboard, never in a history. Here and not in `sync::commands`, because `sync/` names nothing
/// beyond what it syncs (`tests/sync_scope.rs`), and this writes the pasteboard.
///
/// From the clipboard panel only, as every sync command (the final round's L7): the Ask window must
/// not put the recovery code on the clipboard.
#[tauri::command(async)]
pub async fn sync_copy_recovery_code(
    webview: tauri::Webview,
    sync: State<'_, Arc<crate::sync::service::SyncService>>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    require_panel(webview.label())?;
    let sync = Arc::clone(sync.inner());
    let store = Arc::clone(&state.store);
    let clipboard = Arc::clone(&state.clipboard);
    crate::sync::commands::on_sync_thread(move || {
        let code = sync.recovery_code()?;
        copy_recovery_code(&store, clipboard.as_ref(), &code)
    })
    .await?
}

/// The recovery code on `clipboard`, as a suppressed Dibs write and concealed: the standard
/// markers make Dibs and other clipboard managers refuse it before reading any bytes.
pub fn copy_recovery_code(
    store: &Store,
    clipboard: &dyn crate::platform::Clipboard,
    code: &str,
) -> Result<(), String> {
    let flavours = [
        (crate::capture::classify::UTI_TEXT.to_owned(), code.as_bytes().to_vec()),
        (crate::snippets::commands::CONCEALED_UTI.to_owned(), Vec::new()),
        (crate::self_write::AUTO_GENERATED_UTI.to_owned(), Vec::new()),
    ];
    crate::self_write::write(
        store,
        clipboard,
        &flavours,
        crate::self_write::WriteProvenance::default(),
    )
    .map_err(|e| format!("The recovery code could not be copied: {e}"))
}

#[cfg(test)]
mod tests {
    /// Round 2, item 4: the clips an Ask look-up hands to the model are the turn's sources, so an
    /// answer kept as a clip inherits their sync exclusion. A tool whose result cites
    /// `dibs://clip/fake-1` makes the turn's provenance name that clip.
    #[tokio::test]
    async fn a_look_up_notes_the_clips_it_found_as_the_turns_sources() {
        let registry = crate::ai::tools::Registry::new().with(Arc::new(crate::ai::tools::fake::FakeTool::auto("search_clips", "finds clips")));
        let (conversation, turn) = ("conv-look-up-test".to_owned(), "turn-look-up-test".to_owned());
        crate::sync::derived::shared().note_ask(&conversation, &turn, &[], false);
        let wrapped = noting_tools(
            registry,
            Arc::new(Store::open_in_memory().unwrap()),
            Arc::new(Settings::load(std::path::Path::new("/nonexistent/dibs-noting-tests"))),
            conversation.clone(),
            Some(turn.clone()),
        );
        assert_eq!(wrapped.specs().len(), 1, "every tool is kept, wrapped");
        let tool = wrapped.get("search_clips").expect("the tool");
        tool.run(&serde_json::json!({"query": "tracking"})).await.expect("it runs");
        let provenance = crate::sync::derived::shared().provenance_of_answer(&|t| t == turn);
        assert_eq!(provenance.sources, vec!["fake-1".to_owned()], "{provenance:?}");
    }

    use super::*;
    use crate::links::{CLIP, NOTE};

    impl AskAttachmentDto {
        fn cite(&self) -> &str {
            match self {
                Self::Text { cite, .. } | Self::Vault { cite, .. } => cite,
            }
        }

        fn text(&self) -> &str {
            match self {
                Self::Text { text, .. } => text,
                Self::Vault { .. } => "",
            }
        }

        fn chars(&self) -> usize {
            match self {
                Self::Text { chars, .. } | Self::Vault { chars, .. } => *chars,
            }
        }

        fn detail(&self) -> Option<&str> {
            match self {
                Self::Text { detail, .. } | Self::Vault { detail, .. } => detail.as_deref(),
            }
        }
    }

    // ─── Files from the field ────────────────────────────────────────────────

    #[test]
    fn files_are_listed_and_opened_from_the_panel_and_no_other_window() {
        // The shell's own gate (`require_panel`), which the file commands share.
        assert!(require_panel(SurfaceId::Clipboard.label()).is_ok());
        assert!(require_panel(SurfaceId::Ask.label()).is_err());
        assert!(require_panel("settings").is_err());
    }

    #[test]
    fn a_long_text_tells_the_settings_page_its_limit() {
        assert_eq!(
            setting_kind_to_json(&SettingKind::LongText { max_chars: 2_000 }),
            serde_json::json!({ "type": "longText", "maxChars": 2000 })
        );
        assert_eq!(setting_kind_to_json(&SettingKind::Text), serde_json::json!({ "type": "text" }));
    }

    // ─── Pasting an answer ───────────────────────────────────────────────────

    #[test]
    fn an_answer_refused_for_pasting_into_dibs_is_not_called_a_clip_in_the_history() {
        // The clip's sentence ends "The clip is still in your history", which is false of an
        // answer: it was never a clip, and pasting it records nothing.
        const OURS: &str = "com.ataiva.dibs";
        let focused = crate::platform::fake::FakeFocusedApp::new();
        focused.set_frontmost(OURS, "Dibs");
        let refused = refuse_answer_into_ourselves(&focused, OURS).expect_err("Dibs is in front");
        assert!(refused.contains(OURS), "{refused}");
        assert!(refused.contains("the answer"), "{refused}");
        assert!(!refused.contains("clip"), "{refused}");
        // The same decision as the clip's, controls and all.
        focused.set_frontmost("com.apple.TextEdit", "TextEdit");
        assert!(refuse_answer_into_ourselves(&focused, OURS).is_ok());
        assert!(refuse_answer_into_ourselves(&crate::platform::fake::FakeFocusedApp::new(), OURS).is_ok());
    }

    /// `/` and `~` are search text while Files is off (`prefix.ts`'s `routeField`); this is the
    /// command's half, so a field rendered before the switch moved — or any page at all — cannot
    /// list a folder or ask Spotlight for a name meanwhile. The refusal names the switch, so the
    /// way back is in the sentence.
    #[test]
    fn files_are_not_searched_while_the_switch_is_off() {
        let (_dir, settings) = settings_as_shipped();
        assert!(refuse_unless_files_on(&settings).is_ok(), "Find files ships on");
        settings.set(crate::files::FILES_ENABLED_KEY, serde_json::json!(false)).unwrap();
        let refused = refuse_unless_files_on(&settings).expect_err("off is refused");
        let label = crate::settings::schema::SCHEMA
            .iter()
            .find(|d| d.key == crate::files::FILES_ENABLED_KEY)
            .expect("files.enabled is in the schema")
            .label;
        assert!(refused.contains(label), "{refused}");
        // And the command reads it before the search is handed to a thread: the helper alone could
        // be right while `files_search` never called it.
        let src = include_str!("commands.rs");
        let flat = src.split_whitespace().collect::<Vec<_>>().join(" ");
        let signature = "pub async fn files_search(";
        let command = flat.find(signature).expect("files_search is gone");
        let rest = &flat[command..];
        let end = rest[signature.len()..].find(" fn ").map_or(rest.len(), |i| i + signature.len());
        let body = &rest[..end];
        let check = body.find("refuse_unless_files_on(&state.settings)?;").expect("no check in files_search");
        let search = body.find("spawn_blocking(").expect("no spawn_blocking in files_search");
        assert!(check < search, "the switch is read after the search is sent");
    }

    #[test]
    fn ask_send_refuses_at_the_command_while_ai_is_off() {
        let (_dir, settings) = settings_as_shipped();
        let refused = refuse_unless_ai_on(&settings).expect_err("Ask AI ships off");
        assert!(refused.contains(crate::ai::ENABLED_KEY), "{refused}");
        settings.set(crate::ai::ENABLED_KEY, serde_json::json!(true)).unwrap();
        assert!(refuse_unless_ai_on(&settings).is_ok());
        // And it is the command's first line, ahead of everything it does.
        let src = include_str!("commands.rs");
        let flat = src.split_whitespace().collect::<Vec<_>>().join(" ");
        let signature = "pub async fn ask_send(";
        let command = flat.find(signature).expect("ask_send is gone");
        // Bounded to the function — up to the next ` fn ` after its own signature — so the
        // literals in this test cannot satisfy it.
        let rest = &flat[command..];
        let end = rest[signature.len()..].find(" fn ").map_or(rest.len(), |i| i + signature.len());
        let body = &rest[..end];
        let check = body.find("refuse_unless_ai_on(&state.settings)?;").expect("no check in ask_send");
        let turn = body.find("ask_turn(&state.ai").expect("no ask_turn in ask_send");
        assert!(check < turn, "the switch is read after the turn is built");
    }

    #[test]
    fn an_answer_is_pasted_as_plain_text_and_a_blank_one_is_refused_before_the_clipboard() {
        // `paste_text`'s one decision of its own; the delivery after it is `paste_clip`'s, and
        // tested there. A blank answer refused *here* is one that never overwrites what the user
        // had copied.
        assert_eq!(
            text_to_write("8.333".into()).unwrap(),
            vec![(crate::capture::classify::UTI_TEXT.to_owned(), b"8.333".to_vec())]
        );
        assert!(text_to_write(String::new()).is_err());
        assert!(text_to_write(" \n\t".into()).is_err());
        // Leading and trailing space in a real answer is the answer's, and goes out as it is.
        assert_eq!(text_to_write(" a\n".into()).unwrap()[0].1, b" a\n".to_vec());

        let paste_clip = command_body("pub async fn paste_clip(");
        assert!(
            paste_clip.contains("WriteProvenance::from_clips(std::slice::from_ref(&id))"),
            "direct clip paste reaches Delivery without its source id"
        );
        let action = command_body("pub async fn run_action(");
        assert!(
            action.contains("DeliveryOrigin::new(copied_at_start, &source_clips)"),
            "a transform or Shortcut result reaches delivery without its clip source"
        );
        let paste = command_body("pub async fn paste_text(");
        assert!(paste.contains("provenance_of_answer"), "answer paste drops its turn provenance");
        assert!(paste.contains("provenance,"), "answer paste does not carry provenance to Delivery");
        let copy = command_body("pub fn copy_text(");
        assert!(copy.contains("turn_id: Option<String>"), "answer copy cannot name its turn");
        assert!(copy.contains("self_write::write"), "answer copy bypasses the pasteboard gate");
        assert!(!copy.contains("record_new_clip"), "copy-only answer path created a history row");
        let tools = command_body("fn ask_tools(");
        assert!(
            tools.contains("copy_provenance: copy_provenance_for_turn(turn_id.clone())"),
            "ask_tools bypasses the turn-provenance constructor the copy-tool test drives"
        );
    }

    // ── @-chips (`ask_attachment`) ───────────────────────────────────────

    fn attach_clip(store: &Store, text: &str, at: &str) -> Clip {
        use crate::store::clips::{FlavorBytes, NewClip, NewFlavor};
        crate::store::clips::insert(
            store,
            &NewClip {
                id: crate::store::clips::new_id(),
                kind: crate::contracts::ClipKind::Text,
                hash: format!("attach-{text}"),
                preview_text: text.to_owned(),
                source: crate::contracts::ClipSource { bundle_id: None, app_name: Some("Mail".into()) },
                meta: serde_json::json!({}),
                flavors: vec![NewFlavor {
                    uti: crate::capture::classify::UTI_TEXT.into(),
                    bytes: FlavorBytes::Inline(text.as_bytes().to_vec()),
                }],
                copied_at: at.to_owned(),
            },
        )
        .unwrap()
    }

    fn clock() -> crate::ai::clock::FixedClock {
        crate::ai::clock::FixedClock { now: 0, offset_seconds: 0 }
    }

    // ── The one-key verbs (`ask_verb`) and the Selection row (`ask_selection`) ──

    #[test]
    fn a_verb_never_reads_a_hidden_clip() {
        // The verbs' gate, censused in `tests/privacy.rs`: ⌘⇧S on a hidden clip must not send
        // it to a model, whatever the panel did.
        let store = Store::open_in_memory().unwrap();
        let hidden = attach_clip(&store, "bank PIN 4242", "2026-10-21T10:00:00.000Z");
        crate::store::clips::set_secret(&store, &hidden.id, true).unwrap();
        let refused = ask_verb_text(&store, &AskVerbSource::Clip { id: hidden.id.clone() }).unwrap_err();
        assert_eq!(refused, ASK_VERB_HIDDEN);

        // Its control: an unhidden clip is read, whole.
        let open = attach_clip(&store, "UPS 1Z999 arrives Tuesday", "2026-10-20T10:00:00.000Z");
        let got = ask_verb_text(&store, &AskVerbSource::Clip { id: open.id }).unwrap();
        assert_eq!(got.text, "UPS 1Z999 arrives Tuesday");
        assert_eq!(got.chars, 25);
        assert!(!got.truncated);
    }

    #[test]
    fn a_verb_needs_text_and_says_so() {
        let store = Store::open_in_memory().unwrap();
        assert!(ask_verb_text(&store, &AskVerbSource::Text { text: "   ".into(), label: None }).is_err());
        assert!(ask_verb_text(&store, &AskVerbSource::Clip { id: "gone".into() }).is_err());
        let typed = ask_verb_text(&store, &AskVerbSource::Text { text: "fix this sentance".into(), label: None }).unwrap();
        assert_eq!(typed.label, "fix this sentance");
        // A long text is capped where the verbs' prompts are written for.
        let long = "word ".repeat(10_000);
        let capped = ask_verb_text(&store, &AskVerbSource::Text { text: long, label: Some("big".into()) }).unwrap();
        assert!(capped.truncated);
        assert_eq!(capped.chars, crate::ai::presets::MAX_SOURCE_CHARS + 1, "the text, and the ellipsis that says it was cut");
    }

    #[test]
    fn a_verb_on_the_selection_uses_this_openings_read_and_never_reads_again() {
        let store = Store::open_in_memory().unwrap();
        crate::ai::selection::shared().forget();
        assert!(ask_verb_text(&store, &AskVerbSource::Selection).unwrap_err().contains("no selection"));
        crate::ai::selection::shared().get_or_read(|| {
            Some(crate::ai::selection::AskSelection {
                text: "selected words".into(),
                chars: 14,
                truncated: false,
                app_name: Some("Safari".into()),
                bundle_id: Some("com.apple.Safari".into()),
            })
        });
        let got = ask_verb_text(&store, &AskVerbSource::Selection).unwrap();
        assert_eq!((got.label.as_str(), got.text.as_str()), ("Selection in Safari", "selected words"));
        crate::ai::selection::shared().forget();
    }

    #[test]
    fn a_verb_turn_is_sent_bare_with_its_own_cap_and_names_who_answers() {
        let (_dir, settings) = settings_as_shipped();
        settings.set(crate::ai::ENABLED_KEY, serde_json::json!(true)).unwrap();
        let ai = crate::ai::service::AiService::with_parts(
            Arc::new(crate::ai::fake::FakeTransport::new()),
            Arc::new(crate::secrets::Secrets::in_memory()),
            Arc::new(settings),
        );
        let (turn, via, went) = ask_verb_turn(
            &ai,
            "verb-1".into(),
            crate::ai::presets::Verb::Summarise,
            "a long report",
            None,
            Some("apple".into()),
            Some(crate::ai::apple::MODEL_ID.into()),
        )
        .unwrap();
        assert_eq!(turn.mode, crate::ai::service::TurnMode::Bare);
        assert_eq!(turn.system.as_deref(), Some(crate::ai::presets::Verb::Summarise.instructions(None).as_str()));
        assert_eq!(turn.messages[0].content, crate::ai::presets::prompt("a long report"));
        assert_eq!(turn.max_tokens, Some(crate::ai::presets::Verb::Summarise.max_tokens("a long report")));
        assert_eq!(via, "Apple on-device model");
        assert_eq!(went, None, "all of a short text goes");
    }

    #[test]
    fn a_rewrite_on_apples_model_is_capped_where_its_answer_still_fits_and_says_how_much() {
        // The review's case: ⌘⇧R on an 8,000-character email. Apple's window cannot hold it and
        // its rewrite; the text is capped first, so the card can say how much was rewritten and
        // the model sees no cut marker.
        let (_dir, settings) = settings_as_shipped();
        settings.set(crate::ai::ENABLED_KEY, serde_json::json!(true)).unwrap();
        let ai = crate::ai::service::AiService::with_parts(
            Arc::new(crate::ai::fake::FakeTransport::new()),
            Arc::new(crate::secrets::Secrets::in_memory()),
            Arc::new(settings),
        );
        let email = "Dear team, the quarterly numbers are attached. ".repeat(180); // ~8,500 characters
        let (turn, _, went) = ask_verb_turn(
            &ai,
            "verb-2".into(),
            crate::ai::presets::Verb::Rewrite,
            &email,
            None,
            Some("apple".into()),
            Some(crate::ai::apple::MODEL_ID.into()),
        )
        .unwrap();
        let went = went.expect("capped");
        assert!(went < email.chars().count());
        assert!(!turn.messages[0].content.contains(crate::ai::apple::budget::CUT_MARKER));
        // And the whole request then fits Apple's window, answer room included.
        let fitted = crate::ai::apple::budget::fit_bare(turn.system.as_deref(), &turn.messages, turn.max_tokens.unwrap(), 1.0);
        assert!(!fitted.cut, "the budget had nothing left to cut");
        assert!(
            crate::ai::apple::budget::estimate_tokens(&turn.messages[0].content) <= fitted.response_tokens,
            "a rewrite as long as its text has room to be written"
        );
    }

    #[test]
    fn every_verb_on_apples_model_fits_its_capped_text_and_its_answer_whatever_the_script() {
        // The finding behind #1, from the other side: a cap that scales with the text must still
        // leave the text whole in Apple's window, for every verb and every script.
        use crate::ai::apple::budget::{estimate_tokens, fit_bare};
        use crate::ai::presets::Verb;
        let (_dir, ai) = verb_service();
        for text in [
            "Dear team, the quarterly numbers are attached. ".repeat(400),
            "これは長い日本語の文章です。".repeat(400),
            "यह एक लंबा हिंदी पाठ है। ".repeat(400),
            "🦊 ".repeat(3_000),
            "short".to_owned(),
        ] {
            for verb in [Verb::Rewrite, Verb::Summarise, Verb::Translate] {
                let target = (verb == Verb::Translate).then_some("pt-BR");
                let (turn, _, _) =
                    ask_verb_turn(&ai, "v".into(), verb, &text, target, Some("apple".into()), Some(crate::ai::apple::MODEL_ID.into()))
                        .unwrap();
                let fitted = fit_bare(turn.system.as_deref(), &turn.messages, turn.max_tokens.unwrap(), 1.0);
                let head: String = text.chars().take(6).collect();
                assert!(!fitted.cut, "{verb:?} {head:?}: the text was cut again by the budget");
                if verb != Verb::Summarise {
                    assert!(
                        estimate_tokens(&turn.messages[0].content) <= fitted.response_tokens,
                        "{verb:?} {head:?}: no room for an answer as long as its text"
                    );
                }
            }
        }
    }

    #[test]
    fn erase_everything_stops_an_on_device_translation_and_it_cannot_restore_a_pasteable_answer() {
        // Regression: Translation ran outside AiService's in-flight registry, and its Recording
        // sink could finish after an erase and put the erased answer back on the paste allowlist.
        struct Controlled {
            entered: std::sync::mpsc::Sender<()>,
            release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
        }
        impl crate::translate::Translator for Controlled {
            fn detect(&self, _text: &str) -> Option<String> {
                Some("fr".into())
            }
            fn pair(&self, _source: &str, _target: &str) -> crate::translate::Pair {
                crate::translate::Pair::Installed
            }
            fn translate(&self, _text: &str, _source: &str, _target: &str) -> Result<String, String> {
                self.entered.send(()).unwrap();
                self.release.lock().unwrap().recv().unwrap();
                Ok("the late answer".into())
            }
        }
        #[derive(Clone)]
        struct Seen {
            deltas: Arc<std::sync::Mutex<Vec<String>>>,
            done: std::sync::mpsc::Sender<()>,
        }
        impl crate::ai::service::AiEventSink for Seen {
            fn delta(&self, _conversation_id: &str, delta: &str) {
                self.deltas.lock().unwrap().push(delta.into());
            }
            fn finished(&self, _conversation_id: &str, _outcome: crate::ai::service::TurnOutcome) {
                self.done.send(()).unwrap();
            }
        }

        let (_dir, ai) = verb_service();
        let ai = Arc::new(ai);
        let ledger: &'static crate::ai::answered::Ledger =
            Box::leak(Box::new(crate::ai::answered::Ledger::default()));
        ledger.record("turn-before", "an earlier answer");
        let deltas = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let sink: Arc<dyn crate::ai::service::AiEventSink> = Arc::new(
            crate::ai::answered::Recording::into_ledger(
                Seen { deltas: deltas.clone(), done: done_tx },
                Some("turn-translation".into()),
                ledger,
            ),
        );
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let translator = Arc::new(Controlled {
            entered: entered_tx,
            release: std::sync::Mutex::new(release_rx),
        });

        let started = ask_verb_on_device(
            translator,
            sink,
            ai.begin_blocking("conv-translation".into(), Vec::new()),
            "conv-translation".into(),
            AskVerbText { label: "French".into(), text: "bonjour".into(), chars: 7, truncated: false },
            "fr".into(),
            "en".into(),
        );
        assert!(matches!(started, AskVerbResult::Started(_)));
        entered_rx.recv().unwrap();
        assert!(ai.is_streaming("conv-translation"));

        ledger.forget_all();
        assert_eq!(ai.cancel_all(), 1);
        release_tx.send(()).unwrap();
        done_rx.recv().unwrap();

        assert!(deltas.lock().unwrap().is_empty(), "the erased translation still reached the screen");
        assert!(ledger.check("turn-before", "an earlier answer").is_err(), "an old answer survived erase");
        assert!(ledger.check("turn-translation", "the late answer").is_err(), "the late answer repopulated the allowlist");
        assert!(!ai.is_streaming("conv-translation"));
    }

    fn verb_service() -> (tempfile::TempDir, crate::ai::service::AiService) {
        let (dir, settings) = settings_as_shipped();
        settings.set(crate::ai::ENABLED_KEY, serde_json::json!(true)).unwrap();
        let ai = crate::ai::service::AiService::with_parts(
            Arc::new(crate::ai::fake::FakeTransport::new()),
            Arc::new(crate::secrets::Secrets::in_memory()),
            Arc::new(settings),
        );
        (dir, ai)
    }

    /// The re-check of #3: the thinking room went on top of a cap already at its 4,096 ceiling, so a
    /// long rewrite or translation asked a hosted model for 6,144 tokens — a 400 from every model
    /// whose output stops at 4,096 (OpenAI's gpt-4-turbo and gpt-3.5-turbo, Anthropic's
    /// claude-3-haiku, many an OpenAI-compatible server), the same models that answer Ask's own
    /// questions, which are asked for `DEFAULT_MAX_TOKENS`.
    #[test]
    fn a_verbs_cap_never_passes_what_an_ask_question_asks_any_provider_for() {
        use crate::ai::presets::Verb;
        use crate::ai::provider::DEFAULT_MAX_TOKENS;
        let (_dir, ai) = verb_service();
        let long = "Dear team, the quarterly numbers are attached. ".repeat(400);
        for verb in [Verb::Rewrite, Verb::Translate, Verb::Summarise] {
            let target = (verb == Verb::Translate).then_some("pt-BR");
            for (provider, model) in [
                ("anthropic", "claude-3-haiku-20240307"),
                ("openai", "gpt-4-turbo"),
                ("gemini", "gemini-2.5-flash"),
                ("compatible", "qwen3:8b"),
                ("bedrock", "anthropic.claude-sonnet-5-5"),
            ] {
                let (turn, _, _) =
                    ask_verb_turn(&ai, "v".into(), verb, &long, target, Some(provider.into()), Some(model.into())).unwrap();
                let cap = turn.max_tokens.unwrap();
                assert!(cap <= DEFAULT_MAX_TOKENS, "{verb:?} to {provider}: asked for {cap}");
                assert!(cap >= verb.max_tokens(&long).min(DEFAULT_MAX_TOKENS), "{verb:?} to {provider}: {cap}, under the verb's own cap");
            }
        }
    }

    /// The bug hunt's #3: a verb's cap was the answer's alone, and a model that thinks first —
    /// Claude by default, GPT-5, Gemini 2.5 and 3, a local Qwen — spends its thinking out of the
    /// same cap, so a summary capped at 600 could end with no answer at all.
    #[test]
    fn a_verb_for_a_model_that_thinks_first_leaves_room_for_its_thinking() {
        use crate::ai::presets::Verb;
        let (_dir, ai) = verb_service();
        let text = "a long report";
        for (provider, model) in [
            ("anthropic", "claude-sonnet-5-5"),
            ("openai", "gpt-5"),
            ("gemini", "gemini-3-flash"),
            ("compatible", "qwen3:8b"),
            ("bedrock", "anthropic.claude-sonnet-5-5"),
        ] {
            let (turn, _, _) =
                ask_verb_turn(&ai, "v".into(), Verb::Summarise, text, None, Some(provider.into()), Some(model.into())).unwrap();
            let cap = turn.max_tokens.unwrap();
            assert!(cap >= Verb::Summarise.max_tokens(text) + 1024, "{provider}: {cap}");
        }
        // Apple's model does not think: its cap is the verb's, which its window has to hold.
        let (turn, _, _) =
            ask_verb_turn(&ai, "v".into(), Verb::Summarise, text, None, Some("apple".into()), Some(crate::ai::apple::MODEL_ID.into())).unwrap();
        assert_eq!(turn.max_tokens, Some(Verb::Summarise.max_tokens(text)));
    }

    /// The bug hunt's #4, and the owner's rule for it: a translation this Mac cannot make is never
    /// sent to a hosted provider without a word. The card says why, names who would do it, and ↵
    /// is the explicit step (`via_model`); Apple's model answers on this Mac and needs no asking.
    #[test]
    fn a_translation_for_a_model_off_the_mac_asks_first_and_names_who_would_make_it() {
        use crate::ai::presets::Verb;
        let (_dir, ai) = verb_service();
        let why = "On-device translation needs macOS 26.";
        let (turn, via, _) =
            ask_verb_turn(&ai, "t".into(), Verb::Translate, "Bonjour", Some("en"), Some("anthropic".into()), Some("claude-sonnet-5-5".into()))
                .unwrap();
        let blocked = ask_verb_model_consent(why, &turn, &via, false, ANY_URL).expect("asked first");
        assert!(!blocked.started);
        assert!(blocked.message.starts_with(why), "{}", blocked.message);
        assert!(blocked.message.contains("Anthropic"), "{}", blocked.message);
        assert_eq!(blocked.settings_pane, None);
        assert_eq!(blocked.offer.as_deref(), Some(via.as_str()));
        let wire = serde_json::to_value(AskVerbResult::Blocked(blocked)).unwrap();
        assert_eq!(wire["offer"], serde_json::json!(via));
        // ↵ said yes.
        assert!(ask_verb_model_consent(why, &turn, &via, true, ANY_URL).is_none());
        // Apple's model is on this Mac too.
        let (apple, apple_via, _) =
            ask_verb_turn(&ai, "t".into(), Verb::Translate, "Bonjour", Some("en"), Some("apple".into()), Some(crate::ai::apple::MODEL_ID.into()))
                .unwrap();
        assert!(ask_verb_model_consent(why, &apple, &apple_via, false, ANY_URL).is_none());
    }

    /// The compatible endpoint's URL, where a test's provider is not that one.
    const ANY_URL: &str = "http://localhost:11434/v1";

    /// The re-check of #4's card: for an OpenAI-compatible server it said the text "is sent to
    /// OpenAI-compatible" — for Ollama on this Mac too, where nothing leaves it, and for a remote
    /// one without saying where.
    #[test]
    fn a_translation_offered_to_a_local_server_says_it_stays_on_this_mac_and_a_remote_one_names_its_host() {
        use crate::ai::presets::Verb;
        let (_dir, ai) = verb_service();
        let why = "On-device translation needs macOS 26.";
        let (turn, via, _) =
            ask_verb_turn(&ai, "t".into(), Verb::Translate, "Bonjour", Some("en"), Some("compatible".into()), Some("qwen3:8b".into()))
                .unwrap();
        for (url, at) in [
            ("http://localhost:11434/v1", "localhost:11434"),
            ("http://127.0.0.1:1234/v1", "127.0.0.1:1234"),
            ("http://[::1]:8080/v1", "[::1]:8080"),
        ] {
            let card = ask_verb_model_consent(why, &turn, &via, false, url).expect("still asked: it is a model, not Translation");
            assert!(card.message.contains(&format!("the local server at {at}")), "{url}: {}", card.message);
            assert!(card.message.contains("doesn’t leave this Mac"), "{url}: {}", card.message);
            assert!(!card.message.contains("sent to"), "{url}: {}", card.message);
        }
        let remote = ask_verb_model_consent(why, &turn, &via, false, "https://api.groq.com/openai/v1").unwrap();
        assert!(remote.message.contains("the text is sent to api.groq.com"), "{}", remote.message);
        // A private address on the network is not this Mac.
        let lan = ask_verb_model_consent(why, &turn, &via, false, "http://192.168.1.20:11434/v1").unwrap();
        assert!(lan.message.contains("the text is sent to 192.168.1.20"), "{}", lan.message);
        // And a hosted provider is named as before.
        let (anthropic, anthropic_via, _) =
            ask_verb_turn(&ai, "t".into(), Verb::Translate, "Bonjour", Some("en"), Some("anthropic".into()), Some("claude-sonnet-5-5".into()))
                .unwrap();
        let hosted = ask_verb_model_consent(why, &anthropic, &anthropic_via, false, "http://localhost:11434/v1").unwrap();
        assert!(hosted.message.contains("the text is sent to Anthropic"), "{}", hosted.message);
    }

    #[test]
    fn ask_verb_asks_before_a_translation_goes_to_a_model_not_after() {
        // Source order, as `ask_send_refuses_at_the_command_while_ai_is_off` reads it: the question
        // is put before the turn begins, so nothing is sent on the way to asking.
        let src = include_str!("commands.rs");
        let flat = src.split_whitespace().collect::<Vec<_>>().join(" ");
        let signature = "pub fn ask_verb(";
        let start = flat.find(signature).expect("ask_verb is gone");
        let rest = &flat[start..];
        let end = rest[signature.len()..].find(" fn ").map_or(rest.len(), |i| i + signature.len());
        let body = &rest[..end];
        let consent = body.find("ask_verb_model_consent(").expect("no consent in ask_verb");
        let begin = body.find("state.ai.begin(").expect("no shared send path in ask_verb");
        assert!(consent < begin, "the turn begins before the user is asked");
    }

    // ─── Keeping Ask's conversations ─────────────────────────────────────────

    /// This file above its tests, so a probe for a command that is gone cannot find the signature
    /// in the probe's own literal instead.
    fn production_source() -> &'static str {
        let src = include_str!("commands.rs");
        &src[..src.find("#[cfg(test)]\nmod tests {").expect("the tests module")]
    }

    /// A command's body, whitespace folded, up to the next ` fn ` after its own signature — so the
    /// literals in the test asking cannot satisfy it (`ask_send_refuses_at_the_command_while_ai_is_off`).
    fn command_body(signature: &str) -> String {
        let src = production_source();
        let flat = src.split_whitespace().collect::<Vec<_>>().join(" ");
        let start = flat.find(signature).unwrap_or_else(|| panic!("{signature} is gone"));
        let rest = &flat[start..];
        let end = rest[signature.len()..].find(" fn ").map_or(rest.len(), |i| i + signature.len());
        rest[..end].to_owned()
    }

    #[test]
    fn ask_entry_points_attach_payload_provenance_and_use_the_shared_send_gate() {
        // Commands identify only text whose internal clip link is stripped. Assistant citations and
        // tool results stay in the outgoing payload and are discovered by `send_gate` itself.
        let send = command_body("pub async fn ask_send(");
        assert!(send.contains(".with_source_clips(handed.clone())"), "ask_send drops handed-clip provenance");
        assert!(send.contains("state.ai.begin(turn, sink)"), "ask_send bypasses AiService's send path");
        assert!(!send.contains("state.ai.reserve("), "ask_send kept a per-entry reservation");

        let verb = command_body("pub fn ask_verb(");
        assert!(
            verb.contains("turn.with_source_clips(verb_sent_clips(&source))"),
            "ask_verb drops its source clip before the provider boundary"
        );
        assert!(verb.contains("state.ai.begin(turn, sink)"), "the model verb bypasses AiService's send path");
        assert!(!verb.contains("state.ai.reserve("), "ask_verb kept a per-entry reservation");

        let structure = include_str!("../actions/structure/ai.rs");
        assert!(
            structure.contains(".with_source_clips(vec![source_clip.to_owned()])"),
            "ai.structure sends clip text without provenance"
        );

        let setup = include_str!("../lib.rs");
        assert!(setup.contains("ai.install_secrecy_listener()"), "committed secrecy changes cannot cancel gated requests");
    }

    #[test]
    fn ask_send_reads_only_secrecy_flags_for_each_cited_clip_off_the_main_thread() {
        // Follow-ups used to run `clips::get` for every cited clip inside a synchronous
        // Tauri command, loading flavor rows while the hub's keyboard shared that thread.
        let src = production_source();
        let signature = "pub async fn ask_send(";
        let at = src.find(signature).expect("ask_send must be async");
        let attribute = src[..at]
            .rfind("#[tauri::command")
            .map(|i| &src[i..at])
            .expect("ask_send has no command attribute");
        assert!(attribute.starts_with("#[tauri::command]"));

        let body = command_body(signature);
        assert!(body.contains("spawn_blocking"), "store preparation still runs on the command executor");
        assert!(body.contains("prepare_ask_send"), "the blocking task does not own follow-up preparation");
        let prepared = command_body("fn prepare_ask_send(");
        for step in ["refuse_handed_clips", "resendable"] {
            assert!(prepared.contains(step), "blocking preparation skips {step}");
        }
        for signature in ["fn refuse_handed_clips(", "fn resendable("] {
            let helper = command_body(signature);
            assert!(helper.contains("clips::secrecy_flags"), "{signature} does not use the flags-only query");
            assert!(!helper.contains("clips::get"), "{signature} still loads whole clip records");
        }
    }

    #[test]
    fn ask_send_keeps_its_turns_when_history_is_on() {
        // The bug (0.5.0 spec §6 item 3): `append_message` was called only from tests, so ⌘Y and
        // resume were empty. The question is read before `ask_turn`
        // takes the messages, and the sink is wrapped only while the switch says so.
        let body = command_body("pub async fn ask_send(");
        let switch = body.find("keep_history(&state.settings)").expect("ask_send does not read the switch");
        let question = body.find("kept_question(&messages)").expect("ask_send does not choose the question");
        let turn = body.find("ask_turn(&state.ai").expect("no ask_turn in ask_send");
        let wrapped = body.find("Keeping::new(").expect("ask_send does not keep its turns");
        assert!(question < turn, "the question is read after ask_turn has taken the messages");
        assert!(switch < wrapped && turn < wrapped, "the sink is wrapped before the switch or the turn is known");
        // And what the turn sent: every clip the resent thread cites, so a clip hidden while the
        // answer streams takes it (REREVIEW2 N9).
        let sent = body.find("let sent_clips = crate::sync::derived::cited_clips(messages").expect("ask_send does not note what it sent");
        assert!(sent < turn, "the sent clips are read after ask_turn has taken the messages");
        assert!(body[wrapped..].contains("sent_clips"), "Keeping is not told what the turn sent");
    }

    #[test]
    fn ask_verb_keeps_its_answers_when_history_is_on() {
        // ⌘⇧S / ⌘⇧R / ⌘⇧T answers are kept as "Summary: <source>". A translation made on this Mac
        // is kept as well — with Ask on — so its sink is wrapped before that branch hands it over,
        // and the model's turn gets the wrapped sink too.
        let body = command_body("pub fn ask_verb(");
        let switch = body.find("keep_history(&state.settings)").expect("ask_verb does not read the switch");
        let wrapping = body.find("Keeping::new(").expect("ask_verb does not keep its answers");
        let on_device = body.find("ask_verb_on_device(").expect("no on-device branch in ask_verb");
        assert!(switch < wrapping && wrapping < on_device, "the on-device translation streams into an unkept sink");
        assert!(body.contains("verb_sent_clips(&source)"), "a verb's Keeping is not told the clip it sent");
        let routed = body.find("Route::OnDevice").expect("no on-device route");
        assert!(body[routed..on_device].contains("sink_for("), "the on-device branch is not handed a kept sink");
        let turn = body.find("ask_verb_turn(").expect("no ask_verb_turn");
        let begin = body.find("state.ai.begin(").expect("no shared send path in ask_verb");
        assert!(body[turn..begin].contains("sink_for("), "the model's turn is not handed a kept sink");
    }

    #[test]
    fn the_archive_commands_run_off_the_main_thread() {
        // All runs `list_conversations` every 60 ms of typing, a `LIKE` over the archive on the
        // store's one lock; a synchronous command runs on the main thread (tauri-macros 2.6), so
        // each of those was a frozen keystroke. Read from the attribute above each, as
        // `architecture.rs` reads the delete window's commands.
        let src = production_source();
        for name in ["list_conversations", "get_conversation", "delete_conversation", "conversations_citing_clip"] {
            let at = src.find(&format!("pub fn {name}(")).unwrap_or_else(|| panic!("`{name}` is gone"));
            let attribute = src[..at].rfind("#[tauri::command").map(|i| &src[i..at]).expect("no attribute");
            assert!(attribute.starts_with("#[tauri::command(async)]"), "`{name}` runs on the main thread");
        }
    }

    #[test]
    fn deleting_a_conversation_forgets_it_before_it_goes() {
        // ⌘Y's delete on the open, still-streaming thread: its stopped turn ends with a
        // `finished` that would write the thread straight back (`ai::kept::forget`).
        let body = command_body("pub fn delete_conversation(");
        let forget = body.find("forget(&id)").expect("delete_conversation does not forget");
        let delete = body.find("conversations::delete(").expect("delete_conversation does not delete");
        assert!(forget < delete, "a turn ending between the delete and the forget writes it back");
    }

    #[test]
    fn push_clip_reports_each_clipboard_and_history_outcome_from_real_effects() {
        use crate::platform::Clipboard as _;

        let run = |paused: bool, fail_copy: bool| {
            let _writes = crate::self_write::serialise_tests();
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open_in_memory().unwrap();
            let settings = Settings::load(dir.path());
            settings
                .set(crate::tray::KEY_CAPTURE_PAUSED, serde_json::json!(paused))
                .unwrap();
            let clipboard = crate::platform::fake::FakeClipboard::new();
            if fail_copy {
                clipboard.fail_next_write();
            }
            let flavors = [(crate::capture::classify::UTI_TEXT.to_owned(), b"the result".to_vec())];
            let (outcome, recorded) = push_clip_on(
                &store,
                &clipboard,
                &crate::platform::fake::FakeFocusedApp::new(),
                &settings,
                dir.path(),
                &flavors,
                crate::self_write::WriteProvenance::default(),
            );
            (outcome, recorded, crate::store::clips::count(&store).unwrap(), clipboard.types())
        };

        let (both, recorded, rows, types) = run(false, false);
        assert_eq!((both.copied, both.kept, both.message.as_str()), (true, true, "Copied and kept in your history."));
        assert!(recorded.is_some());
        assert_eq!(rows, 1);
        assert!(types.iter().any(|uti| uti == crate::self_write::OWN_WRITE_UTI));

        let (copy_only, recorded, rows, types) = run(true, false);
        assert_eq!((copy_only.copied, copy_only.kept), (true, false));
        assert!(copy_only.message.starts_with("Copied, but not kept"), "{}", copy_only.message);
        assert!(recorded.is_none());
        assert_eq!(rows, 0);
        assert!(types.iter().any(|uti| uti == crate::self_write::OWN_WRITE_UTI));

        let (history_only, recorded, rows, types) = run(false, true);
        assert_eq!((history_only.copied, history_only.kept), (false, true));
        assert!(history_only.message.starts_with("Kept in your history, but not copied"), "{}", history_only.message);
        assert!(recorded.is_some());
        assert_eq!(rows, 1);
        assert!(types.is_empty());

        let _writes = crate::self_write::serialise_tests();
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_in_memory().unwrap();
        let source = crate::ai::tools::retrieval::tests::add_clip(
            &store,
            "hidden source",
            "Notes",
            "2026-11-19T10:00:00.000Z",
        );
        crate::store::clips::set_secret(&store, &source.id, true).unwrap();
        let clipboard = crate::platform::fake::FakeClipboard::new();
        clipboard.set_text("before");
        let before = clipboard.change_count();
        let flavors = [(crate::capture::classify::UTI_TEXT.to_owned(), b"derived result".to_vec())];
        let (neither, recorded) = push_clip_on(
            &store,
            &clipboard,
            &crate::platform::fake::FakeFocusedApp::new(),
            &Settings::load(dir.path()),
            dir.path(),
            &flavors,
            crate::self_write::WriteProvenance::from_clips(&[source.id]),
        );
        assert_eq!((neither.copied, neither.kept), (false, false));
        assert!(neither.message.starts_with("Neither copied nor kept"), "{}", neither.message);
        assert!(recorded.is_none());
        assert_eq!(clipboard.change_count(), before, "the neither outcome changed the clipboard");
    }

    #[test]
    fn image_copy_transport_preserves_each_real_clipboard_and_history_outcome() {
        let recorded = |text: &str| {
            let _writes = crate::self_write::serialise_tests();
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open_in_memory().unwrap();
            let clipboard = crate::platform::fake::FakeClipboard::new();
            let flavors = [(crate::capture::classify::UTI_TEXT.to_owned(), text.as_bytes().to_vec())];
            let (_, recorded) = push_clip_on(
                &store,
                &clipboard,
                &crate::platform::fake::FakeFocusedApp::new(),
                &Settings::load(dir.path()),
                dir.path(),
                &flavors,
                crate::self_write::WriteProvenance::default(),
            );
            recorded.expect("the setup records one row")
        };

        let cases = [
            crate::recall::image_text::CopyResult {
                lines: 2,
                recorded: Some(recorded("both")),
                history_refusal: None,
                copy_error: None,
            },
            crate::recall::image_text::CopyResult {
                lines: 2,
                recorded: None,
                history_refusal: Some(crate::self_write::HistoryRefusal::Paused),
                copy_error: None,
            },
            crate::recall::image_text::CopyResult {
                lines: 2,
                recorded: Some(recorded("history only")),
                history_refusal: None,
                copy_error: Some("clipboard unavailable".into()),
            },
            crate::recall::image_text::CopyResult {
                lines: 2,
                recorded: None,
                history_refusal: Some(crate::self_write::HistoryRefusal::Rule),
                copy_error: Some("clipboard unavailable".into()),
            },
            crate::recall::image_text::CopyResult {
                lines: 2,
                recorded: Some(recorded("erase began after insert")),
                history_refusal: None,
                copy_error: Some("Dibs is erasing history. Try again when it finishes.".into()),
            },
        ];
        let outcomes: Vec<_> = cases
            .into_iter()
            .map(|case| image_copy_outcome(case).0.outcome.expect("text was found"))
            .collect();
        assert_eq!(
            outcomes
                .iter()
                .map(|outcome| (outcome.copied, outcome.kept))
                .collect::<Vec<_>>(),
            [(true, true), (true, false), (false, true), (false, false), (false, false)]
        );
        assert!(outcomes[1].message.starts_with("Copied, but not kept"));
        assert!(outcomes[2].message.starts_with("Kept in your history, but not copied"));
        assert!(outcomes[3].message.starts_with("Neither copied nor kept"));
        assert!(outcomes[4].message.starts_with("Neither copied nor kept"));
    }

    #[test]
    fn run_action_records_frecency_only_after_delivery_succeeds() {
        let recorded = std::cell::Cell::new(0);
        let failed = finish_action_delivery(
            crate::contracts::ActionResult::Toast {
                message: "clipboard delivery failed".into(),
                variant: crate::contracts::ToastVariant::Error,
            },
            || recorded.set(recorded.get() + 1),
        );
        assert!(matches!(
            failed,
            Ok(crate::contracts::ActionResult::Toast {
                variant: crate::contracts::ToastVariant::Error,
                ..
            })
        ));
        assert_eq!(recorded.get(), 0, "a failed delivery promoted the verb");

        let succeeded = finish_action_delivery(
            crate::contracts::ActionResult::Toast {
                message: "Copied and kept in your history.".into(),
                variant: crate::contracts::ToastVariant::Info,
            },
            || recorded.set(recorded.get() + 1),
        );
        assert!(succeeded.is_ok());
        assert_eq!(recorded.get(), 1, "a successful delivery was not learned");
    }

    #[test]
    fn erasing_everything_forgets_and_stops_every_turn_before_the_conversations_go() {
        // The owner's decision (2026-11-05): Erase everything takes Ask's kept conversations. A turn
        // streaming across it ends with a `finished` that would write its thread straight back
        // (`keep_turn` creates the row), so the order is ⌘Y's delete's: forget, stop, delete. And
        // the panel is told in words a Clear never sends, once the conversations are gone.
        let body = command_body("pub fn erase_history(");
        let forget = body.find("kept::forget_every_conversation()").expect("erase_history does not forget the turns begun");
        let stop = body.find("state.ai.cancel_all()").expect("erase_history does not stop the turns streaming");
        let erase = body.find("trash::forget_everything(").expect("erase_history does not erase");
        assert!(forget < stop && stop < erase, "a turn ending between the erase and the forget writes its thread back");
        let told = body.find("DibsEvent::CONVERSATIONS_ERASED").expect("the panel is not told its conversations went");
        assert!(erase < told, "the panel is told before the conversations are gone");
        assert!(
            !command_body("pub fn clear_history(").contains("CONVERSATIONS_ERASED"),
            "a Clear, which keeps the conversations, tells the panel they went"
        );
    }

    #[test]
    fn the_question_kept_is_the_last_user_message_as_sent() {
        // The panel resends the whole thread with every follow-up; only the newest question is
        // the turn. As sent — with the handed clip's link — so a resumed thread's next follow-up
        // still names its sources (`asked_about_clips`).
        let message = |role: &str, content: &str| AskMessage { role: role.into(), content: content.into(), vault: Vec::new(), vault_offsets: Vec::new() };
        let thread = [
            message("user", "one"),
            message("assistant", "a"),
            message("user", "two"),
            message("assistant", "b"),
            message("user", &format!("three\n\n(Quoted above: {CLIP}x)")),
        ];
        assert_eq!(kept_question(&thread), Some(format!("three\n\n(Quoted above: {CLIP}x)")));
        assert_eq!(kept_question(&[message("assistant", "unprompted")]), None);
        assert_eq!(kept_question(&[]), None);
    }

    #[test]
    fn a_verb_on_a_clip_is_kept_naming_its_clip_so_hiding_it_can_find_it() {
        // REVIEW I1: a verb's kept question is "Rewrite: <the clip's first sixty characters>", and
        // nothing in it said which clip that was, so hiding the clip could not take it out of the
        // archive. The quoted line is the one `composeUserContent` writes: `unfold.ts` hides it on
        // resume, and `without_handed_clip_links` keeps it from the provider.
        let clip = AskVerbSource::Clip { id: "c7".into() };
        assert_eq!(kept_verb_question("Rewrite", "AWS_SECRET…", &clip), format!("Rewrite: AWS_SECRET…\n\n(Quoted above: {CLIP}c7)"));
        assert_eq!(without_handed_clip_links(&kept_verb_question("Rewrite", "x", &clip)).text, "Rewrite: x");
        let note = AskVerbSource::Note { id: "n1".into() };
        assert_eq!(kept_verb_question("Summary", "Groceries", &note), "Summary: Groceries", "a note cannot be hidden");
        // What the verb sent, for `keep_turn`'s rule: its clip, and nothing for a note.
        assert_eq!(verb_sent_clips(&clip), vec!["c7".to_owned()]);
        assert!(verb_sent_clips(&note).is_empty());
    }

    #[test]
    fn keep_conversation_history_says_what_it_keeps() {
        // The tooltip was `None`, and `tests/settings_coverage.rs` passed the key on comment
        // mentions alone, so the switch said nothing about what it kept or what off meant.
        let def = crate::settings::schema::SCHEMA
            .iter()
            .find(|d| d.key == crate::ai::KEEP_HISTORY_KEY)
            .expect("the switch is in the schema");
        let tooltip = def.tooltip.expect("the switch says what it does");
        // And that hiding a clip takes it out of them (REVIEW I1, `conversations::redact_clip_on`).
        for words in ["⌘Y", "attach", "never synced", "already", "delete", "until you hide"] {
            assert!(tooltip.contains(words), "missing {words:?}: {tooltip}");
        }
    }

    #[test]
    fn a_verb_for_apples_model_with_apple_intelligence_off_offers_the_switch() {
        use crate::ai::apple::{Availability, Reason};
        let off = ask_verb_blocked_on_device(&Availability::Unavailable(Reason::AppleIntelligenceNotEnabled)).unwrap();
        assert_eq!(off.settings_pane, Some("appleIntelligence"));
        assert_eq!(off.message, Reason::AppleIntelligenceNotEnabled.objection());
        // A Mac that cannot run the model has no switch to offer.
        let intel = ask_verb_blocked_on_device(&Availability::Unavailable(Reason::DeviceNotEligible)).unwrap();
        assert_eq!(intel.settings_pane, None);
        assert!(ask_verb_blocked_on_device(&Availability::Available).is_none());
    }

    #[test]
    fn the_verbs_wire_shapes_are_the_ones_the_webview_declares() {
        let vault_id = crate::vault::ask::VaultId {
            root: "/vault".into(),
            device: "1".into(),
            inode: "2".into(),
        };
        let source: AskVerbSource = serde_json::from_value(serde_json::json!({
            "kind": "vault",
            "id": "Notes/a.md",
            "vaultId": vault_id,
        }))
        .unwrap();
        assert_eq!(
            source,
            AskVerbSource::Vault {
                id: "Notes/a.md".into(),
                vault_id: crate::vault::ask::VaultId {
                    root: "/vault".into(),
                    device: "1".into(),
                    inode: "2".into(),
                },
                heading: None,
            }
        );
        let source: AskVerbSource = serde_json::from_value(serde_json::json!({"kind": "selection"})).unwrap();
        assert_eq!(source, AskVerbSource::Selection);
        let started = serde_json::to_value(AskVerbResult::Started(AskVerbStarted {
            started: true,
            title: "Summary".into(),
            via: "x".into(),
            on_device: true,
            source_label: "a".into(),
            chars: 1,
            truncated: false,
        }))
        .unwrap();
        assert_eq!(started["started"], true);
        assert_eq!(started["onDevice"], true);
        assert_eq!(started["sourceLabel"], "a");
        let blocked = serde_json::to_value(AskVerbResult::Blocked(AskVerbBlocked {
            started: false,
            message: "m".into(),
            settings_pane: Some(crate::translate::SETTINGS_PANE),
            offer: None,
        }))
        .unwrap();
        assert_eq!(blocked, serde_json::json!({"started": false, "message": "m", "settingsPane": "translationLanguages"}));
        let pane: AskSettingsPane = serde_json::from_value(serde_json::json!("appleIntelligence")).unwrap();
        assert_eq!(pane, AskSettingsPane::AppleIntelligence);
    }

    #[test]
    fn the_selection_row_is_read_behind_its_gates_and_says_which_app() {
        let (_dir, settings) = settings_as_shipped();
        let focused = crate::platform::fake::FakeFocusedApp::with_app("com.apple.Safari", "Safari");
        focused.set_selection(Some("the selected words"));
        assert_eq!(ask_selection_read(&focused, &settings, "com.ataiva.dibs"), None, "Ask is off");
        assert_eq!(focused.selection_reads(), 0, "and nothing was read");
        settings.set(crate::ai::ENABLED_KEY, serde_json::json!(true)).unwrap();
        let got = ask_selection_read(&focused, &settings, "com.ataiva.dibs").expect("offered");
        assert_eq!(got.text, "the selected words");
        assert_eq!(got.app_name.as_deref(), Some("Safari"));
    }

    /// The privacy census's shell row (the bug hunt, F2-5): a hidden clip is never handed to a command,
    /// on stdin (`!|`) or in `{clipboard}` — `shell_clip_text`, which `ShellClips::text` and `newest`
    /// both read through. The shell's own tests use a fake, so nothing held this gate.
    #[test]
    fn a_hidden_clip_is_never_handed_to_a_command() {
        let store = Store::open_in_memory().unwrap();
        let open = attach_clip(&store, "UPS 1Z999", "2026-10-20T10:00:00.000Z");
        let hidden = attach_clip(&store, "bank PIN 4242", "2026-10-21T10:00:00.000Z");
        crate::store::clips::set_secret(&store, &hidden.id, true).unwrap();
        let hidden = crate::store::clips::get(&store, &hidden.id).unwrap().expect("still there, hidden");
        let refused = shell_clip_text(&store, &hidden).unwrap_err();
        assert!(refused.contains("hidden") && !refused.contains("4242"), "{refused}");
        assert_eq!(shell_clip_text(&store, &open).unwrap(), "UPS 1Z999", "the control");
    }

    #[test]
    fn a_hidden_clip_cannot_be_attached_by_id_or_by_recent() {
        let store = Store::open_in_memory().unwrap();
        let open = attach_clip(&store, "UPS 1Z999", "2026-10-20T10:00:00.000Z");
        let hidden = attach_clip(&store, "bank PIN 4242", "2026-10-21T10:00:00.000Z");
        crate::store::clips::set_secret(&store, &hidden.id, true).unwrap();

        let refused = attachment(&store, &clock(), "clip", Some(&hidden.id), None).unwrap_err();
        assert!(refused.contains("Hidden clips are never sent"), "{refused}");

        let recent = attachment(&store, &clock(), "recent", None, Some(5)).unwrap();
        assert_eq!(recent.len(), 1, "the newest clip is hidden, so it is not in the five");
        assert_eq!(recent[0].cite(), crate::links::clip(&open.id));
        assert!(!recent.iter().any(|a| a.text().contains("4242") || a.cite().contains(&hidden.id)));
    }

    /// Review I4: a clip copied from a password manager or marked concealed by its app is never sent
    /// to an AI provider — not by `@clip`, not among `@recent`, not by a one-key verb, and not handed
    /// over by "Ask AI about this" — whichever provider answers.
    #[test]
    fn a_clip_whose_secrecy_is_uncertain_is_never_attached_handed_or_worked_on() {
        let store = Store::open_in_memory().unwrap();
        let open = attach_clip(&store, "UPS 1Z999", "2026-10-20T10:00:00.000Z");
        let manager = attach_clip(&store, "vault entry 4242", "2026-10-21T10:00:00.000Z");
        store.conn().execute("UPDATE clips SET source_bundle_id = 'com.1password.1password' WHERE id = ?1", [&manager.id]).unwrap();
        let marked = attach_clip(&store, "private window 7777", "2026-10-22T10:00:00.000Z");
        crate::store::clips::mark_concealed(&store, &marked.id).unwrap();

        for id in [&manager.id, &marked.id] {
            let refused = attachment(&store, &clock(), "clip", Some(id), None).unwrap_err();
            assert_eq!(refused, UNCERTAIN_TO_AI);
            assert_eq!(ask_verb_text(&store, &AskVerbSource::Clip { id: id.clone() }).unwrap_err(), UNCERTAIN_TO_AI);
            assert_eq!(refuse_handed_clips(&store, std::slice::from_ref(id)).unwrap_err(), UNCERTAIN_TO_AI);
        }
        let recent = attachment(&store, &clock(), "recent", None, Some(5)).unwrap();
        assert_eq!(recent.iter().map(|a| a.cite().to_owned()).collect::<Vec<_>>(), vec![crate::links::clip(&open.id)]);
        assert!(refuse_handed_clips(&store, std::slice::from_ref(&open.id)).is_ok(), "the control");
        // Fix round 3: a hidden clip handed over is refused here too (the hub refuses first), and the
        // sentence is true of a clip made from one (ruling 4).
        let hidden = attach_clip(&store, "bank PIN 4242", "2026-10-23T10:00:00.000Z");
        crate::store::clips::set_secret(&store, &hidden.id, true).unwrap();
        assert_eq!(refuse_handed_clips(&store, std::slice::from_ref(&hidden.id)).unwrap_err(), "Hidden clips are never sent to an AI provider.");
        assert!(UNCERTAIN_TO_AI.contains("or was made from such a clip"), "{UNCERTAIN_TO_AI}");
        assert!(ask_verb_text(&store, &AskVerbSource::Clip { id: open.id.clone() }).is_ok(), "the control");
    }

    #[test]
    fn only_the_newest_question_can_supply_vault_segments() {
        // Decision 12.2 is enforced in Rust as well as the webview: a stale or hand-written caller
        // cannot make a follow-up re-read an Obsidian note from an earlier turn.
        let (_dir, settings) = settings_as_shipped();
        settings.set(crate::ai::ENABLED_KEY, serde_json::json!(true)).unwrap();
        let ai = crate::ai::service::AiService::with_parts(
            Arc::new(crate::ai::fake::FakeTransport::new()),
            Arc::new(crate::secrets::Secrets::in_memory()),
            Arc::new(settings),
        );
        let reference = |path: &str| crate::vault::ask::VaultRef {
            vault_id: crate::vault::ask::VaultId {
                root: "/vault".into(),
                device: "1".into(),
                inode: "2".into(),
            },
            path: path.into(),
            heading: None,
            label: path.trim_end_matches(".md").into(),
            max_chars: 100,
            presentation: crate::vault::ask::VaultPresentation::Attachment,
        };
        let thread = vec![
            AskMessage {
                role: "user".into(),
                content: "first".into(),
                vault: vec![reference("Old.md")],
                vault_offsets: vec![0],
            },
            AskMessage { role: "assistant".into(), content: "answer".into(), vault: Vec::new(), vault_offsets: Vec::new() },
            AskMessage {
                role: "user".into(),
                content: "follow up".into(),
                vault: vec![reference("New.md")],
                vault_offsets: vec![0],
            },
        ];

        let turn = ask_turn(
            &ai,
            "c-vault-follow-up".into(),
            thread,
            Some("compatible".into()),
            Some("llama3.2".into()),
            None,
        )
        .unwrap();

        assert_eq!(turn.vault_segments.len(), 1);
        let crate::vault::ask::ProviderSegment::Vault { reference, place, .. } = &turn.vault_segments[0];
        assert_eq!(reference.path, "New.md");
        assert_eq!(
            place,
            &crate::vault::ask::SegmentPlace::Message { index: 2, at: 0 },
            "the newest question's structural placement crosses IPC with its identity"
        );
    }

    /// The 0.5.0 bug hunt's release blocker: the panel resends its thread from memory, and hiding a
    /// clip scrubbed only the kept archive, so the next follow-up sent the hidden clip to the
    /// provider again — under a privacy page that says Ask sends "Never a hidden clip". A follow-up
    /// now sends what the same thread resumed from ⌘Y sends: the archive's own sentences in place
    /// of every earlier message the hide took out, and nothing else changed.
    #[test]
    fn a_follow_up_from_an_open_panel_never_resends_a_clip_hidden_since() {
        use crate::store::conversations::{self, KeptAnswer, HIDDEN_ANSWER, HIDDEN_QUESTION};
        let (_dir, settings) = settings_as_shipped();
        settings.set(crate::ai::ENABLED_KEY, serde_json::json!(true)).unwrap();
        let ai = crate::ai::service::AiService::with_parts(
            Arc::new(crate::ai::fake::FakeTransport::new()),
            Arc::new(crate::secrets::Secrets::in_memory()),
            Arc::new(settings),
        );
        let store = Store::open_in_memory().unwrap();
        let pin = attach_clip(&store, "bank PIN 4242", "2026-10-20T10:00:00.000Z");
        let parcel = attach_clip(&store, "UPS 1Z999", "2026-10-21T10:00:00.000Z");
        let attaching = |clip: &Clip, text: &str| {
            format!("Attached clip “{text}” ({CLIP}{}, Tue 21 Oct · Mail):\n\"\"\"\n{text}\n\"\"\"", clip.id)
        };
        let first = format!("what is this?\n\n{}", attaching(&pin, "bank PIN 4242"));
        let cited = format!("Your bank PIN, [4242]({CLIP}{}).", pin.id);
        let second = format!("and this one?\n\n{}", attaching(&parcel, "UPS 1Z999"));
        let message = |role: &str, content: &str| AskMessage { role: role.into(), content: content.into(), vault: Vec::new(), vault_offsets: Vec::new() };
        // The thread as the open panel holds it, and resends with "say both again".
        let held = || {
            vec![
                message("user", &first),
                message("assistant", &cited),
                message("user", &second),
                message("assistant", "A UPS tracking number."),
                message("user", "say both again"),
            ]
        };
        let to_the_provider = |thread: Vec<AskMessage>| -> Vec<String> {
            let turn = ask_turn(&ai, "c-open".into(), thread, Some("compatible".into()), Some("llama3.2".into()), None)
                .expect("a turn for a configured provider");
            turn.messages.into_iter().map(|m| m.content).collect()
        };
        // The archive holds the same two turns, as `Keeping` kept them.
        for (question, answer) in [(&first, cited.as_str()), (&second, "A UPS tracking number.")] {
            let sent = crate::sync::derived::cited_clips([question.as_str()]);
            let kept = KeptAnswer { text: answer, usage: None, sent_clips: &sent };
            conversations::keep_turn(&store, "c-open", "compatible", "llama3.2", question, Some(kept)).unwrap();
        }

        // The control: nothing hidden, so the thread goes as the panel holds it.
        let before: Vec<String> = resendable(&store, held()).into_iter().map(|m| m.content).collect();
        assert_eq!(before, held().into_iter().map(|m| m.content).collect::<Vec<_>>());
        assert!(to_the_provider(held()).iter().any(|m| m.contains("4242")), "the control reaches the provider");

        crate::store::clips::set_secret(&store, &pin.id, true).unwrap();
        let resent: Vec<String> = resendable(&store, held()).into_iter().map(|m| m.content).collect();
        assert_eq!(resent, [HIDDEN_QUESTION, HIDDEN_ANSWER, second.as_str(), HIDDEN_ANSWER, "say both again"]);
        // Exactly what a resumed thread holds, and would resend.
        let resumed = conversations::load(&store, "c-open").unwrap().expect("kept");
        let archive: Vec<String> = resumed.messages.into_iter().map(|m| m.content).collect();
        assert_eq!(resent[..4], archive[..], "the open panel and ⌘Y's resume send different threads");
        let sent = to_the_provider(resendable(&store, held()));
        // The hidden clip's own text, not "4242" alone: a random clip id beside it can hold those four
        // digits (the container release gate, 2026-12-08, failed on a visible clip's id ending a9cc-42429e5ecf6c).
        assert!(
            !sent.iter().any(|m| m.contains("bank PIN 4242") || m.contains("[4242]") || m.contains(&pin.id)),
            "the hidden clip reached the provider: {sent:?}"
        );

        // A clip Ask never reads counts as hidden; one gone for good does not, as in the archive.
        crate::store::clips::set_secret(&store, &pin.id, false).unwrap();
        crate::store::clips::mark_concealed(&store, &pin.id).unwrap();
        assert_eq!(resendable(&store, held())[0].content, HIDDEN_QUESTION);
        crate::store::clips::delete(&store, &pin.id).unwrap();
        assert_eq!(resendable(&store, held())[0].content, first, "a clip that is gone cannot be hidden");
    }

    #[test]
    fn a_clip_hidden_while_follow_up_preparation_waits_is_redacted_before_send() {
        // Moving preparation off the command executor must not snapshot a shown clip
        // before the blocking task gets the store. The store lock makes this ordering
        // deterministic: the hide lands while preparation is waiting, then it reads.
        let store = Arc::new(Store::open_in_memory().unwrap());
        let clip = attach_clip(&store, "bank PIN 4242", "2026-10-20T10:00:00.000Z");
        let cited = format!(
            "Attached clip ({CLIP}{}): bank PIN 4242",
            clip.id
        );
        let messages = vec![
            AskMessage { role: "user".into(), content: cited, vault: Vec::new(), vault_offsets: Vec::new() },
            AskMessage { role: "assistant".into(), content: "It is 4242.".into(), vault: Vec::new(), vault_offsets: Vec::new() },
            AskMessage { role: "user".into(), content: "say that again".into(), vault: Vec::new(), vault_offsets: Vec::new() },
        ];

        let conn = store.conn();
        let (started_tx, started_rx) = std::sync::mpsc::sync_channel(0);
        let worker_store = store.clone();
        let worker = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            prepare_ask_send(&worker_store, messages, Vec::new(), Vec::new()).unwrap()
        });
        started_rx.recv().unwrap();
        conn.execute(
            "UPDATE clips SET meta_json = json_set(meta_json, '$.secret', true) WHERE id = ?1",
            [&clip.id],
        )
        .unwrap();
        drop(conn);

        let prepared = worker.join().unwrap();
        assert_eq!(prepared.messages[0].content, crate::store::conversations::HIDDEN_QUESTION);
        assert_eq!(prepared.messages[1].content, crate::store::conversations::HIDDEN_ANSWER);
        assert_eq!(prepared.messages[2].content, "say that again");
    }

    #[test]
    fn ask_send_refuses_an_attachment_hidden_since_and_resends_the_thread_as_the_archive_holds_it() {
        let body = command_body("pub async fn ask_send(");
        let links = body.find("let ForTheProvider").expect("the newest question is not parsed");
        let prepared = body.find("prepare_ask_send(&store, messages, handed, attached)")
            .expect("the attachment is not checked in blocking preparation");
        let sent = body.find("let sent_clips = crate::sync::derived::cited_clips(messages").expect("ask_send does not note what it sent");
        let question = body.find("kept_question(&messages)").expect("ask_send does not choose the question");
        let turn = body.find("ask_turn(&state.ai").expect("no ask_turn in ask_send");
        assert!(links < prepared && prepared < sent && prepared < question && prepared < turn, "the thread is used before blocking preparation finishes");

        let helper = command_body("fn prepare_ask_send(");
        let attached = helper.find("refuse_handed_clips(store, &attached)?;").expect("an @-chip's clip is not refused at the send");
        let resent = helper.find("resendable(store, messages)").expect("ask_send does not redact the panel's memory");
        assert!(attached < resent, "the thread is redacted before its newest attachment is refused");
    }

    /// Review I4 (a), ruling: a note tool — `create_note`, `append_note`, `append_to_obsidian` —
    /// refuses, before any approval card, in a turn made from anything sync keeps on this Mac, by the
    /// rule sync uses (`derived::inherited`, `sync::local::source_kept_here`): a clip whose secrecy
    /// is uncertain, one made from a clip kept here, one from an app in `sync.excludeApps`. Notes
    /// sync, and a vault is a note the user may sync by other means. An ordinary source is the control.
    /// Fix round 3, ruling 1: a turn whose provenance is unknown — a thread reopened after a
    /// relaunch, whose first questions this run never saw — fails closed, as sync does
    /// (`sync::derived`), with a sentence that says why and what to do instead.
    #[tokio::test]
    async fn a_note_tool_refuses_a_reopened_thread_it_cannot_trace_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Arc::new(Settings::load(dir.path()));
        let store = Arc::new(Store::open_in_memory().unwrap());
        let registry = crate::ai::tools::Registry::new().with(Arc::new(crate::ai::tools::fake::FakeTool::ask_first("create_note", "makes a note")));
        let (conversation, turn) = ("conv-reopened-unknown".to_owned(), "turn-reopened-unknown".to_owned());
        crate::sync::derived::shared().note_ask(&conversation, &turn, &[], true);
        let wrapped = noting_tools(registry, store, settings, conversation, Some(turn));
        let said = wrapped.get("create_note").unwrap().preflight(&serde_json::json!({"title": "t", "body": "b"})).await;
        assert_eq!(said.as_deref(), Some(UNKNOWN_TO_NOTE));
        // Fix round 4, ruling 2: said of every unknown thread, so true of every one. Round 3's
        // sentence said "reopened" of a thread the registry's bounds had let go of, and "ask again"
        // where asking again in the same thread is refused again.
        assert!(UNKNOWN_TO_NOTE.contains("can no longer tell") && UNKNOWN_TO_NOTE.contains("ask in a new conversation"), "{UNKNOWN_TO_NOTE}");
        assert!(!UNKNOWN_TO_NOTE.contains("reopened") && !UNKNOWN_TO_NOTE.contains("ask again"), "{UNKNOWN_TO_NOTE}");
    }

    /// Fix round 4, out of scope ruled in: a note tool given no turn id cannot be traced — nothing
    /// was noted under it — so it refuses, by round 3's ruling 1, rather than skip the check as it
    /// did. The webview always sends one today; this is the floor under that. A look-up is the control.
    #[tokio::test]
    async fn a_note_tool_with_no_turn_to_trace_refuses_and_a_look_up_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let registry = crate::ai::tools::Registry::new()
            .with(Arc::new(crate::ai::tools::fake::FakeTool::ask_first("create_note", "makes a note")))
            .with(Arc::new(crate::ai::tools::fake::FakeTool::auto("search_clips", "finds clips")));
        let wrapped = noting_tools(registry, Arc::new(Store::open_in_memory().unwrap()), Arc::new(Settings::load(dir.path())), "conv-no-turn".into(), None);
        let note = wrapped.get("create_note").unwrap();
        assert_eq!(note.preflight(&serde_json::json!({"title": "t", "body": "b"})).await.as_deref(), Some(UNKNOWN_TO_NOTE));
        assert_eq!(note.run(&serde_json::json!({"title": "t", "body": "b"})).await.unwrap_err(), UNKNOWN_TO_NOTE, "and at the write");
        assert_eq!(wrapped.get("search_clips").unwrap().preflight(&serde_json::json!({"query": "x"})).await, None);
    }

    /// Fix round 4, ruling 6: a question's sources are the clips its hand-over and @-chip headers
    /// name, not every clip link in it. "@Parcels add today's tracking number" writes the note's body
    /// in verbatim, and Parcels — a note Ask made — cites a clip evicted since: counting that link
    /// refused `append_note` with "made from something sync keeps on this Mac", about a note. The
    /// same clip attached by @clip is a source, and gone, so it is refused: the control.
    #[tokio::test]
    async fn a_note_attached_to_a_question_hands_over_the_note_not_the_clips_it_cites() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Arc::new(Settings::load(dir.path()));
        let store = Arc::new(Store::open_in_memory().unwrap());
        let user = |content: &str| AskMessage { role: "user".into(), content: content.into(), vault: Vec::new(), vault_offsets: Vec::new() };
        let input = serde_json::json!({"title": "Parcels", "text": "UPS 1Z888"});
        let note = user(&format!(
            "@Parcels add today's tracking number\n\nAttached Dibs note “Parcels” ({NOTE}n1):\n\"\"\"\nUPS 1Z999, from [the email]({CLIP}evicted-9)\n\"\"\"",
        ));
        assert_eq!(asked_about_clips(std::slice::from_ref(&note)), Vec::<String>::new(), "a link inside a note's body is the note's");
        let clip = user(&format!("add it\n\nAttached clip “Tracking” ({CLIP}evicted-9, Tue 21 Oct · Safari):\n\"\"\"\nUPS 1Z999\n\"\"\""));
        assert_eq!(asked_about_clips(std::slice::from_ref(&clip)), ["evicted-9"], "an @clip's header is a source");
        for (turn, message, refused) in [("turn-attached-note", note, false), ("turn-attached-clip", clip, true)] {
            let conversation = format!("conv-{turn}");
            crate::sync::derived::shared().note_ask(&conversation, turn, &asked_about_clips(&[message]), false);
            let registry = crate::ai::tools::Registry::new().with(Arc::new(crate::ai::tools::fake::FakeTool::ask_first("append_note", "adds to a note")));
            let wrapped = noting_tools(registry, store.clone(), settings.clone(), conversation, Some(turn.to_owned()));
            let said = wrapped.get("append_note").unwrap().preflight(&input).await;
            // Exactly: "not refused as made from what sync keeps" would pass on any other refusal
            // too — `UNKNOWN_TO_NOTE`, say (REREVIEW4). The tests here note ten turns in all, under
            // `TURNS_KEPT`, so none is pushed out of the shared registry by another.
            assert_eq!(said.as_deref(), refused.then_some(UNCERTAIN_TO_NOTE), "{turn}");
        }
        // The header is the one the webview writes: a change there is a change here.
        let composer = include_str!("../../../src/surfaces/ask/attachments.ts");
        for written in ["`Attached ${NOUN[attachment.kind]} “${item.label}”", "clip: 'clip',", "recent: 'clip',", "note: 'Dibs note',"] {
            assert!(composer.contains(written), "`composeAttachments` no longer writes {written}");
        }
    }

    /// Fix round 3, ruling 2: a turn's sources are the clips a look-up handed the model (its items'
    /// cites), not every clip link in the text it returned — a note or a vault file that cites an
    /// evicted clip hands the model the note, not the clip. And a copied file's clip is allowed, as
    /// "Make a note" allows it: a note of paths is text the user chose to keep.
    #[tokio::test]
    async fn a_note_tool_counts_only_the_clips_a_look_up_handed_over_and_allows_a_copied_file() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Arc::new(Settings::load(dir.path()));
        let store = Arc::new(Store::open_in_memory().unwrap());
        let finder = attach_clip(&store, "report.pdf", "2026-10-22T10:00:00.000Z");
        store
            .conn()
            .execute(
                "UPDATE clips SET kind = 'file', source_bundle_id = 'com.apple.finder', meta_json = json_object('filePaths', json_array('/Users/me/report.pdf')) WHERE id = ?1",
                [&finder.id],
            )
            .unwrap();
        let input = serde_json::json!({"title": "t", "body": "b", "text": "t"});

        // A note look-up whose result text cites a clip evicted since: not a source.
        let notes = crate::ai::tools::fake::FakeTool::auto("search_notes", "finds notes").returning(serde_json::json!({"results": [{"text": format!("tracking from {CLIP}evicted-9")}]}));
        let registry = crate::ai::tools::Registry::new()
            .with(Arc::new(notes))
            .with(Arc::new(crate::ai::tools::fake::FakeTool::ask_first("append_note", "adds to a note")));
        let (conversation, turn) = ("conv-narrow-note".to_owned(), "turn-narrow-note".to_owned());
        crate::sync::derived::shared().note_ask(&conversation, &turn, &[], false);
        let wrapped = noting_tools(registry, store.clone(), settings.clone(), conversation, Some(turn.clone()));
        wrapped.get("search_notes").unwrap().run(&serde_json::json!({"query": "tracking"})).await.unwrap();
        let sources = crate::sync::derived::shared().provenance_of_answer(&|t| t == turn).sources;
        assert!(!sources.contains(&"evicted-9".to_owned()), "a link in a result's text is not a source: {sources:?}");
        // The fake's own item cites `fake-1`, a clip that is not in this store: gone, so kept here.
        assert!(sources.contains(&"fake-1".to_owned()), "an item's cite is: {sources:?}");

        // A copied file's clip handed over: a note of it is allowed.
        let registry = crate::ai::tools::Registry::new().with(Arc::new(crate::ai::tools::fake::FakeTool::ask_first("create_note", "makes a note")));
        let (conversation, turn) = ("conv-copied-file".to_owned(), "turn-copied-file".to_owned());
        crate::sync::derived::shared().note_ask(&conversation, &turn, std::slice::from_ref(&finder.id), false);
        let wrapped = noting_tools(registry, store, settings, conversation, Some(turn));
        assert_eq!(wrapped.get("create_note").unwrap().preflight(&input).await, None, "a copied file's note is allowed");
    }

    #[tokio::test]
    async fn a_note_tool_refuses_a_turn_made_from_anything_sync_keeps_here() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Arc::new(Settings::load(dir.path()));
        settings.set(crate::sync::service::EXCLUDE_APPS_KEY, serde_json::json!(["com.work.vault"])).unwrap();
        let store = Arc::new(Store::open_in_memory().unwrap());
        let marked = attach_clip(&store, "private window 7777", "2026-10-22T10:00:00.000Z");
        crate::store::clips::mark_concealed(&store, &marked.id).unwrap();
        let made_from_marked = attach_clip(&store, "private window, trimmed", "2026-10-22T11:00:00.000Z");
        store
            .conn()
            .execute(
                "UPDATE clips SET meta_json = json_object('derivedFrom', json_array(?2), 'derivedFromApps', json_array('org.mozilla.firefox'), 'syncKeptHere', json('true')) WHERE id = ?1",
                [&made_from_marked.id, &marked.id],
            )
            .unwrap();
        let from_work = attach_clip(&store, "the work vault 1234", "2026-10-22T12:00:00.000Z");
        store.conn().execute("UPDATE clips SET source_bundle_id = 'com.Work.Vault' WHERE id = ?1", [&from_work.id]).unwrap();
        let open = attach_clip(&store, "UPS 1Z999", "2026-10-20T10:00:00.000Z");
        let registry = crate::ai::tools::Registry::new()
            .with(Arc::new(crate::ai::tools::fake::FakeTool::ask_first("create_note", "makes a note")))
            .with(Arc::new(crate::ai::tools::fake::FakeTool::ask_first("append_to_obsidian", "writes to the vault")))
            .with(Arc::new(crate::ai::tools::fake::FakeTool::auto("search_clips", "finds clips")));
        let input = serde_json::json!({"title": "t", "body": "b", "text": "t"});
        let cases = [
            ("turn-marked", &marked.id, true),
            ("turn-made-from-marked", &made_from_marked.id, true),
            ("turn-excluded-app", &from_work.id, true),
            ("turn-ordinary", &open.id, false),
        ];
        for (turn, source, refused) in cases {
            let conversation = format!("conv-{turn}");
            crate::sync::derived::shared().note_ask(&conversation, turn, std::slice::from_ref(source), false);
            let wrapped = noting_tools(registry.clone(), store.clone(), settings.clone(), conversation, Some(turn.to_owned()));
            for writer in ["create_note", "append_to_obsidian"] {
                let said = wrapped.get(writer).expect("the tool").preflight(&input).await;
                assert_eq!(said.as_deref(), refused.then_some(UNCERTAIN_TO_NOTE), "{turn}: {writer}");
            }
            let look = wrapped.get("search_clips").unwrap().preflight(&serde_json::json!({"query": "x"})).await;
            assert!(look.is_none(), "a look-up is not a write");
        }
    }

    #[test]
    fn an_attachment_carries_the_clips_full_text_its_cite_and_where_it_came_from() {
        let store = Store::open_in_memory().unwrap();
        let clip = attach_clip(&store, "UPS 1Z999", "2026-10-20T10:00:00.000Z");
        let got = attachment(&store, &clock(), "clip", Some(&clip.id), None).unwrap();
        assert_eq!(got[0].text(), "UPS 1Z999");
        assert_eq!(got[0].chars(), 9);
        assert_eq!(got[0].cite(), crate::links::clip(&clip.id));
        assert_eq!(got[0].detail(), Some("Tue 20 Oct · Mail"));
        assert!(
            attachment(&store, &clock(), "vault", None, None).is_err(),
            "@vault is read from the vault by ask_attachment (vault_attachment), never from the store"
        );
    }

    // ── The tools beyond Dibs's own (`with_next_tools`) ─────────────────

    fn tool_names(registry: &crate::ai::tools::Registry) -> Vec<String> {
        let mut names: Vec<String> = registry.specs().into_iter().map(|s| s.name).collect();
        names.sort();
        names
    }

    fn next_parts(dir: &std::path::Path) -> NextTools {
        NextTools {
            store: Arc::new(Store::open_in_memory().unwrap()),
            settings: Arc::new(Settings::load(dir)),
            clock: Arc::new(clock()),
            live: None,
            recall: None,
            vault: None,
        }
    }

    #[test]
    fn the_field_s_grammars_are_always_tools_and_the_rest_only_while_they_run() {
        let dir = tempfile::tempdir().unwrap();
        let bare = with_next_tools(crate::ai::tools::Registry::new(), next_parts(dir.path()));
        assert_eq!(tool_names(&bare), ["calculate", "convert", "time_in"]);

        let recall = Arc::new(crate::recall::Recall::new(
            crate::recall::semantic::SemanticIndex::open_in_memory().unwrap(),
            Arc::new(crate::recall::embed::FakeEmbedder::new()),
            Arc::new(crate::recall::ocr::NoRecognizer),
        ));
        let all = with_next_tools(
            crate::ai::tools::Registry::new(),
            NextTools { recall: Some(recall.clone()), vault: Some(crate::vault::Vault::fixture()), ..next_parts(dir.path()) },
        );
        assert_eq!(
            tool_names(&all),
            ["append_to_obsidian", "calculate", "convert", "semantic_search", "time_in"]
        );
        assert_eq!(
            all.get("append_to_obsidian").unwrap().spec().policy,
            crate::ai::tools::Policy::AskFirst,
            "a vault write waits for the user's ✓"
        );

        // `recall.semantic` off: no search by meaning, whatever is running.
        let parts = next_parts(dir.path());
        parts.settings.set(crate::recall::KEY_SEMANTIC, serde_json::json!(false)).unwrap();
        let off = with_next_tools(crate::ai::tools::Registry::new(), NextTools { recall: Some(recall), ..parts });
        assert!(!tool_names(&off).contains(&"semantic_search".to_owned()));
    }

    #[test]
    fn with_look_ups_off_a_question_gets_the_offline_calculators_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let recall = Arc::new(crate::recall::Recall::new(
            crate::recall::semantic::SemanticIndex::open_in_memory().unwrap(),
            Arc::new(crate::recall::embed::FakeEmbedder::new()),
            Arc::new(crate::recall::ocr::NoRecognizer),
        ));
        let running = || NextTools {
            recall: Some(recall.clone()),
            vault: Some(crate::vault::Vault::fixture()),
            ..next_parts(dir.path())
        };
        let searches = || {
            crate::ai::tools::Registry::new().with(Arc::new(crate::ai::tools::fake::FakeTool::auto("search_clips", "x")))
        };
        // Everything is running, and still: no search, no write — the user has not allowed look-ups.
        let off = question_tools(false, searches, running());
        assert_eq!(tool_names(&off), ["calculate", "convert", "time_in"]);
        assert!(off.specs().iter().all(|t| t.policy == crate::ai::tools::Policy::Auto));
        let on = question_tools(true, searches, running());
        assert_eq!(
            tool_names(&on),
            ["append_to_obsidian", "calculate", "convert", "search_clips", "semantic_search", "time_in"]
        );
    }

    #[tokio::test]
    async fn convert_never_fetches_a_rate_while_live_answers_are_off() {
        let dir = tempfile::tempdir().unwrap();
        let tools = with_next_tools(crate::ai::tools::Registry::new(), next_parts(dir.path()));
        let refused = tools.get("convert").unwrap().run(&serde_json::json!({"query": "100 USD to AED"})).await.unwrap_err();
        assert!(refused.contains("Live answers are off"), "{refused}");
        let kg = tools.get("convert").unwrap().run(&serde_json::json!({"query": "5 kg in lb"})).await.unwrap();
        assert!(kg.data["value"].as_str().unwrap().contains("lb"), "{:?}", kg.data);
    }

    // ─── The Launcher's browse ───────────────────────────────────────────────

    /// A catalogue over `root` that has never walked, with launching on.
    fn unwalked_catalog(root: &std::path::Path) -> Arc<crate::actions::apps::AppCatalog> {
        Arc::new(crate::actions::apps::AppCatalog::new(
            vec![root.to_path_buf()],
            Arc::new(crate::actions::apps::test_support::RecordingLauncher::new()),
            true,
        ))
    }

    #[test]
    fn the_browse_notices_a_stale_application_list_and_rebuilds_it() {
        // `list_apps` is now the only bulk read of the catalogue, so it is the only
        // thing that can notice an application installed while Dibs was running.
        // Asserted through `apps_to_list` — the command's whole body — because
        // `State` cannot be built outside a running app, and the version of this
        // welded into the `#[tauri::command]` signature could be deleted with every
        // gate still green.
        let dir = tempfile::TempDir::new().unwrap();
        crate::actions::apps::test_support::bundle(dir.path(), "Safari", None);
        let apps = unwalked_catalog(dir.path());
        let frecency = crate::actions::frecency::InMemoryFrecency::new();
        let now = std::time::SystemTime::now();

        // The first browse answers from the snapshot it has: the walk is hundreds of
        // `read_dir` calls and a panel that is already open must not wait for it.
        //
        // # THIS WAS `assert!(first.is_empty())` AND THAT WAS A RACE
        //
        // Emptiness is only a PROXY for "did not wait", and the proxy holds only while the
        // walk is slower than the call. Walking a one-bundle `TempDir` is not slow: on the
        // Linux CI runner added in `edba4f5` the walk finished first, `first` came back
        // already populated, and this was the single failure in the whole suite — "1345
        // passed; 1 failed". It passes on macOS by luck of timing and would have flaked
        // there eventually for the same reason.
        //
        // So assert the property itself rather than a proxy for it. A non-blocking answer
        // is microseconds; 200 ms is a thousandfold margin, wide enough not to flake on a
        // contended runner and narrow enough to fail the moment someone makes this path
        // synchronous.
        let started = std::time::Instant::now();
        let first = apps_to_list(&apps, &frecency, "", None, now);
        let waited = started.elapsed();
        assert!(
            waited < std::time::Duration::from_millis(200),
            "the browse waited {waited:?} for the walk"
        );

        // And whichever side of the race it landed on, it answered from a SNAPSHOT of this
        // catalogue and not from somewhere else: either the walk had not finished (empty)
        // or it had (Safari). Both are legal; anything else is not. What this test actually
        // pins is the rebuild, asserted below.
        assert!(
            first.is_empty() || first.iter().all(|row| row.title == "Safari"),
            "the browse answered with rows no snapshot of this catalogue could hold: {:?}",
            first.iter().map(|row| row.title.as_str()).collect::<Vec<_>>()
        );

        for _ in 0..100 {
            if !apps.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        // …and the next one has the application the walk found.
        let second = apps_to_list(&apps, &frecency, "", None, std::time::SystemTime::now());
        assert_eq!(
            second.iter().map(|row| row.title.as_str()).collect::<Vec<_>>(),
            ["Safari"],
            "the browse never rebuilt the stale list"
        );
    }

    #[test]
    fn the_browse_sends_every_application_and_the_typed_path_still_ranks() {
        // The bound is on one payload, so it is the caller's number and not a cap the
        // command invents — and `limit: None` must not silently become "everything",
        // because 50 is the documented floor for a caller that did not think about it.
        let dir = tempfile::TempDir::new().unwrap();
        for name in ["Safari", "Slack", "Sublime Text"] {
            crate::actions::apps::test_support::bundle(dir.path(), name, None);
        }
        let apps = unwalked_catalog(dir.path());
        let now = std::time::SystemTime::now();
        apps.refresh(now);
        let frecency = crate::actions::frecency::InMemoryFrecency::new();

        let all = apps_to_list(&apps, &frecency, "", Some(2000), now);
        assert_eq!(all.len(), 3, "an empty filter is every application");
        // Alphabetical with no frecency, which is what the Launcher paints before the
        // user has opened anything.
        assert_eq!(
            all.iter().map(|row| row.title.as_str()).collect::<Vec<_>>(),
            ["Safari", "Slack", "Sublime Text"]
        );

        assert_eq!(apps_to_list(&apps, &frecency, "", Some(2), now).len(), 2);
        // The typed branch has no production caller — the webview narrows the held
        // list — but it is still the command's promise, and it still ranks in Rust.
        let typed = apps_to_list(&apps, &frecency, "slack", Some(2000), now);
        assert_eq!(
            typed.iter().map(|row| row.title.as_str()).collect::<Vec<_>>(),
            ["Slack"]
        );
    }

    #[test]
    fn every_surface_hotkey_key_routes_back_to_its_surface() {
        // `set_setting` decides "is this a global accelerator?" by asking
        // `surface_for_hotkey_key`. If a surface's key stopped resolving, that surface's
        // hotkey would silently go back to needing a restart — which is the bug this
        // function exists to fix, reappearing without a compile error.
        use crate::contracts::SurfaceId;
        for surface in [SurfaceId::Clipboard, SurfaceId::Ask, SurfaceId::Settings] {
            assert_eq!(
                surface_for_hotkey_key(surface.hotkey_setting_key()),
                Some(surface),
                "{surface:?} does not round-trip"
            );
        }
    }

    #[test]
    fn an_ordinary_setting_is_not_mistaken_for_a_hotkey() {
        // The arm guards on `is_some()`, so a false positive here would re-register a
        // surface every time an unrelated preference changed.
        for key in [
            "appearance.textSize",
            "hotkey.pin",
            "hotkey.rename",
            "launcher.enabled",
            "",
        ] {
            assert_eq!(surface_for_hotkey_key(key), None, "{key} matched a surface");
        }
    }

    // ─── Paste delivery ──────────────────────────────────────────────────────

    use crate::platform::fake::{FakeClipboard, FakeFocusedApp, FakePanel, FakePaster};
    use crate::platform::{Clipboard, Panel, PanelPosition, PasteKey};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A paster that records what the hub looked like at the moment ⌘V was pressed — the one
    /// fact the keystroke depends on, and one no return value carries.
    struct WatchingPaster {
        panel: Arc<FakePanel>,
        /// `(visible, key)` at each press.
        seen: std::sync::Mutex<Vec<(bool, bool)>>,
        /// What is held, and for how many more looks — the ⇧ of ⇧↵ on its way up.
        held: crate::platform::HeldModifiers,
        held_for_looks: std::sync::Mutex<usize>,
        pressed_while_held: std::sync::atomic::AtomicBool,
        /// When the paste began (this double is made just before it), and how long after that the
        /// press came. A press with the modifier still down is right once the wait's bound has
        /// passed — and the bound counts from the start of the paste, so on a throttled Mac (a
        /// background-priority test run coalesces the 10 ms sleeps, and the wait for the panel to
        /// let go comes first) it can pass before the looks run out. So the tests judge the press
        /// against the clock, not against a count of looks.
        started: std::time::Instant,
        pressed_after: std::sync::Mutex<Option<std::time::Duration>>,
        /// When set, the press fails with this, after the pre-checks passed.
        press_fails: Option<&'static str>,
    }

    impl WatchingPaster {
        fn new(panel: Arc<FakePanel>) -> Self {
            Self {
                panel,
                seen: std::sync::Mutex::new(Vec::new()),
                held: crate::platform::HeldModifiers::default(),
                held_for_looks: std::sync::Mutex::new(0),
                pressed_while_held: std::sync::atomic::AtomicBool::new(false),
                started: std::time::Instant::now(),
                pressed_after: std::sync::Mutex::new(None),
                press_fails: None,
            }
        }

        /// Whether a press made with the modifier still down came only after `bound` — the one
        /// case in which it is correct.
        fn held_press_waited_out(&self, bound: std::time::Duration) -> bool {
            !self.pressed_while_held.load(Ordering::SeqCst)
                || self.pressed_after.lock().unwrap().is_some_and(|after| after >= bound)
        }

        fn whose_press_fails(mut self, why: &'static str) -> Self {
            self.press_fails = Some(why);
            self
        }

        fn holding_for(mut self, held: crate::platform::HeldModifiers, looks: usize) -> Self {
            self.held = held;
            *self.held_for_looks.lock().unwrap() = looks;
            self
        }

        fn seen(&self) -> Vec<(bool, bool)> {
            self.seen.lock().unwrap().clone()
        }
    }

    impl Paster for WatchingPaster {
        fn paste(&self) -> crate::platform::Result<()> {
            let at_press = (self.panel.is_visible(), self.panel.is_key());
            self.seen.lock().unwrap().push(at_press);
            let still_held = *self.held_for_looks.lock().unwrap() > 0;
            self.pressed_while_held.fetch_or(still_held, Ordering::SeqCst);
            *self.pressed_after.lock().unwrap() = Some(self.started.elapsed());
            match self.press_fails {
                Some(why) => Err(PlatformError::Failed(why.into())),
                None => Ok(()),
            }
        }
        fn held_modifiers(&self) -> crate::platform::HeldModifiers {
            let mut looks = self.held_for_looks.lock().unwrap();
            let held = if *looks > 0 { self.held } else { Default::default() };
            *looks = looks.saturating_sub(1);
            held
        }
        fn paste_plain(&self) -> crate::platform::Result<()> {
            self.paste()
        }
        fn is_permitted(&self) -> bool {
            true
        }
        fn paste_key(&self) -> crate::platform::Result<PasteKey> {
            FakePaster::new().paste_key()
        }
    }

    /// The hub as it is when ↵ is pressed — up, and holding the keyboard — behind a `Surfaces`
    /// that counts the hides it announces (`surface:hidden` is what empties the search field).
    struct Hub {
        panel: Arc<FakePanel>,
        panels: Arc<crate::surfaces::Surfaces>,
        announced_hides: Arc<AtomicUsize>,
        settings: Arc<Settings>,
        _dir: tempfile::TempDir,
    }

    fn hub_with(panel: Arc<dyn Panel>, preferences: &[(&str, bool)]) -> Hub {
        let mut panels = crate::surfaces::Surfaces::new();
        panels.register(SurfaceId::Clipboard, panel.clone());
        let announced_hides = Arc::new(AtomicUsize::new(0));
        let counted = announced_hides.clone();
        panels.on_hidden(Arc::new(move |_| {
            counted.fetch_add(1, Ordering::SeqCst);
        }));
        panel.show(PanelPosition::LastPosition);

        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        for (key, on) in preferences {
            settings.set(key, Value::Bool(*on)).unwrap();
        }
        Hub {
            panel: Arc::new(FakePanel::new()),
            panels: Arc::new(panels),
            announced_hides,
            settings: Arc::new(settings),
            _dir: dir,
        }
    }

    fn hub(preferences: &[(&str, bool)]) -> Hub {
        let panel = Arc::new(FakePanel::new());
        let hub = hub_with(panel.clone(), preferences);
        Hub { panel, ..hub }
    }

    /// The main thread, in a test: the calling one.
    fn inline(job: MainJob) -> Result<(), String> {
        job();
        Ok(())
    }

    /// R17G-2: the production paste's real main-thread seam must not sit behind a hide while that
    /// hide redacts an unbounded number of Ask conversations. The guard remains held until the
    /// call returns, so this test has no timing race: only the 250 ms deadline can let it finish.
    #[test]
    fn a_main_thread_paste_refuses_when_a_hide_outlasts_its_lock_deadline() {
        let command_source = include_str!("commands.rs");
        let writer = command_source
            .split_once(&["fn write_", "and_release("].concat())
            .expect("the main-thread writer")
            .1
            .split_once("fn dibs_holds_keyboard(")
            .expect("the function after the writer")
            .0;
        assert!(
            writer.contains("self_write::write_on_main_thread"),
            "the real paste seam does not use the bounded main-thread writer"
        );
        assert!(
            command_body("pub fn copy_text(").contains("self_write::write_on_main_thread"),
            "the synchronous answer-copy command does not use the bounded main-thread writer"
        );
        let stack_writer = command_source
            .split_once("fn write_text_to_clipboard(")
            .expect("the synchronous stack writer")
            .1
            .split_once("// ─── Query latching")
            .expect("the section after the stack writer")
            .0;
        assert!(
            stack_writer.contains("self_write::write_on_main_thread"),
            "the synchronous stack commands do not use the bounded main-thread writer"
        );
        let _marker = crate::self_write::serialise_tests();
        let hub = hub(&[]);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let source = attach_clip(&store, "source waiting behind a hide", "2026-11-20T10:00:00.000Z");
        let clipboard = Arc::new(FakeClipboard::new());
        let before = clipboard.change_count();
        let paster = Arc::new(WatchingPaster::new(hub.panel.clone()));
        let held = crate::self_write::secrecy_transition();
        let waits = crate::self_write::inject_main_thread_waits(
            std::time::Duration::ZERO,
            std::time::Duration::ZERO,
        );

        let refused = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(deliver(
                &inline,
                Delivery {
                    store,
                    clipboard: clipboard.clone(),
                    paster: paster.clone(),
                    focused_app: Arc::new(FakeFocusedApp::with_app("com.example.target", "Target")),
                    expected_target: Some(1),
                    settings: hub.settings.clone(),
                    panels: hub.panels.clone(),
                    to_write: vec![("public.utf8-plain-text".into(), b"pasted".to_vec())],
                    provenance: crate::self_write::WriteProvenance::from_clips(&[source.id]),
                },
            ));
        drop(held);

        assert_eq!(
            waits.observed(),
            vec![(
                std::time::Duration::from_secs(2),
                std::time::Duration::from_millis(250),
            )],
            "the real paste seam did not carry the binding 250 ms lock deadline"
        );

        assert_eq!(
            refused,
            Err("Dibs is busy with your history. Try again in a moment.".into())
        );
        assert_eq!(
            clipboard.change_count(),
            before,
            "the refused paste changed the clipboard"
        );
        assert!(paster.seen().is_empty(), "a refused paste pressed Command-V");
        assert!(hub.panel.is_visible(), "the refusal was left in a hidden panel");
    }

    /// Paste one text clip through `deliver`, on a runtime of its own — synchronous, so the
    /// process-wide self-write marker's test lock is never held across an `.await`.
    fn paste_into(hub: &Hub, clipboard: Arc<FakeClipboard>, paster: Arc<dyn Paster>) -> Result<(), String> {
        paste_into_target(
            hub,
            clipboard,
            paster,
            Arc::new(FakeFocusedApp::with_app("com.example.target", "Target")),
            Some(1),
        )
    }

    fn paste_into_target(
        hub: &Hub,
        clipboard: Arc<FakeClipboard>,
        paster: Arc<dyn Paster>,
        focused_app: Arc<dyn crate::platform::FocusedApp>,
        expected_target: Option<i32>,
    ) -> Result<(), String> {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(deliver(
                &inline,
                Delivery {
                    store: Arc::new(Store::open_in_memory().unwrap()),
                    clipboard,
                    paster,
                    focused_app,
                    expected_target,
                    settings: hub.settings.clone(),
                    panels: hub.panels.clone(),
                    to_write: vec![("public.utf8-plain-text".into(), b"pasted".to_vec())],
                    provenance: crate::self_write::WriteProvenance::default(),
                },
            ))
    }

    /// The default path: the keystroke used to be posted and the panel hidden after, a race the
    /// panel could win — and while it is key, the ⌘V is Dibs's.
    #[test]
    fn the_keystroke_waits_for_the_panel_to_let_go_of_the_keyboard() {
        let _marker = crate::self_write::serialise_tests();
        let hub = hub(&[]);
        let paster = Arc::new(WatchingPaster::new(hub.panel.clone()));

        paste_into(&hub, Arc::new(FakeClipboard::new()), paster.clone()).unwrap();

        assert_eq!(
            paster.seen(),
            [(false, false)],
            "⌘V was pressed while Dibs's own panel was up and had the keyboard"
        );
        assert!(!hub.panel.is_visible());
        assert_eq!(
            hub.announced_hides.load(Ordering::SeqCst),
            1,
            "a paste that closes the hub says so, so the next open is fresh"
        );
    }

    /// The destination can change while Dibs rebuilds a large image. Bundle ids cannot catch two
    /// processes of the same app, so the process observed at the press must match the one pinned
    /// when the user chose Paste.
    #[test]
    fn a_paste_never_types_into_a_process_that_took_focus_while_it_was_preparing() {
        let _marker = crate::self_write::serialise_tests();
        let hub = hub(&[]);
        let clipboard = Arc::new(FakeClipboard::new());
        let paster = Arc::new(WatchingPaster::new(hub.panel.clone()));
        let focused = Arc::new(FakeFocusedApp::with_app("com.example.editor", "Editor"));
        focused.set_frontmost_process(2, "com.example.editor", "Editor");

        let refused = paste_into_target(
            &hub,
            clipboard.clone(),
            paster.clone(),
            focused,
            Some(1),
        );

        let refused = refused.expect_err("a changed target was pasted into");
        assert!(refused.starts_with("Copied, not pasted"), "the refusal hid that the copy succeeded: {refused}");
        assert!(
            refused.contains("application in front changed"),
            "the refusal did not name why the target was unsafe: {refused}"
        );
        assert!(
            refused.contains("Return to the application you meant to paste into"),
            "the refusal did not say how to paste into the intended target: {refused}"
        );
        assert!(paster.seen().is_empty(), "⌘V was sent to the process that took focus");
        assert!(hub.panel.is_visible(), "the refusal was left in a hidden panel");
    }

    /// A bounded exhaustive state-machine check. Target identity, panel ownership and held
    /// modifiers are the only press gates.
    #[test]
    fn every_activation_observation_presses_only_the_original_process() {
        use std::time::Duration;
        let held = [FREE, SHIFT, CONTROL];
        let waits = [
            Duration::ZERO,
            MODIFIER_RELEASE_WAIT,
            PANEL_RELEASE_WAIT,
            CONTROL_RELEASE_WAIT,
        ];
        for expected in [1, 2] {
            for observed in [None, Some(1), Some(2)] {
                for dibs_holds_keyboard in [false, true] {
                    for modifiers in held {
                        for waited in waits {
                            let observation = ActivationObservation {
                                expected_target: expected,
                                observed_target: observed,
                            };
                            let got = verified_press_step(
                                observation,
                                dibs_holds_keyboard,
                                modifiers,
                                waited,
                            );
                            if observed != Some(expected) {
                                assert_eq!(got, PressStep::RefuseTarget, "{observation:?}");
                            } else {
                                assert_eq!(
                                    got,
                                    press_step(dibs_holds_keyboard, modifiers, waited),
                                    "an unrelated observation changed the decision for {observation:?}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_delayed_receiver_reads_the_selected_clip_after_delivery_returns() {
        // Posting ⌘V only queues the event. A busy target may read the pasteboard after `deliver`
        // returns, so the selected clip must remain there; restoring the previous clipboard on a
        // timer makes that target silently paste the wrong value.
        let _marker = crate::self_write::serialise_tests();
        let hub = hub(&[]);
        let clipboard = Arc::new(FakeClipboard::new());
        clipboard.set_text("before");
        let before = clipboard.change_count();

        paste_into(
            &hub,
            clipboard.clone(),
            Arc::new(WatchingPaster::new(hub.panel.clone())),
        )
        .unwrap();

        assert_eq!(
            clipboard.read_at_most("public.utf8-plain-text", 64),
            crate::platform::FlavorRead::Bytes(b"pasted".to_vec()),
            "a target handling the queued paste after delivery returned read the old clipboard"
        );
        assert_eq!(
            clipboard.change_count(),
            before + 1,
            "a successful paste should write the selected clip once"
        );
    }

    struct ForeignWritingPaster {
        watching: WatchingPaster,
        clipboard: Arc<FakeClipboard>,
    }

    impl Paster for ForeignWritingPaster {
        fn paste(&self) -> crate::platform::Result<()> {
            self.watching.paste()?;
            self.clipboard.set_text("newer foreign copy");
            Ok(())
        }
        fn paste_plain(&self) -> crate::platform::Result<()> {
            self.paste()
        }
        fn is_permitted(&self) -> bool {
            true
        }
        fn paste_key(&self) -> crate::platform::Result<PasteKey> {
            self.watching.paste_key()
        }
        fn held_modifiers(&self) -> crate::platform::HeldModifiers {
            self.watching.held_modifiers()
        }
    }

    #[test]
    fn another_process_writing_during_the_paste_keeps_its_newer_copy() {
        let _marker = crate::self_write::serialise_tests();
        let hub = hub(&[]);
        let clipboard = Arc::new(FakeClipboard::new());
        clipboard.set_text("before");
        let paster = Arc::new(ForeignWritingPaster {
            watching: WatchingPaster::new(hub.panel.clone()),
            clipboard: clipboard.clone(),
        });

        paste_into(&hub, clipboard.clone(), paster).unwrap();

        assert_eq!(
            clipboard.read_at_most("public.utf8-plain-text", 64),
            crate::platform::FlavorRead::Bytes(b"newer foreign copy".to_vec()),
            "a later copy was overwritten after Dibs's paste write"
        );
    }

    #[test]
    fn pasting_over_a_concealed_clip_reads_no_concealed_data() {
        let _marker = crate::self_write::serialise_tests();
        let hub = hub(&[]);
        let clipboard = Arc::new(FakeClipboard::new());
        clipboard.set_concealed("a secret that must not be read");
        clipboard.reset_read_count();

        paste_into(
            &hub,
            clipboard.clone(),
            Arc::new(WatchingPaster::new(hub.panel.clone())),
        )
        .unwrap();

        assert_eq!(clipboard.read_call_count(), 0, "pasting read concealed bytes");
        assert_eq!(clipboard.types(), ["public.utf8-plain-text", crate::self_write::OWN_WRITE_UTI]);
    }

    #[test]
    fn pasting_over_a_multi_item_file_copy_reads_none_of_its_files() {
        let _marker = crate::self_write::serialise_tests();
        let hub = hub(&[]);
        let clipboard = Arc::new(FakeClipboard::new());
        clipboard.set_files(&["file:///one", "file:///two"], "one\ntwo");
        clipboard.reset_read_count();

        paste_into(
            &hub,
            clipboard.clone(),
            Arc::new(WatchingPaster::new(hub.panel.clone())),
        )
        .unwrap();

        assert_eq!(clipboard.read_call_count(), 0, "pasting read the previous file copy");
        assert_eq!(clipboard.types(), ["public.utf8-plain-text", crate::self_write::OWN_WRITE_UTI]);
    }

    #[test]
    fn a_failed_clipboard_write_never_presses_or_changes_the_previous_clipboard() {
        let _marker = crate::self_write::serialise_tests();
        let hub = hub(&[]);
        let clipboard = Arc::new(FakeClipboard::new());
        clipboard.set_text("before");
        let before = clipboard.change_count();
        let paster = Arc::new(WatchingPaster::new(hub.panel.clone()));
        let focused = Arc::new(FakeFocusedApp::with_app("com.example.target", "Target"));

        let failed = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(deliver(
                &inline,
                Delivery {
                    store: Arc::new(Store::open_in_memory().unwrap()),
                    clipboard: clipboard.clone(),
                    paster: paster.clone(),
                    focused_app: focused,
                    expected_target: Some(1),
                    settings: hub.settings.clone(),
                    panels: hub.panels.clone(),
                    // Empty writes are the fake and macOS implementations' deterministic failure.
                    to_write: Vec::new(),
                    provenance: crate::self_write::WriteProvenance::default(),
                },
            ));

        assert!(failed.is_err(), "the write failure was reported as a paste");
        assert!(paster.seen().is_empty(), "a key was sent after the write failed");
        assert_eq!(clipboard.change_count(), before, "the failed write changed the previous clipboard");
        assert_eq!(
            clipboard.read_at_most("public.utf8-plain-text", 64),
            crate::platform::FlavorRead::Bytes(b"before".to_vec())
        );
    }

    /// `behavior.keepOpenAfterPaste` pressed ⌘V with the panel key every time: the clip landed in
    /// Dibs's search field and the app the user was in got nothing.
    #[test]
    fn kept_open_the_panel_steps_aside_for_the_keystroke_and_comes_back_with_the_keyboard() {
        let _marker = crate::self_write::serialise_tests();
        let hub = hub(&[("behavior.keepOpenAfterPaste", true)]);
        let paster = Arc::new(WatchingPaster::new(hub.panel.clone()));

        paste_into(&hub, Arc::new(FakeClipboard::new()), paster.clone()).unwrap();

        assert_eq!(paster.seen(), [(false, false)], "⌘V reached Dibs's own panel");
        assert!(hub.panel.is_visible(), "kept open, the panel is back on screen");
        assert!(
            hub.panel.is_key(),
            "kept open but without the keyboard, the next ↓ and ↵ went into the user's document"
        );
        assert_eq!(
            hub.announced_hides.load(Ordering::SeqCst),
            0,
            "stepping aside is not closing: the hub keeps its search field"
        );
    }

    /// The refusals the user can act on come with the panel still up to show them — and after the
    /// copy, which is what the toast says happened.
    #[test]
    fn a_refused_paste_copies_and_leaves_the_panel_up_to_say_so() {
        let _marker = crate::self_write::serialise_tests();
        let hub = hub(&[]);
        let clipboard = Arc::new(FakeClipboard::new());

        let refused = paste_into(&hub, clipboard.clone(), Arc::new(FakePaster::denied()));

        assert_eq!(refused, Err(PlatformError::AccessibilityDenied.to_string()));
        assert_eq!(clipboard.types(), ["public.utf8-plain-text", crate::self_write::OWN_WRITE_UTI], "the clip was not copied");
        assert!(hub.panel.is_visible() && hub.panel.is_key(), "the panel moved for a refused paste");
    }

    /// A panel the hide never reaches. The ⌘V would type the clip into it, so it is not pressed.
    struct StuckKey(FakePanel);

    impl Panel for StuckKey {
        fn show(&self, at: PanelPosition) {
            self.0.show(at);
        }
        fn hide(&self) {
            self.0.hide();
        }
        fn is_visible(&self) -> bool {
            self.0.is_visible()
        }
        // It holds the keyboard whatever happens, so it is in use whenever it is on screen.
        fn is_in_use(&self) -> bool {
            self.0.is_visible()
        }
        fn has_keyboard(&self) -> bool {
            true
        }
        fn set_excluded_from_capture(&self, excluded: bool) {
            self.0.set_excluded_from_capture(excluded);
        }
        fn is_key(&self) -> bool {
            true
        }
        fn show_without_key(&self) {
            self.0.show_without_key();
        }
        fn make_key(&self) {}
    }

    /// Every call a panel is given, and when, around a `FakePanel` that keeps the state.
    struct Logged {
        inner: Arc<FakePanel>,
        log: std::sync::Mutex<Vec<(&'static str, std::time::Instant)>>,
    }

    impl Logged {
        fn note(&self, call: &'static str) {
            self.log.lock().unwrap().push((call, std::time::Instant::now()));
        }
        fn calls(&self) -> Vec<&'static str> {
            self.log.lock().unwrap().iter().map(|(call, _)| *call).collect()
        }
        fn at(&self, call: &str) -> std::time::Instant {
            self.log.lock().unwrap().iter().find(|(c, _)| *c == call).expect(call).1
        }
        fn last_at(&self, call: &str) -> std::time::Instant {
            self.log.lock().unwrap().iter().rev().find(|(c, _)| *c == call).expect(call).1
        }
    }

    impl Panel for Logged {
        fn show(&self, at: PanelPosition) {
            self.note("show");
            self.inner.show(at);
        }
        fn hide(&self) {
            self.note("hide");
            self.inner.hide();
        }
        fn is_visible(&self) -> bool {
            self.inner.is_visible()
        }
        fn is_in_use(&self) -> bool {
            self.inner.is_in_use()
        }
        fn has_keyboard(&self) -> bool {
            self.inner.has_keyboard()
        }
        fn set_excluded_from_capture(&self, excluded: bool) {
            self.inner.set_excluded_from_capture(excluded);
        }
        fn is_key(&self) -> bool {
            self.inner.is_key()
        }
        fn show_without_key(&self) {
            self.note("show_without_key");
            self.inner.show_without_key();
        }
        fn make_key(&self) {
            self.note("make_key");
            self.inner.make_key();
        }
    }

    /// The order is the fix: out of the way, ⌘V, back on screen without the keyboard, and only
    /// a moment later the keyboard — never at once, which could take the ⌘V back.
    #[test]
    fn kept_open_the_keyboard_comes_back_a_moment_after_the_keystroke_not_with_it() {
        let _marker = crate::self_write::serialise_tests();
        let inner = Arc::new(FakePanel::new());
        let logged = Arc::new(Logged {
            inner: inner.clone(),
            log: std::sync::Mutex::new(Vec::new()),
        });
        let hub = hub_with(logged.clone(), &[("behavior.keepOpenAfterPaste", true)]);
        let paster = Arc::new(WatchingPaster::new(inner.clone()));

        paste_into(&hub, Arc::new(FakeClipboard::new()), paster.clone()).unwrap();

        assert_eq!(paster.seen(), [(false, false)]);
        // The keyboard comes back through a show, which puts the panel on the active Space first
        // when it is not there (`give_the_keyboard_back`).
        assert_eq!(logged.calls(), ["show", "hide", "show_without_key", "show"]);
        assert_eq!(inner.shown_at().last(), Some(&PanelPosition::LastPosition), "it came back somewhere else");
        assert!(
            logged.last_at("show") - logged.at("show_without_key") >= KEYBOARD_BACK_AFTER,
            "the panel took the keyboard back with the ⌘V rather than after it"
        );
    }

    /// Kept open over a full-screen app, the panel brought back without the keyboard can land on
    /// the desktop's Space. `make_key` then made it key there — out of sight, holding the keyboard —
    /// and the next ↵ pasted again into a hub nobody could see. The show that gives the keyboard
    /// back moves it to the active Space first.
    #[test]
    fn a_kept_open_panel_back_on_another_space_is_moved_to_the_users_before_it_takes_the_keyboard() {
        let panel = Arc::new(FakePanel::new());
        let mut panels = crate::surfaces::Surfaces::new();
        panels.register(SurfaceId::Clipboard, panel.clone());
        panel.show_without_key();
        panel.leave_the_active_space();

        give_the_keyboard_back(&panels);

        assert!(panel.is_in_use(), "given the keyboard on a Space the user is not looking at");
        assert_eq!(panel.shown_at(), [PanelPosition::LastPosition]);
    }

    #[test]
    fn a_kept_open_panel_closed_before_the_keyboard_comes_back_stays_closed() {
        let panel = Arc::new(FakePanel::new());
        let mut panels = crate::surfaces::Surfaces::new();
        panels.register(SurfaceId::Clipboard, panel.clone());

        give_the_keyboard_back(&panels);

        assert!(!panel.is_visible() && !panel.is_key(), "a closed panel was given the keyboard");
    }

    #[test]
    fn a_panel_that_never_lets_go_of_the_keyboard_is_never_typed_into() {
        let _marker = crate::self_write::serialise_tests();
        let hub = hub_with(Arc::new(StuckKey(FakePanel::new())), &[]);
        let paster = Arc::new(WatchingPaster::new(hub.panel.clone()));

        let started = std::time::Instant::now();
        let refused = paste_into(&hub, Arc::new(FakeClipboard::new()), paster.clone());

        assert!(paster.seen().is_empty(), "⌘V was pressed into a panel that held the keyboard");
        // The sentence `refusedPasteBack` recognises: without it the toast is a red "Paste
        // failed" over a copy that happened.
        assert!(
            refused.as_ref().is_err_and(|e| e.ends_with(COPIED_NOT_PRESSED)),
            "the refusal must say the clip is on the clipboard: {refused:?}"
        );
        assert!(started.elapsed() >= PANEL_RELEASE_WAIT, "it gave up before the bound");
        assert!(
            hub.panels.get(SurfaceId::Clipboard).unwrap().is_visible(),
            "the panel saying so was left hidden"
        );
    }

    /// On the default path the panel is hidden before the press, so a press that failed toasted
    /// its message into a window nobody could see.
    #[test]
    fn a_failed_press_brings_the_hub_back_to_say_so_without_the_keyboard() {
        let _marker = crate::self_write::serialise_tests();
        let hub = hub(&[]);
        let paster = Arc::new(
            WatchingPaster::new(hub.panel.clone()).whose_press_fails("CGEventSource::new failed"),
        );

        let failed = paste_into(&hub, Arc::new(FakeClipboard::new()), paster.clone());

        assert!(failed.is_err());
        assert!(hub.panel.is_visible(), "the toast went to a hidden panel");
        assert!(
            !hub.panel.is_key(),
            "after a failed paste the user presses ⌘V in their document, not in Dibs"
        );
    }

    #[test]
    fn with_paste_back_off_the_clip_is_copied_and_nothing_is_pressed() {
        let _marker = crate::self_write::serialise_tests();
        let hub = hub(&[("behavior.pasteAutomatically", false)]);
        let paster = Arc::new(WatchingPaster::new(hub.panel.clone()));
        let clipboard = Arc::new(FakeClipboard::new());

        paste_into(&hub, clipboard.clone(), paster.clone()).unwrap();

        assert!(paster.seen().is_empty());
        assert_eq!(clipboard.types(), ["public.utf8-plain-text", crate::self_write::OWN_WRITE_UTI]);
        assert!(!hub.panel.is_visible());
    }

    use crate::platform::HeldModifiers;

    const FREE: HeldModifiers = HeldModifiers {
        control: false,
        shift_or_option: false,
    };
    const SHIFT: HeldModifiers = HeldModifiers {
        control: false,
        shift_or_option: true,
    };
    const CONTROL: HeldModifiers = HeldModifiers {
        control: true,
        shift_or_option: false,
    };

    #[test]
    fn the_keystroke_waits_for_dibs_to_let_go_and_no_longer() {
        use std::time::Duration;
        let ms = Duration::from_millis;
        assert_eq!(
            press_step(false, FREE, ms(0)),
            PressStep::Press,
            "a free keyboard is pressed at once"
        );
        assert_eq!(press_step(true, FREE, ms(0)), PressStep::Wait);
        assert_eq!(press_step(true, FREE, PANEL_RELEASE_WAIT - ms(1)), PressStep::Wait);
        assert_eq!(
            press_step(true, FREE, PANEL_RELEASE_WAIT),
            PressStep::Refuse,
            "a panel that never lets go is refused, not typed into"
        );
    }

    #[test]
    fn a_held_modifier_is_waited_out_but_not_for_ever() {
        use std::time::Duration;
        let ms = Duration::from_millis;
        assert_eq!(press_step(false, SHIFT, ms(0)), PressStep::Wait, "⇧ would ride on the ⌘V");
        assert_eq!(press_step(false, SHIFT, MODIFIER_RELEASE_WAIT - ms(1)), PressStep::Wait);
        assert_eq!(
            press_step(false, SHIFT, MODIFIER_RELEASE_WAIT),
            PressStep::Press,
            "a modifier held on purpose delays the paste the user chose; it does not cancel it"
        );
        assert_eq!(
            press_step(true, SHIFT, MODIFIER_RELEASE_WAIT),
            PressStep::Wait,
            "Dibs holding the keyboard is the stronger reason to wait"
        );
    }

    /// ⌃⌘V opens Dibs, so a ⌃ still held from it turned ↵ into ⌃⌘V — the panel again, not a
    /// paste. It is waited for longer than ⇧, and still not for ever.
    #[test]
    fn a_held_control_is_waited_for_longer_than_shift() {
        assert!(CONTROL_RELEASE_WAIT > MODIFIER_RELEASE_WAIT);
        assert_eq!(press_step(false, CONTROL, MODIFIER_RELEASE_WAIT), PressStep::Wait);
        assert_eq!(
            press_step(false, CONTROL, CONTROL_RELEASE_WAIT - std::time::Duration::from_millis(1)),
            PressStep::Wait
        );
        assert_eq!(press_step(false, CONTROL, CONTROL_RELEASE_WAIT), PressStep::Press);
    }

    /// ⇧↵ ("paste without formatting") pressed ⌘V a few milliseconds after the ↵, with the ⇧
    /// often still down — so the app saw ⇧⌘V.
    #[test]
    fn the_keystroke_waits_for_the_shift_of_shift_return_to_come_up() {
        let _marker = crate::self_write::serialise_tests();
        let hub = hub(&[]);
        let paster = Arc::new(WatchingPaster::new(hub.panel.clone()).holding_for(SHIFT, 3));

        paste_into(&hub, Arc::new(FakeClipboard::new()), paster.clone()).unwrap();

        assert_eq!(paster.seen().len(), 1, "the paste was not pressed once");
        assert!(
            paster.held_press_waited_out(MODIFIER_RELEASE_WAIT),
            "⌘V was pressed with ⇧ still down, before the wait's bound, which the app reads as ⇧⌘V"
        );
    }

    #[test]
    fn the_keystroke_waits_for_the_control_of_the_hotkey_to_come_up() {
        let _marker = crate::self_write::serialise_tests();
        let hub = hub(&[]);
        // Twenty looks is ~200 ms: past the ⇧ bound, inside the ⌃ one.
        let paster = Arc::new(WatchingPaster::new(hub.panel.clone()).holding_for(CONTROL, 20));

        paste_into(&hub, Arc::new(FakeClipboard::new()), paster.clone()).unwrap();

        assert_eq!(paster.seen().len(), 1);
        assert!(
            paster.held_press_waited_out(CONTROL_RELEASE_WAIT),
            "⌘V was pressed with ⌃ still down, before the wait's bound — ⌃⌘V, which reopens Dibs \
             instead of pasting"
        );
    }

    // ─── Paste readiness ─────────────────────────────────────────────────────

    #[test]
    fn a_working_machine_reports_no_reason_paste_could_fail() {
        // The negative case, first, because it is the one that can silently invert: a layout
        // name reported on an ordinary keyboard would show every user a banner saying paste
        // cannot work while it works. That is §1.1's mirror image and costs the same trust.
        let readiness = PasteReadiness::read(&crate::platform::fake::FakePaster::new());

        assert!(readiness.accessibility);
        assert_eq!(readiness.layout_without_v, None);
    }

    #[test]
    fn a_layout_with_no_v_is_named_even_though_the_permission_is_granted() {
        // `com.apple.keylayout.Turkmen` ships with macOS and the Turkmen alphabet has no `v`,
        // so paste-back cannot work on a machine whose permissions are entirely in order.
        // Carrying the *name* is the whole point: "paste failed" sends this user to System
        // Settings to switch on a grant they already have (§1.1).
        let readiness = PasteReadiness::read(
            &crate::platform::fake::FakePaster::on_layout_with_no_v("Turkmen"),
        );

        assert!(readiness.accessibility, "the grant is not what is wrong here");
        assert_eq!(readiness.layout_without_v.as_deref(), Some("Turkmen"));
    }

    #[test]
    fn a_denied_permission_on_an_ordinary_layout_names_no_layout() {
        // The common degraded machine: the grant is missing, the keyboard is fine. A layout
        // name here would send the user to change input source for nothing.
        let readiness = PasteReadiness::read(&crate::platform::fake::FakePaster::denied());

        assert!(!readiness.accessibility);
        assert_eq!(readiness.layout_without_v, None);
    }

    #[test]
    fn both_failure_modes_survive_being_true_at_once() {
        // A real machine can be both, and a verdict that picked one would lose the other —
        // which is how a user grants the permission, finds paste still broken, and has
        // nothing new to read. Reporting both facts is this layer's job; choosing which
        // sentence the banner says is `usePasteReadiness.ts`'s.
        let readiness = PasteReadiness::read(
            &crate::platform::fake::FakePaster::on_layout_with_no_v("Turkmen")
                .with_permission_denied(),
        );

        assert!(!readiness.accessibility);
        assert_eq!(readiness.layout_without_v.as_deref(), Some("Turkmen"));
    }

    /// Exports the settings schema for the browser dev harness.
    ///
    /// The harness needs the schema to render the settings UI, and a hand-written
    /// copy in `src/ipc/mock.ts` would silently drift from Rust the first time
    /// someone appended a setting. Generating it is the same argument as ts-rs
    /// generating the type definitions: one source of truth, and staleness becomes
    /// a diff rather than a bug.
    ///
    /// Written as a test because that is what `cargo test` already runs — the same
    /// mechanism ts-rs uses.
    #[test]
    fn export_settings_schema_fixture() {
        let schema = get_settings_schema();
        assert!(
            schema.len() > 20,
            "schema looks truncated: only {} entries",
            schema.len()
        );

        let json = serde_json::to_string_pretty(&schema).expect("schema serialises");
        let path = std::path::Path::new("../src/fixtures/settings-schema.json");

        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("fixtures dir");
        }
        std::fs::write(path, json + "\n").expect("write schema fixture");
    }

    /// The JSON *shape* of a value: every object's keys, every array's element, every scalar's
    /// type. Elements of one array are merged, and a `null` gives way to anything, so an
    /// `Option` that is `Some` anywhere in the sample is described by what it holds.
    fn wire_shape(value: &serde_json::Value) -> serde_json::Value {
        use serde_json::Value;
        fn is_null(shape: &Value) -> bool {
            matches!(shape, Value::String(name) if name == "null")
        }
        fn merge(a: Value, b: Value) -> Value {
            if is_null(&a) {
                return b;
            }
            if is_null(&b) {
                return a;
            }
            match (a, b) {
                (Value::Object(mut a), Value::Object(b)) => {
                    for (key, shape) in b {
                        let merged = match a.remove(&key) {
                            Some(existing) => merge(existing, shape),
                            None => shape,
                        };
                        a.insert(key, merged);
                    }
                    Value::Object(a)
                }
                (a, _) => a,
            }
        }
        match value {
            Value::Null => Value::String("null".into()),
            Value::Bool(_) => Value::String("boolean".into()),
            Value::Number(_) => Value::String("number".into()),
            Value::String(_) => Value::String("string".into()),
            Value::Array(items) => Value::Array(
                items
                    .iter()
                    .map(wire_shape)
                    .reduce(merge)
                    .into_iter()
                    .collect(),
            ),
            Value::Object(fields) => Value::Object(
                fields.iter().map(|(key, field)| (key.clone(), wire_shape(field))).collect(),
            ),
        }
    }

    /// Exports what the answers Ask reads *look like* on the wire, for the test that holds every
    /// TypeScript double to them (`src/ipc/wireShapes.test.ts`).
    ///
    /// These have no ts-rs binding: their TypeScript types are written by hand in
    /// `src/surfaces/ask/types.ts`, so nothing compared the two sides, and they disagreed.
    /// `get_conversation` answers `LoadedConversation` — `{ conversation, messages }`, nested —
    /// while the type and every double but one said a flat `Conversation`, so a resumed thread's
    /// `id` was `undefined` and its next question forked a new conversation. And
    /// `get_selected_text` answered a bare string where the type said an object (it is gone; its
    /// successor `ask_selection` is here, with the other answers stream A's webview declares by
    /// hand: `ask_on_device_status` and `ask_verb`).
    ///
    /// Built through the commands' own code paths (the store, `ask_selection_read`), and written as
    /// shapes rather than values because ids and timestamps change on every run: a fixture that
    /// churned would be committed stale.
    #[test]
    fn export_wire_shapes_fixture() {
        use crate::ai::provider::{Role, Usage};
        use crate::store::conversations as chats;

        let store = crate::store::Store::open_in_memory().unwrap();
        let chat = chats::create(&store, "anthropic", "claude-opus-5", "A title").unwrap();
        chats::append_message(&store, &chat.id, Role::User, "a question", None).unwrap();
        let usage = Usage { input_tokens: 3, output_tokens: 5 };
        chats::append_message(&store, &chat.id, Role::Assistant, "an answer", Some(usage)).unwrap();
        chats::upsert_prompt(&store, "tr", "Translate", "{{input}}", Some("anthropic"), Some("m"))
            .unwrap();

        let focused = crate::platform::fake::FakeFocusedApp::with_app("com.apple.Safari", "Safari");
        focused.set_selection(Some("the selected words"));
        let (_dir, settings) = settings_as_shipped();
        settings.set(crate::ai::ENABLED_KEY, serde_json::json!(true)).unwrap();
        let on_device = crate::ai::on_device::status(
            &crate::ai::apple::Availability::Unavailable(crate::ai::apple::Reason::AppleIntelligenceNotEnabled),
            crate::ai::on_device::Facts { ask_on: true, apple_chosen: true, turns_on_by_itself: false },
            Some(crate::ai::on_device::NOTICE.to_owned()),
        );
        let verb = AskVerbResult::Started(AskVerbStarted {
            started: true,
            title: crate::ai::presets::Verb::Summarise.title(None),
            via: "Apple on-device model · Apple on-device".into(),
            on_device: true,
            source_label: "a clip".into(),
            chars: 9,
            truncated: false,
        });

        let answers = serde_json::json!({
            "get_conversation": chats::load(&store, &chat.id).unwrap(),
            "list_conversations": chats::list_summaries(&store, "", 50, chats::Within::Everything).unwrap(),
            "list_saved_prompts": chats::list_prompts(&store).unwrap(),
            "ask_selection": ask_selection_read(&focused, &settings, "com.ataiva.dibs"),
            "ask_on_device_status": on_device,
            "ask_verb": verb,
        });
        assert!(answers["ask_selection"].is_object(), "the sample selection was not offered");
        assert!(answers["get_conversation"].is_object(), "the sample thread did not load");

        let json = serde_json::to_string_pretty(&wire_shape(&answers)).expect("shapes serialise");
        std::fs::write("../src/fixtures/wire-shapes.json", json + "\n").expect("write the shapes");
    }

    /// `list_actions({clipId})` read the clip's whole text to decide what to offer, and
    /// nothing in that decision reads it. Every verb of the shipped registry is judged here
    /// both ways, over clips whose verdicts differ — a long text, a URL, a hidden one — and
    /// the verdict without the text must be the verdict with it.
    #[test]
    fn the_palette_judges_a_clip_without_reading_its_text_and_judges_it_the_same() {
        use crate::contracts::ClipKind;
        use crate::store::clips::{self, FlavorBytes, NewClip, NewFlavor};

        let store = Store::open_in_memory().unwrap();
        let add = |kind: ClipKind, text: &str, hash: &str| {
            let clip = clips::insert(
                &store,
                &NewClip {
                    id: clips::new_id(),
                    kind,
                    hash: hash.into(),
                    preview_text: text.chars().take(64).collect(),
                    source: crate::contracts::ClipSource { bundle_id: None, app_name: None },
                    meta: serde_json::json!({}),
                    flavors: vec![NewFlavor {
                        uti: "public.utf8-plain-text".into(),
                        bytes: FlavorBytes::Inline(text.as_bytes().to_vec()),
                    }],
                    copied_at: "2026-10-26T10:00:00Z".into(),
                },
            )
            .unwrap();
            (clip.id, text.len())
        };
        let long = "a long document ".repeat(4096);
        let long = add(ClipKind::Text, &long, "h-long");
        let url = add(ClipKind::Url, "https://example.com/a/page", "h-url");
        let hidden = add(ClipKind::Text, "hunter2", "h-hidden");
        clips::set_secret(&store, &hidden.0, true).unwrap();

        let registry = shipped_registry();
        let dir = tempfile::TempDir::new().unwrap();
        let apps = unwalked_catalog(dir.path());
        let frecency = crate::actions::frecency::InMemoryFrecency::new();
        let now = std::time::SystemTime::now();
        let offered = |ctx: &crate::actions::ActionContext| -> Vec<String> {
            crate::actions::ranking::rank_descriptors_all(
                &registry,
                apps.as_ref(),
                ctx,
                "",
                &frecency,
                now,
            )
            .into_iter()
            .map(|action| action.id)
            .collect()
        };

        for (id, length) in [&long, &url, &hidden] {
            let judged =
                action_context(&store, &apps, Some(id), None, None, "", ClipText::Unread).unwrap();
            let run = action_context(&store, &apps, Some(id), None, None, "", ClipText::Full).unwrap();
            assert!(judged.text().is_empty(), "the verdict read the text");
            assert_eq!(run.text().len(), *length, "a run must carry the whole text");
            assert_eq!(offered(&judged), offered(&run));
        }
        let judged =
            action_context(&store, &apps, Some(&long.0), None, None, "", ClipText::Unread).unwrap();
        assert!(!offered(&judged).is_empty(), "a text clip was offered no verbs at all");
    }

    /// A disk with a file outside Dibs's folders and one inside, for the file-noun tests.
    fn file_noun_disk() -> (tempfile::TempDir, std::path::PathBuf, Vec<std::path::PathBuf>) {
        let root = tempfile::TempDir::new().unwrap();
        let base = std::fs::canonicalize(root.path()).unwrap();
        let own = base.join("Library/Application Support/com.ataiva.dibs");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("dibs.db"), "history").unwrap();
        std::fs::write(base.join("invoice.pdf"), "%PDF").unwrap();
        (root, base, vec![own])
    }

    #[test]
    fn a_file_path_becomes_the_palettes_noun_and_is_offered_no_verb_for_another_noun() {
        // The seam the File verbs (stream F) land on: today no verb is `ActionKind::File`, so
        // a file context must be offered nothing that needs a clip or an application —
        // *Pretty-print JSON* on `invoice.pdf` is the failure `ActionKind::App` was made to
        // stop, one noun along.
        let store = Store::open_in_memory().unwrap();
        let dir = tempfile::TempDir::new().unwrap();
        let apps = unwalked_catalog(dir.path());
        let (_root, base, own) = file_noun_disk();
        let path = base.join("invoice.pdf");
        let path = path.to_str().unwrap();

        let ctx = action_context(
            &store,
            &apps,
            None,
            None,
            Some(FileArg { path, own_folders: &own }),
            "",
            ClipText::Unread,
        )
        .unwrap();
        assert_eq!(ctx.file().map(|f| f.path.as_path()), Some(std::path::Path::new(path)));
        assert!(ctx.clip().is_none() && ctx.app().is_none());

        let registry = shipped_registry();
        let frecency = crate::actions::frecency::InMemoryFrecency::new();
        let offered = crate::actions::ranking::rank_descriptors_all(
            &registry,
            apps.as_ref(),
            &ctx,
            "",
            &frecency,
            std::time::SystemTime::now(),
        );
        let wrong: Vec<_> = offered
            .iter()
            .filter(|a| matches!(a.kind, crate::contracts::ActionKind::Clip | crate::contracts::ActionKind::App))
            .map(|a| a.id.clone())
            .collect();
        assert!(wrong.is_empty(), "a file was offered another noun's verbs: {wrong:?}");
    }

    #[test]
    fn a_file_path_into_dibs_own_folders_or_beside_another_noun_is_refused() {
        let store = Store::open_in_memory().unwrap();
        let dir = tempfile::TempDir::new().unwrap();
        let apps = unwalked_catalog(dir.path());
        let (_root, base, own) = file_noun_disk();

        let history = own[0].join("dibs.db");
        let refused = action_context(
            &store,
            &apps,
            None,
            None,
            Some(FileArg { path: history.to_str().unwrap(), own_folders: &own }),
            "",
            ClipText::Full,
        );
        assert_eq!(
            refused.err(),
            Some(crate::actions::FileRefusal::DibsOwn.to_string())
        );

        // Two nouns is a caller's bug, said rather than resolved by precedence.
        let invoice = base.join("invoice.pdf");
        let both = action_context(
            &store,
            &apps,
            Some("0192f8c1-0000-7000-8000-000000000000"),
            None,
            Some(FileArg { path: invoice.to_str().unwrap(), own_folders: &own }),
            "",
            ClipText::Full,
        );
        assert!(both.is_err(), "a file and a clip were both taken");
    }

    #[test]
    fn dibs_own_folders_are_its_data_and_cache_folders_and_its_log_each_once() {
        // On macOS Tauri's config, data and local-data folders are one path; listed once each,
        // so a refusal is checked against each folder once rather than three times.
        let support = std::path::PathBuf::from("/Users/me/Library/Application Support/com.ataiva.dibs");
        let caches = std::path::PathBuf::from("/Users/me/Library/Caches/com.ataiva.dibs");
        let own = own_folders_from(
            [support.clone(), support.clone(), support.clone(), caches.clone()],
            Some(std::path::Path::new("/Users/me")),
        );
        assert_eq!(
            own,
            vec![
                support,
                caches,
                std::path::PathBuf::from("/Users/me/Library/Logs/Dibs"),
            ]
        );
    }

    /// The verb families `lib.rs` adds to the shipped `Registry` beyond the built-ins.
    ///
    /// Named here because the browser harness's action fixture has to be the *whole*
    /// palette, and the four families are assembled inline in `lib.rs` rather than behind
    /// one constructor. `the_action_fixture_covers_every_verb_family_lib_registers` reads
    /// `lib.rs` and asserts this list is still complete, so a fifth family cannot land
    /// with the fixture quietly missing 28 verbs.
    static EXTRA_VERB_FAMILIES: &[&str] = &["appverbs", "fileverbs", "obsidian", "openers", "save", "structure", "system"];

    /// The shipped registry, built from the same four sources `lib.rs` builds it from.
    ///
    /// Behind the platform *fakes*, which is the only reason this can run in a unit test:
    /// the real `MacBundles` puts a live `NSFileManager` behind every verb, and
    /// `MacSystemControls` can put the machine to sleep. Neither is needed to ask what the
    /// palette *contains* (AGENTS.md §1.5 — the decisions are testable with no Mac).
    #[cfg(test)]
    fn shipped_registry() -> crate::actions::Registry {
        use crate::actions::system::fake::{FakeSystem, FakeWindows};
        use crate::platform::geometry::Rect;

        let bundles: Arc<dyn crate::platform::Bundles> =
            Arc::new(crate::platform::fake::FakeBundles::new());
        let controls: Arc<dyn crate::platform::SystemControls> = Arc::new(FakeSystem::new());
        let windows: Arc<dyn crate::platform::Windows> = Arc::new(FakeWindows::on(
            Rect::new(0.0, 0.0, 1920.0, 1080.0),
            Rect::new(100.0, 100.0, 800.0, 600.0),
        ));

        let mut registry = crate::actions::Registry::with_builtins();
        // The file verbs, behind the same fakes: what the palette offers for a file row.
        for verb in crate::actions::fileverbs::all(crate::actions::fileverbs::FileDeps {
            files: Arc::new(crate::files::Files::new(bundles.clone(), std::path::PathBuf::from("/Users/me"))),
            store: Arc::new(Store::open_in_memory().unwrap()),
            settings: Arc::new(crate::settings::Settings::load(std::path::Path::new("/nonexistent/dibs-fileverbs-tests"))),
            clipboard: Arc::new(crate::platform::fake::FakeClipboard::new()),
            focused_app: Arc::new(crate::platform::fake::FakeFocusedApp::new()),
            app_data_dir: std::env::temp_dir(),
            announce_clip: Arc::new(|_| {}),
            shell: Arc::new(crate::files::system::NoShell),
            runner: Arc::new(crate::files::system::FakeRunner::default()),
            recognizer: None,
            vault: None,
            confirmer: Arc::new(crate::actions::fileverbs::Answer(false)),
        }) {
            registry.register(verb).expect("the file verb list is malformed");
        }
        for verb in crate::actions::appverbs::all(bundles.clone()) {
            registry.register(verb).expect("the app verb list is malformed");
        }
        // `recall::back`'s two verbs, registered beside the openers as `lib.rs` registers them.
        // Not an `actions::<family>::all()`, so the family check below cannot see them; they are
        // named here so the harness's palette has them all the same.
        for verb in crate::recall::back::actions(bundles.clone()) {
            registry.register(verb).expect("the recall verb list is malformed");
        }
        for verb in crate::actions::openers::all(bundles) {
            registry.register(verb).expect("the opener list is malformed");
        }
        for verb in crate::actions::save::all(
            Arc::new(crate::platform::fake::FakeSaveDialog::cancelled()),
            Arc::new(|_: &str| Ok(None)),
        ) {
            registry.register(verb).expect("the save verb list is malformed");
        }
        for verb in crate::actions::system::all(controls, windows) {
            registry.register(verb).expect("the system verb list is malformed");
        }
        // With an asker, so `ai.structure` is in the catalogue the harness serves, and with a
        // recogniser and an image reader, so `structure.fromImage` is too — as `lib.rs` builds
        // it with Vision's `MacTextRecognizer`.
        let image: crate::actions::save::ImageReader = Arc::new(|_: &str| Ok(None));
        for verb in crate::actions::structure::all(crate::actions::structure::Deps {
            asker: Some(Arc::new(crate::actions::structure::ai::ScriptedAsker::answering("NO_TABLE"))),
            recognizer: Some(Arc::new(crate::actions::structure::image::FakeRecognizer::default())),
            image: Some(image),
            ..crate::actions::structure::Deps::text_only()
        }) {
            registry.register(verb).expect("the structure verb list is malformed");
        }
        for verb in crate::actions::obsidian::all(crate::vault::Vault::fixture()) {
            registry.register(verb).expect("the Obsidian verb list is malformed");
        }
        // "Add to board…", "Remove from board…" and "New snippet from clip…", as `lib.rs` registers
        // them. Not `actions::<family>::all()`, so the family check below cannot see them; named
        // here so the harness's palette has them all the same (`boards/`, `snippets/`).
        let boarded = Arc::new(crate::boards::index::BoardIndex::new());
        for verb in crate::boards::verbs::all(boarded).into_iter().chain(crate::snippets::verbs::all(Arc::new(crate::settings::Settings::load(std::path::Path::new("/nonexistent/dibs-shipped-registry"))))) {
            registry.register(verb).expect("the board and snippet verb list is malformed");
        }
        // "Make a note" and "Make a sticky", as `lib.rs` registers them (`stickies::from_clip`).
        for verb in crate::stickies::from_clip::all(Arc::new(crate::settings::Settings::load(std::path::Path::new("/nonexistent/dibs-shipped-registry")))) {
            registry.register(verb).expect("the note-from-clip verb list is malformed");
        }
        // "Copy text from image" and a note or a sticky of it, as `lib.rs` registers them
        // (`recall::image_text`), with a recogniser so they are offered.
        for verb in crate::recall::image_text::all(
            Arc::new(crate::recall::ocr::FakeRecognizer::new()),
            Arc::new(crate::settings::Settings::load(std::path::Path::new("/nonexistent/dibs-shipped-registry"))),
        ) {
            registry.register(verb).expect("the image-text verb list is malformed");
        }
        registry
    }

    /// Exports the ⌘K catalogue for the browser dev harness.
    ///
    /// Same argument as `export_settings_schema_fixture` above, and the same mechanism: a
    /// hand-written roster in `src/ipc/mock.ts` would drift from the registry the first
    /// time a verb was added or renamed — and it already had, in the *other* direction.
    /// `src/surfaces/actions/devBackend.ts` carries 28 hand-written descriptors none of
    /// which are `source: 'registry'`, so `launcherIpc::commandsOnly` — which filters on
    /// exactly that field — found nothing in a browser tab. A fixture generated from
    /// `RankedAction` cannot make that mistake, because the field is on the wire or the
    /// serialisation does not compile.
    ///
    /// Byte-stable: `frecency::factor(None, _)` is `1.0` regardless of the clock, so an
    /// empty `InMemoryFrecency` makes the whole file independent of when it was written
    /// and regenerating it never churns the diff.
    #[test]
    fn export_action_catalog_fixture() {
        let catalog = crate::actions::ranking::catalog_descriptors(
            &shipped_registry(),
            &crate::actions::frecency::InMemoryFrecency::new(),
            std::time::UNIX_EPOCH,
        );

        assert!(
            catalog.len() > 40,
            "the catalogue looks truncated: only {} verbs, and the shipped registry is \
             the built-ins plus {} more families",
            catalog.len(),
            EXTRA_VERB_FAMILIES.len()
        );

        let json = serde_json::to_string_pretty(&catalog).expect("the catalogue serialises");
        let path = std::path::Path::new("../src/fixtures/actions.json");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("fixtures dir");
        }
        std::fs::write(path, json + "\n").expect("write the action fixture");
    }

    #[test]
    fn the_action_fixture_covers_every_verb_family_lib_registers() {
        // `shipped_registry` above is a second copy of `lib.rs:307-333`, and a second copy
        // is exactly what rots: a fifth `actions::<family>::all()` added to the real
        // assembly would leave the harness serving a palette that is missing it, with
        // nothing failing. So the copy is checked against the original as source text —
        // the technique `tests/ipc_contract.rs` uses on the IPC seam, for the same reason.
        let lib = include_str!("../lib.rs");
        let registered: std::collections::BTreeSet<String> = lib
            .split("actions::")
            .skip(1)
            .filter_map(|rest| {
                let family: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '_')
                    .collect();
                // Bounded to the identifier immediately after `actions::`, because
                // `split_once("::all(")` would happily match an `::all(` fifty lines later
                // and report `Registry` as a verb family.
                rest[family.len()..]
                    .starts_with("::all(")
                    .then_some(family)
            })
            .collect();

        let covered: std::collections::BTreeSet<String> =
            EXTRA_VERB_FAMILIES.iter().map(|f| (*f).to_owned()).collect();

        assert_eq!(
            registered, covered,
            "lib.rs registers verb families the harness fixture does not build (or the \
             other way round). Update EXTRA_VERB_FAMILIES and `shipped_registry`, then \
             re-run `cargo test export_action_catalog_fixture`."
        );
    }

    #[test]
    fn every_schema_entry_serialises_its_kind_as_a_tagged_object() {
        // The settings UI switches on `kind.type`, so an entry that serialised to
        // a bare string would render as nothing at all.
        for dto in get_settings_schema() {
            let tag = dto.kind.get("type").and_then(|t| t.as_str());
            assert!(
                tag.is_some(),
                "{}: kind {:?} has no `type` tag",
                dto.key,
                dto.kind
            );
        }
    }

    #[test]
    fn int_settings_carry_their_bounds() {
        // Without min/max the UI cannot build a valid input, and the user gets a
        // rejection from the validator instead of a control that cannot be wrong.
        let schema = get_settings_schema();
        let history = schema
            .iter()
            .find(|d| d.key == "clipboard.historySize")
            .expect("historySize present");

        assert_eq!(history.kind["type"], "int");
        assert_eq!(history.kind["min"], 0, "0 means unlimited (spec §15.5.1)");
        assert_eq!(history.kind["max"], 1_000_000);
    }

    // ─── Ask AI switched off ─────────────────────────────────────────────────

    fn settings_as_shipped() -> (tempfile::TempDir, crate::settings::Settings) {
        let dir = tempfile::tempdir().unwrap();
        let settings = crate::settings::Settings::load(dir.path());
        (dir, settings)
    }

    #[test]
    fn the_palette_withholds_ai_verbs_while_ai_is_off_and_nothing_else() {
        // AGENTS.md §1.1: "Ask AI about this" with AI off opens a surface that is not
        // drawn, which is a verb that silently does nothing. Asserted over the *shipped*
        // registry so the test cannot pass by there being no AI verb to withhold.
        let catalog = crate::actions::ranking::catalog_descriptors(
            &shipped_registry(),
            &crate::actions::frecency::InMemoryFrecency::new(),
            std::time::UNIX_EPOCH,
        );
        let ai_verbs = catalog.iter().filter(|a| crate::ai::is_ai_verb(&a.id)).count();
        assert!(ai_verbs > 0, "the shipped registry has no ai.* verb; this test is vacuous");

        // The shell's verbs are the palette's other switched-off feature (`shell.enabled`, off as
        // shipped too), so "nothing else" is now "nothing but those": turned on here, so this
        // test stays about Ask, and `the_palette_withholds_shell_verbs_while_the_shell_is_off`
        // holds the other half.
        let (_dir, settings) = settings_as_shipped();
        settings.set(crate::shell::KEY_ENABLED, serde_json::json!(true)).unwrap();
        let offered = withhold_verbs(catalog.clone(), &settings);
        assert!(
            offered.iter().all(|a| !crate::ai::is_ai_verb(&a.id)),
            "offered with AI off: {:?}",
            offered.iter().filter(|a| crate::ai::is_ai_verb(&a.id)).map(|a| &a.id).collect::<Vec<_>>()
        );
        assert_eq!(offered.len(), catalog.len() - ai_verbs, "a non-AI verb went missing too");

        settings.set(crate::ai::ENABLED_KEY, serde_json::json!(true)).unwrap();
        assert_eq!(withhold_verbs(catalog.clone(), &settings).len(), catalog.len());
    }

    /// I6 of the 0.3.0 integration hunt: a file's *Ask about this* was offered with Ask off — it
    /// is `files.ask`, outside the `ai.` namespace the palette held back.
    #[test]
    fn a_files_ask_about_this_is_not_offered_while_ask_is_off() {
        let catalog = crate::actions::ranking::catalog_descriptors(
            &shipped_registry(),
            &crate::actions::frecency::InMemoryFrecency::new(),
            std::time::UNIX_EPOCH,
        );
        assert!(catalog.iter().any(|a| a.id == "files.ask"), "the shipped registry has no files.ask; this test is vacuous");
        let (_dir, settings) = settings_as_shipped();
        assert!(!withhold_verbs(catalog.clone(), &settings).iter().any(|a| a.id == "files.ask"));
        assert!(refuse_withheld_verb("files.ask", &settings).is_err());
        settings.set(crate::ai::ENABLED_KEY, serde_json::json!(true)).unwrap();
        assert!(withhold_verbs(catalog, &settings).iter().any(|a| a.id == "files.ask"));
    }

    #[test]
    fn shell_commands_are_taken_from_the_clipboard_panel_and_no_other_page() {
        assert_eq!(require_panel("clipboard"), Ok(()));
        for other in ["ask", "settings", "", "clipboard-2"] {
            assert!(require_panel(other).is_err(), "{other}");
        }
    }

    #[test]
    fn the_clipboard_run_as_code_is_read_only_when_it_is_not_private() {
        let clipboard = crate::platform::fake::FakeClipboard::new();
        clipboard.set_contents(&[(crate::capture::classify::UTI_TEXT, b"echo hi".to_vec())]);
        assert_eq!(pasteboard_text(&clipboard).unwrap(), "echo hi");
        clipboard.set_contents(&[
            ("org.nspasteboard.ConcealedType", Vec::new()),
            (crate::capture::classify::UTI_TEXT, b"hunter2".to_vec()),
        ]);
        let refused = pasteboard_text(&clipboard).unwrap_err();
        assert!(refused.contains("private") && !refused.contains("hunter2"), "{refused}");
        // Something that is not plain text is what `pbpaste` would convert: not shown, not run.
        clipboard.set_contents(&[("public.rtf", b"{\\rtf1 rm -rf ~}".to_vec())]);
        assert!(pasteboard_text(&clipboard).is_err());
        clipboard.set_contents(&[]);
        assert_eq!(pasteboard_text(&clipboard).unwrap(), "");
    }

    #[test]
    fn the_palette_withholds_shell_verbs_while_the_shell_is_off() {
        // "Pipe into command…" with the shell off would open a scope that refuses to run anything
        // — a verb that silently does nothing (AGENTS.md §1.1). Over the shipped registry, so the
        // test cannot pass by there being no shell verb.
        let catalog = crate::actions::ranking::catalog_descriptors(
            &shipped_registry(),
            &crate::actions::frecency::InMemoryFrecency::new(),
            std::time::UNIX_EPOCH,
        );
        let is_shell = |id: &str| id.starts_with("shell.");
        let shell_verbs = catalog.iter().filter(|a| is_shell(&a.id)).count();
        assert!(shell_verbs > 0, "the shipped registry has no shell.* verb; this test is vacuous");

        let (_dir, settings) = settings_as_shipped();
        settings.set(crate::ai::ENABLED_KEY, serde_json::json!(true)).unwrap();
        let offered = withhold_verbs(catalog.clone(), &settings);
        assert!(offered.iter().all(|a| !is_shell(&a.id)));
        assert_eq!(offered.len(), catalog.len() - shell_verbs, "a non-shell verb went missing too");
        assert!(refuse_withheld_verb("shell.pipe", &settings).unwrap_err().contains("Settings"));

        settings.set(crate::shell::KEY_ENABLED, serde_json::json!(true)).unwrap();
        assert_eq!(withhold_verbs(catalog.clone(), &settings).len(), catalog.len());
        assert_eq!(refuse_withheld_verb("shell.pipe", &settings), Ok(()));
    }

    #[test]
    fn an_ai_verb_refuses_to_run_while_ai_is_off_and_says_where_the_switch_is() {
        // The palette not listing it is not enough: the panel holds a catalogue fetched
        // before the switch moved, and `run_action` takes any id it is handed.
        let (_dir, settings) = settings_as_shipped();

        let refused = refuse_withheld_verb("ai.ask", &settings).expect_err("ai.ask ran with AI off");
        assert!(refused.contains("Settings"), "{refused}");
        assert_eq!(refuse_withheld_verb("case.upper", &settings), Ok(()));

        settings.set(crate::ai::ENABLED_KEY, serde_json::json!(true)).unwrap();
        assert_eq!(refuse_withheld_verb("ai.ask", &settings), Ok(()));
    }

    #[test]
    fn the_frontmost_selection_is_not_read_while_ai_is_off() {
        // `ask_selection` reads another application's selection over Accessibility, and its
        // callers are Ask's chip and the hub's Selection row — the hub mounts at every launch,
        // so it would run whether or not the user ever used Ask. With AI off it must read
        // nothing — counted, because `None` alone also passes for a body that reads the selection
        // and then throws it away.
        let focused = crate::platform::fake::FakeFocusedApp::with_app("com.apple.TextEdit", "TextEdit");
        focused.set_selection(Some("a sentence in a text field"));
        let (_dir, settings) = settings_as_shipped();

        assert_eq!(ask_selection_read(&focused, &settings, "com.ataiva.dibs"), None);
        assert_eq!(focused.selection_reads(), 0, "the selection was read while AI is off");

        settings.set(crate::ai::ENABLED_KEY, serde_json::json!(true)).unwrap();
        assert_eq!(
            ask_selection_read(&focused, &settings, "com.ataiva.dibs").map(|s| s.text).as_deref(),
            Some("a sentence in a text field")
        );
        assert_eq!(focused.selection_reads(), 1, "and the counter is live");
    }

    #[test]
    fn the_clip_a_question_handed_over_is_cited_on_its_answer_before_anything_else_the_turn_says() {
        // The UI re-check, #25: the model is not shown a handed clip's id any more, so it can no
        // longer cite the clip "Ask AI about this" asked about. Rust does: a card with a way back to
        // it, before the turn's first event — so the panel, which stops listening at `ai:done`,
        // always hears it — and once.
        use crate::ai::service::{AiEventSink, TurnOutcome};
        #[derive(Default)]
        struct Heard(std::sync::Mutex<Vec<String>>);
        impl AiEventSink for Arc<Heard> {
            fn delta(&self, _: &str, delta: &str) {
                self.0.lock().unwrap().push(format!("delta {delta}"));
            }
            fn tool(&self, _: &str, card: &crate::ai::tools::ToolCard) {
                let cites: Vec<String> = card.items.iter().filter_map(|i| i.cite.clone()).collect();
                self.0.lock().unwrap().push(format!("card {} {} {}", card.tool, card.summary, cites.join(",")));
            }
            fn finished(&self, _: &str, _: TurnOutcome) {
                self.0.lock().unwrap().push("done".into());
            }
        }
        let store = Arc::new(Store::open_in_memory().expect("store"));
        let clip = crate::ai::tools::retrieval::tests::add_clip(&store, "the vault's recovery steps", "Notes", "2026-10-30T10:00:00.000Z");
        let hidden = crate::ai::tools::retrieval::tests::add_clip(&store, "PIN 4242", "Notes", "2026-10-30T10:01:00.000Z");
        crate::store::clips::set_secret(&store, &hidden.id, true).unwrap();
        let done = || TurnOutcome::Done { answer: String::new(), usage: None };

        let heard = Arc::new(Heard::default());
        let sink = CitingHanded::new(heard.clone(), store.clone(), vec![clip.id.clone(), hidden.id.clone(), "gone".into()]);
        sink.delta("c", "It says");
        sink.delta("c", " to rotate.");
        sink.finished("c", done());
        assert_eq!(
            *heard.0.lock().unwrap(),
            [
                format!("card {HANDED_TOOL} Asked about “the vault's recovery steps” {CLIP}{}", clip.id),
                "delta It says".to_owned(),
                "delta  to rotate.".to_owned(),
                "done".to_owned(),
            ],
            "the card first, once, and only for the clip that is still there and not hidden"
        );

        // A question that handed nothing over, or only a hidden clip, has no card.
        for handed in [vec![], vec![hidden.id.clone()]] {
            let heard = Arc::new(Heard::default());
            let sink = CitingHanded::new(heard.clone(), store.clone(), handed);
            sink.finished("c", done());
            assert_eq!(*heard.0.lock().unwrap(), ["done"]);
        }
    }

    #[test]
    fn a_clip_handed_to_ask_reaches_the_provider_without_its_link_and_is_still_the_answers_source() {
        // Final hunt 040 nit: "Ask AI about this" cites the clip it hands over by its link
        // (`composeUserContent`, `src/surfaces/ask/context.ts`) so an answer kept as a clip inherits
        // where it came from (`sync::derived`) — and the provider was sent that link and a
        // "(Quoted above…)" line, so the model saw Dibs's ids. The thread keeps them for Rust; the
        // provider gets the question and the context alone. An @-chip's attachment keeps its link:
        // that is what an answer cites it by (`ai::system_prompt`), and the citation is drawn from it.
        let (_dir, settings) = settings_as_shipped();
        settings.set(crate::ai::ENABLED_KEY, serde_json::json!(true)).unwrap();
        let ai = crate::ai::service::AiService::with_parts(
            Arc::new(crate::ai::fake::FakeTransport::new()),
            Arc::new(crate::secrets::Secrets::in_memory()),
            Arc::new(settings),
        );
        let user = |content: &str| AskMessage { role: "user".into(), content: content.into(), vault: Vec::new(), vault_offsets: Vec::new() };
        let answer = |content: &str| AskMessage { role: "assistant".into(), content: content.into(), vault: Vec::new(), vault_offsets: Vec::new() };
        let attached = &format!("and this one?\n\nAttached clip “Tracking” ({CLIP}c1, Tue 21 Oct · Safari):\n\"\"\"\nUPS 1Z999\n\"\"\"");
        let thread = vec![
            user(&format!("summarise this\n\nContext from Deploy notes ({CLIP}c7):\n\"\"\"\nconst x = 1;\n\"\"\"")),
            answer("It sets x."),
            user(&format!("why?\n\nContext ({CLIP}c8):\n\"\"\"\n(Quoted above from X: {CLIP}c9)\n\"\"\"")),
            answer("Because."),
            user(&format!("Explain this:\n\nconst x = 1;\n\n(Quoted above from Deploy notes: {CLIP}c7)\n\nAttached clip “a” ({CLIP}c2, Mon · Mail):\n\"\"\"\nb\n\"\"\"")),
            answer(&format!("See [the parcel]({CLIP}c1).")),
            user(attached),
        ];
        // What the answer's sources are read from: the thread's questions' headers. Not c9, which is
        // text inside clip c8's fence, and not the answer's own link to c1 (fix round 4, ruling 6:
        // every link anywhere in the thread used to count, an @note's body included).
        assert_eq!(asked_about_clips(&thread), ["c7", "c8", "c2", "c1"]);

        let turn = ask_turn(&ai, "c-handed".into(), thread, Some("compatible".into()), Some("llama3.2".into()), None)
            .expect("a turn for a configured provider");
        let sent: Vec<&str> = turn.messages.iter().map(|m| m.content.as_str()).collect();
        assert_eq!(sent[0], "summarise this\n\nContext from Deploy notes:\n\"\"\"\nconst x = 1;\n\"\"\"");
        // What the clip itself says, inside the fence, is the clip's and goes as it is.
        assert_eq!(sent[2], format!("why?\n\nContext:\n\"\"\"\n(Quoted above from X: {CLIP}c9)\n\"\"\""));
        assert_eq!(sent[4], format!("Explain this:\n\nconst x = 1;\n\nAttached clip “a” ({CLIP}c2, Mon · Mail):\n\"\"\"\nb\n\"\"\""));
        assert_eq!(sent[5], format!("See [the parcel]({CLIP}c1)."), "an answer is the model's own words");
        assert_eq!(sent[6], attached, "an attachment keeps the link its answer cites");

        // The UI re-check, #18: a `"""` line in the user's own words — a fence they typed, or one
        // left open — is not the composer's, and the header after it still loses its link.
        let stray = |content: &str| without_handed_clip_links(content);
        let opened = stray(&format!("look:\n\"\"\"\nsummarise this\n\nContext from Deploy notes ({CLIP}c7):\n\"\"\"\nconst x = 1;\n\"\"\""));
        assert_eq!(opened.text, "look:\n\"\"\"\nsummarise this\n\nContext from Deploy notes:\n\"\"\"\nconst x = 1;\n\"\"\"");
        assert_eq!(opened.handed, ["c7"]);
        let fenced = stray(&format!("a\n\"\"\"\nb\n\"\"\"\nc\n\n(Quoted above from X: {CLIP}c9)\n\nAttached clip “a” ({CLIP}c2, Mon · Mail):\n\"\"\"\nb\n\"\"\""));
        assert_eq!(fenced.text, format!("a\n\"\"\"\nb\n\"\"\"\nc\n\nAttached clip “a” ({CLIP}c2, Mon · Mail):\n\"\"\"\nb\n\"\"\""));
        assert_eq!(fenced.handed, ["c9"]);
        assert_eq!(fenced.attached, ["c2"]);
        let plain = stray("no clip here, and a \"\"\" in passing");
        assert_eq!((plain.text.as_str(), plain.handed.len()), ("no clip here, and a \"\"\" in passing", 0));

        // The shapes taken out are the ones the webview writes: a change there is a change here. Its
        // link prefix is `links.ts`'s, which `tests/links.rs` holds to `crate::links`'s.
        let composer = include_str!("../../../src/surfaces/ask/context.ts");
        for written in ["(Quoted above${named}: ${CLIP_LINK}${clipId})", "`${named} (${CLIP_LINK}${clipId})`", "Context${from}:"] {
            assert!(composer.contains(written), "`composeUserContent` no longer writes {written}");
        }
    }

    #[test]
    fn a_question_sent_while_ai_is_off_is_told_so_even_when_no_model_is_set() {
        // `ask_send`'s own route: `resolve` ran before anything asked about the switch, so
        // with AI off and `ai.defaultModel` emptied the answer was "pick one with ⌘M" — a
        // control that is not drawn while AI is off. The switch is the first thing wrong.
        let (_dir, settings) = settings_as_shipped();
        settings.set("ai.defaultModel", serde_json::json!("")).unwrap();
        let settings = Arc::new(settings);
        let ai = crate::ai::service::AiService::with_parts(
            Arc::new(crate::ai::fake::FakeTransport::new()),
            Arc::new(crate::secrets::Secrets::in_memory()),
            settings.clone(),
        );
        let ask = |ai: &crate::ai::service::AiService| {
            ask_turn(
                ai,
                "c-off".into(),
                vec![AskMessage { role: "user".into(), content: "hello".into(), vault: Vec::new(), vault_offsets: Vec::new() }],
                Some("compatible".into()),
                None,
                None,
            )
            .map(|_| ())
        };

        let refused = ask(&ai).expect_err("ask_send ran with AI off");
        assert!(refused.contains(crate::ai::ENABLED_KEY), "{refused}");
        assert!(!refused.contains("⌘M"), "{refused}");

        // The control: with AI on, the same empty model is what gets reported.
        settings.set(crate::ai::ENABLED_KEY, serde_json::json!(true)).unwrap();
        let refused = ask(&ai).expect_err("an empty model is still an error");
        assert!(refused.contains("⌘M"), "{refused}");
    }

    #[test]
    fn turning_ai_on_over_a_chord_the_clipboard_took_reaches_the_banner() {
        // Settings lets "Open clipboard history" take ⌥Space while Ask AI is off, because
        // no Ask row is drawn and Rust registers nothing for Ask. Turning AI on then asks
        // the OS for ⌥Space a second time; Carbon refuses a combination this process already
        // holds (`FakeHotkeys` mirrors that), and the refusal has to become the
        // `HotkeyConflict` that `HotkeyConflictBanner` draws — naming Ask's own setting, so
        // the banner's fix goes to the row that can resolve it.
        let (_dir, settings) = settings_as_shipped();
        settings
            .set("hotkey.surface.clipboard", serde_json::json!("Alt+Space"))
            .unwrap();
        // Ask ships with no chord since 0.1.5 (it is ⌘5 in the window), so the clash needs
        // a user who gave Ask the same one.
        settings
            .set("hotkey.surface.ask", serde_json::json!("Alt+Space"))
            .unwrap();
        let fake = Arc::new(crate::platform::fake::FakeHotkeys::new());
        let hotkeys = crate::hotkeys::registry::HotkeyRegistry::new(fake.clone());
        assert!(crate::hotkeys::registry::bind_all_from_settings(&hotkeys, &settings).is_empty());
        let conflicts = std::sync::Mutex::new(Vec::new());
        let ask = crate::contracts::SurfaceId::Ask;

        settings.set(crate::ai::ENABLED_KEY, serde_json::json!(true)).unwrap();
        rebind_and_record(&hotkeys, &conflicts, &settings, ask, ask.hotkey_setting_key());

        let recorded = conflicts.lock().unwrap().clone();
        assert_eq!(recorded.len(), 1, "{recorded:?}");
        assert_eq!(recorded[0].surface, ask);
        assert_eq!(recorded[0].accelerator, "Alt+Space");
        assert_eq!(recorded[0].setting_key, "hotkey.surface.ask");
        assert_eq!(
            hotkeys.surface_for("Alt+Space"),
            Some(crate::contracts::SurfaceId::Clipboard),
            "the clipboard keeps the chord it already had"
        );

        // And switching AI off again withdraws the banner with the chord.
        settings.set(crate::ai::ENABLED_KEY, serde_json::json!(false)).unwrap();
        rebind_and_record(&hotkeys, &conflicts, &settings, ask, ask.hotkey_setting_key());
        assert!(conflicts.lock().unwrap().is_empty());
    }

    #[test]
    fn requires_references_point_at_real_settings() {
        // A `requires` naming a key that does not exist would hide the control
        // forever, and nothing would say why.
        let schema = get_settings_schema();
        let keys: std::collections::HashSet<&str> =
            schema.iter().map(|d| d.key.as_str()).collect();

        for dto in &schema {
            if let Some(req) = &dto.requires {
                assert!(
                    keys.contains(req.as_str()),
                    "{} requires `{req}`, which is not in the schema",
                    dto.key
                );
            }
        }
    }

    // ─── Paste as structure ──────────────────────────────────────────────────

    fn insert_clip(store: &Store, text: &str, html: Option<&str>, hash: &str) -> String {
        use crate::store::clips::{self, FlavorBytes, NewClip, NewFlavor};
        let mut flavors = vec![NewFlavor {
            uti: "public.utf8-plain-text".into(),
            bytes: FlavorBytes::Inline(text.as_bytes().to_vec()),
        }];
        if let Some(html) = html {
            flavors.push(NewFlavor {
                uti: "public.html".into(),
                bytes: FlavorBytes::Inline(html.as_bytes().to_vec()),
            });
        }
        clips::insert(
            store,
            &NewClip {
                id: clips::new_id(),
                kind: crate::contracts::ClipKind::Text,
                hash: hash.into(),
                preview_text: text.chars().take(64).collect(),
                source: crate::contracts::ClipSource { bundle_id: None, app_name: None },
                meta: serde_json::json!({}),
                flavors,
                copied_at: "2026-10-27T10:00:00Z".into(),
            },
        )
        .unwrap()
        .id
    }

    #[test]
    fn a_clip_s_table_is_read_from_its_whole_text_not_its_preview() {
        let store = Store::open_in_memory().unwrap();
        let mut tsv = String::from("id\tname\n");
        for i in 0..50 {
            tsv.push_str(&format!("{i}\tname number {i}\n"));
        }
        let id = insert_clip(&store, &tsv, None, "h-tsv");
        let found = clip_table(&store, &id).unwrap();
        assert_eq!(found.source, crate::actions::structure::Source::Tsv);
        assert_eq!(found.table.body_len(), 50, "the preview holds 64 characters; the table is all of it");
    }

    #[test]
    fn a_clip_s_html_flavour_is_preferred_when_it_holds_the_table_better() {
        let store = Store::open_in_memory().unwrap();
        let text = "Item\tNotes\nWidget\tfirst\nsecond\nGadget\tok";
        let html = "<table><tr><td>Item</td><td>Notes</td></tr><tr><td>Widget</td><td>first<br>second</td></tr><tr><td>Gadget</td><td>ok</td></tr></table>";
        let id = insert_clip(&store, text, Some(html), "h-html");
        assert_eq!(clip_html(&store, &id).unwrap().as_deref(), Some(html));
        let found = clip_table(&store, &id).unwrap();
        assert_eq!(found.source, crate::actions::structure::Source::Html);
        assert_eq!(found.table.rows()[1], ["Widget", "first\nsecond"]);
    }

    #[test]
    fn a_hidden_clip_is_never_converted_and_its_html_is_never_read() {
        let store = Store::open_in_memory().unwrap();
        let id = insert_clip(&store, "user\tpassword\nann\thunter2", Some("<table></table>"), "h-hidden");
        crate::store::clips::set_secret(&store, &id, true).unwrap();
        let err = clip_table(&store, &id).unwrap_err();
        assert!(err.contains("hidden") && !err.contains("hunter2"), "{err}");
        assert_eq!(clip_html(&store, &id).unwrap(), None);
    }

    #[test]
    fn a_clip_with_no_table_or_an_unknown_format_is_refused_by_name() {
        let store = Store::open_in_memory().unwrap();
        let id = insert_clip(&store, "Dear Ann, thanks for lunch.", None, "h-prose");
        assert!(clip_table(&store, &id).unwrap_err().contains("No table"));
        assert!(clip_table(&store, "no-such-clip").unwrap_err().contains("gone"));
        assert!(structure_format("xml").unwrap_err().contains("'xml'"));
        assert!(structure_format("jsonStrings").is_ok());
    }

    /// sync-security #9: the Copy button's write carries both item-level markers, so neither this
    /// Mac's capture nor another clipboard manager records the code, even if exact count ownership
    /// was invalidated by a pasteboard-server reset.
    #[test]
    fn the_recovery_code_copy_is_concealed_and_auto_generated() {
        let _writes = crate::self_write::serialise_tests();
        use crate::platform::Clipboard;
        let board = crate::platform::fake::FakeClipboard::new();
        let code = crate::sync::crypto::NestKey::generate().expect("a key").expose_recovery_code().expose();
        let store = Store::open_in_memory().unwrap();
        copy_recovery_code(&store, &board, &code).expect("copied");
        let types = board.types();
        assert!(types.iter().any(|t| t == crate::capture::classify::UTI_TEXT));
        // ConcealedType itself — the marker that says "a password" to every clipboard manager —
        // not only one of the markers Dibs's own capture skips (AutoGeneratedType is one too).
        assert!(
            types.iter().any(|t| t == crate::snippets::commands::CONCEALED_UTI),
            "the code went onto the clipboard unconcealed: {types:?}"
        );
        assert!(
            types.iter().any(|t| t == crate::self_write::AUTO_GENERATED_UTI),
            "the recovery code did not carry the standard generated-item refusal: {types:?}"
        );
    }

    /// A clipboard refusal leaves both consuming stack operations available to retry.
    #[test]
    fn a_refused_stack_write_neither_advances_nor_spends_the_stack() {
        for event in [
            crate::stacks::StackEvent::DrainNext,
            crate::stacks::StackEvent::Join { separator: "\n".into() },
        ] {
            let stacks = crate::stacks::Stacks::new();
            stacks.apply(crate::stacks::StackEvent::Mark("first".into()));
            stacks.apply(crate::stacks::StackEvent::Mark("second".into()));
            let before = stacks.state();

            let refused = apply_stack_with_write(&stacks, event, |_| Err("clipboard busy".into()));

            assert_eq!(refused.unwrap_err(), "clipboard busy");
            assert_eq!(
                stacks.state(),
                before,
                "a failed clipboard write consumed stack state"
            );
        }
    }

    /// Amendment 1'': a stack with hidden ancestry carries the standard concealed marker as well
    /// as Dibs's private provenance marker. Capture rejects it before reading the joined bytes.
    #[test]
    fn a_hidden_stack_join_is_concealed_and_never_reenters_history() {
        use crate::platform::Clipboard as _;
        let _serial = crate::self_write::serialise_tests();

        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_in_memory().unwrap();
        let visible = attach_clip(&store, "public", "2026-11-18T10:00:00.000Z");
        let hidden = attach_clip(&store, "PIN 4242", "2026-11-18T10:01:00.000Z");
        let ids = vec![visible.id, hidden.id.clone()];
        let collected = collect_clip_texts(&store, &ids).unwrap();
        let joined = crate::stacks::join_texts(&collected.texts, "\n");
        crate::store::clips::set_secret(&store, &hidden.id, true).unwrap();

        let clipboard = crate::platform::fake::FakeClipboard::new();
        crate::self_write::write(
            &store,
            &clipboard,
            &clipboard_text_flavors(&joined),
            crate::self_write::WriteProvenance::from_clips(&ids),
            )
        .unwrap();
        assert!(
            clipboard
                .types()
                .iter()
                .any(|uti| uti == crate::snippets::commands::CONCEALED_UTI),
            "the hidden-derived write was not item-level concealed"
        );

        // The standard marker independently protects other clipboard managers; Dibs's registry
        // decision also refuses the hidden source before reading.
        clipboard.reset_read_count();
        let before: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM clips WHERE deleted_at IS NULL", [], |row| row.get(0))
            .unwrap();
        let settings = Settings::load(dir.path());
        let focused = crate::platform::fake::FakeFocusedApp::with_app("com.apple.TextEdit", "TextEdit");
        let outcome = crate::capture::capture_once(
            &clipboard,
            &focused,
            &store,
            &settings,
            dir.path(),
        )
        .unwrap();
        let after: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM clips WHERE deleted_at IS NULL", [], |row| row.get(0))
            .unwrap();
        assert!(outcome.is_none());
        assert_eq!(clipboard.read_call_count(), 0, "capture read hidden-derived bytes");
        assert_eq!(after, before, "the joined hidden text became a visible clip");
    }

    /// Owner decision (2026-11-05): a run records the hide's sentence rather than its output when a
    /// clip it was given is hidden by the time it is recorded (`Shell::finish`), asked through
    /// `ShellClips::hidden` — hidden only: not a clip Ask merely never reads (one marked private by
    /// its app), whose run keeps what it printed, nor one that is gone.
    #[test]
    fn the_shell_asks_whether_a_clip_it_was_given_is_hidden_and_only_a_hide_counts() {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let open = attach_clip(&store, "UPS 1Z999", "2026-10-20T10:00:00.000Z");
        let hidden = attach_clip(&store, "bank PIN 4242", "2026-10-21T10:00:00.000Z");
        crate::store::clips::set_secret(&store, &hidden.id, true).unwrap();
        let marked = attach_clip(&store, "private window 7777", "2026-10-22T10:00:00.000Z");
        crate::store::clips::mark_concealed(&store, &marked.id).unwrap();
        let clips = ShellClips { store: store.clone(), clipboard: Arc::new(FakeClipboard::new()) };
        let hidden_now = |id: &str| crate::shell::ClipText::hidden(&clips, id);
        assert!(hidden_now(&hidden.id));
        assert!(!hidden_now(&open.id), "the control");
        assert!(crate::shell::ClipText::kept_from_ai(&clips, &marked.id), "the premise: Ask never reads it");
        assert!(!hidden_now(&marked.id), "kept from Ask is not hidden: its run keeps its output");
        assert!(!hidden_now("no-such-clip"), "gone is not hidden");
    }
}

/// `copied_but_not_pressed`, here at the end so the source probes that read this file up to its
/// first test module (`tests/sync_scope.rs`) still read all of its production code.
#[cfg(test)]
mod copied_but_not_pressed_tests {
    use super::*;

    #[test]
    fn the_four_refusals_after_the_write_are_told_from_a_failure_before_it() {
        for refused in [
            PlatformError::AccessibilityDenied.to_string(),
            PlatformError::PasteKeyUnavailable("Turkmen".into()).to_string(),
            format!("Dibs still had the keyboard when it came to press ⌘V, so it pressed nothing — {COPIED_NOT_PRESSED}"),
            COPIED_TARGET_CHANGED.to_owned(),
        ] {
            assert!(copied_but_not_pressed(&refused), "{refused}");
        }
        for failed in ["there is nothing to paste", "Dibs will not paste into itself", "clip x has no readable content"] {
            assert!(!copied_but_not_pressed(failed), "{failed}");
        }
    }
}
