//! `settings.json` and `window-state.json` as a hand-edit, a truncated write or a stray file can
//! leave them (`settings::store::Settings::load`, `window_state::WindowState::load`), and the
//! readers that turn their values into behaviour.
//!
//! Properties:
//! - loading never fails and never panics — the app must start whatever is in the file;
//! - every schema key has an effective value, and a boolean setting is reported as a boolean (what
//!   Rust honours, which `Settings::effective` promises);
//! - every reader of a number clamps what it read: the eviction budgets are never negative, the
//!   delete window stays inside its schema range;
//! - a remembered window geometry comes back on screen and at a usable size, finite;
//! - `Settings::set` stores only what its kind allows, and a stored value reads back as itself.
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_lib::capture::limits::CopyLimits;
use dibs_lib::contracts::SurfaceId;
use dibs_lib::hotkeys::registry::configured_accelerator;
use dibs_lib::settings::schema::{SettingKind, SCHEMA};
use dibs_lib::settings::store::Settings;
use dibs_lib::store::clips::EvictionPolicy;
use dibs_lib::store::search::SortBy;
use dibs_lib::window_state::WindowState;
use std::sync::OnceLock;

#[derive(Debug, arbitrary::Arbitrary)]
struct Input {
    settings: Vec<u8>,
    window_state: Vec<u8>,
    key: u16,
    value: String,
}

/// One directory for the process, in memory where there is a tmpfs: `Settings::set` flushes its
/// file to stable storage, which on a disk would make every execution an fsync.
fn dir() -> &'static tempfile::TempDir {
    static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
    DIR.get_or_init(|| tempfile::Builder::new().tempdir_in("/dev/shm").or_else(|_| tempfile::tempdir()).unwrap())
}

fuzz_target!(|input: Input| {
    let dir = dir().path();
    std::fs::write(dir.join("settings.json"), &input.settings).unwrap();
    std::fs::write(dir.join("window-state.json"), &input.window_state).unwrap();

    let settings = Settings::load(dir);
    let effective = settings.effective();
    for def in SCHEMA.iter() {
        let value = effective.get(def.key).unwrap_or_else(|| panic!("{} has no effective value", def.key));
        if matches!(def.kind, SettingKind::Bool) {
            assert!(value.is_boolean(), "{} is reported as {value}", def.key);
        }
        let _ = (
            settings.get(def.key),
            settings.get_bool(def.key),
            settings.get_i64(def.key),
            settings.get_str(def.key),
            settings.get_string_list(def.key),
        );
    }

    let _ = EvictionPolicy::from_settings(&settings);
    let limits = CopyLimits::from_settings(&settings, 0, 0);
    let _ = (limits.room(), SortBy::from_settings(&settings));
    let days = dibs_lib::store::trash::keep_days(&settings);
    assert!(days >= 1, "a delete window of {days} days");
    for surface in [SurfaceId::Clipboard, SurfaceId::Ask, SurfaceId::Settings] {
        let _ = configured_accelerator(surface, &settings);
    }

    let windows = WindowState::load(dir);
    for surface in [SurfaceId::Clipboard, SurfaceId::Ask, SurfaceId::Settings] {
        if let Some(g) = windows.get(surface) {
            assert!(g.x_fraction.is_finite() && (0.0..=0.98).contains(&g.x_fraction), "{g:?}");
            assert!(g.y_fraction.is_finite() && (0.0..=0.98).contains(&g.y_fraction), "{g:?}");
            assert!((200..=4000).contains(&g.width) && (120..=4000).contains(&g.height), "{g:?}");
        }
    }

    // A write, of a value parsed from the fuzzer's text, to a key chosen by index. Done after the
    // reads because it rewrites settings.json.
    let def = &SCHEMA[usize::from(input.key) % SCHEMA.len()];
    let value = serde_json::from_str(&input.value).unwrap_or(serde_json::Value::String(input.value.clone()));
    if settings.set(def.key, value.clone()).is_ok() {
        match def.kind {
            SettingKind::Bool => assert!(value.is_boolean()),
            SettingKind::Int { min, max } => assert!(value.as_i64().is_some_and(|n| (min..=max).contains(&n))),
            SettingKind::Enum(variants) => assert!(value.as_str().is_some_and(|s| variants.contains(&s))),
            SettingKind::Text | SettingKind::Hotkey | SettingKind::Color => assert!(value.is_string()),
            SettingKind::StringList => assert!(value.as_array().is_some_and(|a| a.iter().all(|v| v.is_string()))),
            SettingKind::LongText { max_chars } => assert!(value.as_str().is_some_and(|s| s.chars().count() <= max_chars)),
        }
        assert_eq!(settings.get(def.key), Some(value.clone()));
        assert_eq!(Settings::load(dir).get(def.key), Some(value), "{} did not survive a reload", def.key);
    }
});
