//! Ask on by default, answered by Apple's on-device model, wherever that model can answer — the
//! owner's decision of 2026-10-28 — and the state the tour, Settings › Ask and Ask's own card
//! show everywhere else.
//!
//! ## Why "on by default" is a write and not a default
//!
//! `ai.enabled` ships `false` in the schema and stays that way (`ai::tests::
//! ai_is_off_until_the_user_turns_it_on`): on an Intel Mac, or a Mac without Apple Intelligence,
//! nothing is sent anywhere until the user turns Ask on and picks a provider. Where Apple's model
//! *can* answer, nothing it is asked leaves the Mac, so the reason for "off" does not apply — and
//! Dibs turns the switch on **by itself**, once, at the launch (or the moment while running)
//! the model is first available. That is a write of the setting, through the same path the
//! Settings pane takes (`set_setting`: the tray item and the Ask chord move with it), so every
//! surface reads one truth.
//!
//! ## Never over the user
//!
//! [`decide`] turns Ask on only while `ai.enabled` has **never been set** — `Settings::is_set`,
//! because "off because nobody chose" and "off because the user switched it off" read the same
//! through `get_bool`, and only the first may be overruled — and only when Apple will be what
//! answers: `ai.defaultProvider` never set (Dibs then chooses Apple) or set to Apple. Ask is
//! never turned on with a hosted provider under a sentence saying nothing leaves the Mac.
//!
//! One more case, the one adding a key would otherwise break: Ask turned on by the user while the
//! model was not ready, with no provider ever chosen. The model answered by default; the first
//! key added would have taken the questions off the Mac. So when the model can answer and no
//! provider was ever chosen, Dibs chooses Apple — told once, changeable in Settings › Ask. A
//! provider the user chose is never replaced. While `settings.json` could not be read (safe mode)
//! nothing is written at all.
//!
//! **Nor one the user set up and never chose by name** (the bug hunt's #5): 0.2.1 asked the
//! shipped `anthropic` — or whichever provider had a key — without writing it down, so "never
//! chosen" is also how a user of Anthropic for months reads. A key stored for a hosted provider,
//! or Amazon Bedrock's profile or an OpenAI-compatible endpoint set to something of the user's
//! own, means a provider in use ([`Choices::set_up`]): Apple is not chosen over it, and Ask is not
//! turned on under a sentence saying nothing leaves the Mac. The Keychain is asked only with Ask on
//! and the model ready, once a launch ([`OnDevice::with_keys_stored`]).
//!
//! ## Said once
//!
//! Turning Ask on leaves one sentence, [`NOTICE`], for the panel to show the next time it is up
//! (`status(take_notice: true)`), recorded in `ai-on-device.json` beside `settings.json` — and
//! once shown it is never shown again, even if a reset settings file has Dibs turn Ask on a
//! second time. No banner, no badge: "tell the user once, never nag".
//!
//! ## Watched while it can change
//!
//! Apple Intelligence can be switched on, and the model can finish downloading, while Dibs
//! runs ([`Reason::can_change`]). [`OnDevice::start`] checks at launch and then every
//! [`WATCH_EVERY`] — a property read, no model loaded — announcing a change so an open tour or
//! Settings pane follows it. A reason that cannot change (an Intel Mac, an older macOS, no bridge)
//! ends the watch.

use super::apple::{Availability, OnDeviceModel, Reason};
use crate::settings::Settings;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The event an open surface hears when the on-device state moved. Payload: [`OnDeviceStatus`],
/// with no notice in it.
pub const CHANGED_EVENT: &str = "ai:on-device-changed";

/// The one sentence Dibs says when it has turned Ask on by itself.
pub const NOTICE: &str = "Ask is on now, answered on this Mac by Apple's on-device model. Nothing you ask leaves this \
                          Mac. Settings › Ask turns it off.";

/// The sentence for Ask that the user had turned on, when Dibs chose Apple as its provider.
pub const NOTICE_CHOSE_APPLE: &str = "Ask answers on this Mac now, with Apple's on-device model — nothing you ask \
                                      leaves this Mac. Choose another provider in Settings › Ask.";

/// How often the model's availability is looked at while it can change.
pub const WATCH_EVERY: Duration = Duration::from_secs(30);

/// The file the decision's memory is kept in, beside `settings.json`.
pub const RECORD_FILE: &str = "ai-on-device.json";

/// What Dibs remembers about having turned Ask on.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Record {
    /// Dibs turned Ask on by itself at least once.
    pub turned_on: bool,
    /// The sentence waiting for the panel — [`NOTICE`] or [`NOTICE_CHOSE_APPLE`].
    pub notice_pending: Option<String>,
    /// A notice has been shown, and none ever will be again.
    pub notice_shown: bool,
}

/// What the user has said, which no decision may overrule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choices {
    /// `ai.enabled` as the user set it, or `None` when it has never been set.
    pub ask: Option<bool>,
    /// `ai.defaultProvider` as it was set — by the user, or by Dibs choosing Apple — or `None`
    /// when it has never been set.
    pub provider: Option<String>,
    /// Another provider is set up: a key stored for a hosted one, or Amazon Bedrock's profile or an
    /// OpenAI-compatible endpoint configured. Someone who set one up was using it — 0.2.1 asked
    /// the shipped `anthropic` unless ⌘M said otherwise, and never wrote it down.
    pub set_up: bool,
}

/// What to do about the switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Leave,
    /// Turn Ask on, answered by Apple — choosing Apple as the provider when none was ever chosen.
    TurnOn { choose_apple: bool },
    /// Ask is on (the user turned it on) and no provider was ever chosen: choose Apple, so what the
    /// model has been answering stays on the Mac when a key is added.
    ChooseApple,
}

/// The rule, whole. See the module comment.
pub fn decide(availability: &Availability, choices: &Choices, safe_mode: bool) -> Decision {
    if safe_mode || !availability.is_available() || choices.set_up && choices.provider.is_none() {
        return Decision::Leave;
    }
    let apple_answers = choices.provider.as_deref().is_none_or(|p| p == super::apple::ID);
    match choices.ask {
        // Switched off: stays off.
        Some(false) => Decision::Leave,
        Some(true) if choices.provider.is_none() => Decision::ChooseApple,
        Some(true) => Decision::Leave,
        None if apple_answers => Decision::TurnOn { choose_apple: choices.provider.is_none() },
        // A hosted provider set and the switch never touched: not Dibs's to turn on.
        None => Decision::Leave,
    }
}

/// The four states the tour, Settings › Ask and Ask's card draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    Available,
    AppleIntelligenceOff,
    Downloading,
    Unsupported,
}

/// What `ask_on_device_status` answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OnDeviceStatus {
    pub state: State,
    /// Apple's word or Dibs's (`Reason::word`); `None` when the model is available.
    pub reason: Option<String>,
    pub title: String,
    pub detail: String,
    pub ask_on: bool,
    pub apple_chosen: bool,
    /// Offer the button that opens System Settings › Apple Intelligence & Siri.
    pub can_open_settings: bool,
    /// [`NOTICE`], once, to the caller that asked to take it.
    pub notice: Option<String>,
}

/// The facts the copy depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Facts {
    pub ask_on: bool,
    pub apple_chosen: bool,
    /// Ask will turn on by itself when the model is ready — `ai.enabled` has never been set.
    pub turns_on_by_itself: bool,
}

/// The state and its words, from the availability and the facts. Pure: the copy is the
/// specification, and the webview renders it as written (one home for every sentence).
pub fn status(availability: &Availability, facts: Facts, notice: Option<String>) -> OnDeviceStatus {
    const WAYS_OUT: &str = "Or add an API key, or use a local model.";
    let (state, title, detail): (State, &str, String) = match availability.reason() {
        None if facts.ask_on && facts.apple_chosen => (
            State::Available,
            "Ask is on, answered on this Mac",
            "Apple's on-device model answers your questions. Nothing you ask leaves this Mac.".into(),
        ),
        None if facts.ask_on => (
            State::Available,
            "Apple's on-device model is ready",
            "Ask is using another provider. Choose Apple on-device in Settings › Ask to keep questions on this Mac."
                .into(),
        ),
        // With Apple chosen, the promise holds. Otherwise Ask turned on answers with the provider it
        // has — one chosen, or Anthropic for a key stored before any choice (`decide`'s `Leave`),
        // which these facts cannot see while Ask is off (no Keychain read) — so the sentence says
        // what keeps the questions here instead of promising it (the bug hunt).
        None if facts.apple_chosen => (
            State::Available,
            "Ask is off",
            "Apple's on-device model is ready on this Mac. Turn Ask on in Settings › Ask — nothing you ask would \
             leave this Mac."
                .into(),
        ),
        None => (
            State::Available,
            "Ask is off",
            "Apple's on-device model is ready on this Mac. Turn Ask on in Settings › Ask with Apple on-device as its \
             provider, and nothing you ask leaves this Mac."
                .into(),
        ),
        Some(Reason::AppleIntelligenceNotEnabled) => (
            State::AppleIntelligenceOff,
            "Apple Intelligence is off",
            if facts.turns_on_by_itself {
                format!(
                    "Turn it on in System Settings › Apple Intelligence & Siri and Ask turns on by itself, answered on \
                     this Mac. {WAYS_OUT}"
                )
            } else {
                format!("Turn it on in System Settings › Apple Intelligence & Siri to answer on this Mac. {WAYS_OUT}")
            },
        ),
        Some(Reason::ModelNotReady) => (
            State::Downloading,
            "Apple's model is downloading",
            if facts.turns_on_by_itself {
                "Ask turns on by itself when it's ready. Meanwhile you can add an API key, or use a local model.".into()
            } else {
                "It answers on this Mac once it's ready. Meanwhile you can add an API key, or use a local model.".into()
            },
        ),
        Some(reason) => {
            let (title, detail) = unsupported(reason);
            (State::Unsupported, title, detail.into())
        }
    };
    OnDeviceStatus {
        state,
        reason: availability.reason().map(|r| r.word().to_owned()),
        title: title.to_owned(),
        detail,
        ask_on: facts.ask_on,
        apple_chosen: facts.apple_chosen,
        can_open_settings: availability.reason() == Some(&Reason::AppleIntelligenceNotEnabled),
        notice,
    }
}

/// Writes a setting the way the Settings pane does — `ipc::commands::set_setting` in the app, so
/// the tray item and the Ask chord move with the switch — or straight into `Settings` in a test.
pub type Writer = dyn Fn(&str, Value) -> Result<(), String> + Send + Sync;

/// Tells open surfaces the state moved ([`CHANGED_EVENT`] in the app).
pub type Announce = dyn Fn(&OnDeviceStatus) + Send + Sync;

/// The decision's state for one install: the model, the settings, and the record.
/// Whether a provider other than Apple's has a key stored — a Keychain query per provider (never a
/// read of the key: `Secrets::stored`), so
/// asked only while Ask is on and only when the answer decides something (`Choices::set_up`).
pub type KeysStored = dyn Fn() -> bool + Send + Sync;

pub struct OnDevice {
    model: Arc<dyn OnDeviceModel>,
    settings: Arc<Settings>,
    /// `None`: no Keychain to ask — a test's, or a build without one.
    keys_stored: Option<Arc<KeysStored>>,
    /// `None` keeps the record in memory — a test's, or an install with no config directory.
    path: Option<PathBuf>,
    inner: Mutex<Inner>,
}

struct Inner {
    record: Record,
    last: Option<Availability>,
    /// What [`OnDevice::with_keys_stored`] answered, once a launch: a stored key does not come and
    /// go, and the watch looks every 30 seconds.
    keys_stored: Option<bool>,
}

/// What one look at the model found and did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub availability: Availability,
    /// The availability differs from the last look's.
    pub changed: bool,
    /// Ask was turned on by this look, or Apple chosen as its provider — a change to announce.
    pub turned_on: bool,
}

impl OnDevice {
    /// The record is read from `dir/ai-on-device.json`; a missing or unreadable one is a fresh
    /// record, which can only ever cost one more notice, never a switch turned on over the user.
    pub fn new(model: Arc<dyn OnDeviceModel>, settings: Arc<Settings>, dir: Option<PathBuf>) -> Self {
        let path = dir.map(|dir| dir.join(RECORD_FILE));
        let record = path
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self { model, settings, keys_stored: None, path, inner: Mutex::new(Inner { record, last: None, keys_stored: None }) }
    }

    /// Ask `keys_stored` whether another provider has a key, before choosing Apple over it.
    pub fn with_keys_stored(mut self, keys_stored: Arc<KeysStored>) -> Self {
        self.keys_stored = Some(keys_stored);
        self
    }

    pub fn record(&self) -> Record {
        self.lock().record.clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn save(&self, record: &Record) {
        let Some(path) = &self.path else { return };
        let bytes = serde_json::to_vec_pretty(record).unwrap_or_default();
        if let Err(e) = crate::private_files::replace(path, &bytes, crate::private_files::Flush::No) {
            tracing::warn!("could not save {}: {e}", path.display());
        }
    }

    /// The user's choices, as the settings file holds them — and, when `ask_keychain`, whether a
    /// hosted provider has a key, which only matters (and is only asked) with Ask on and no
    /// provider chosen.
    fn choices(&self, ask_keychain: bool) -> Choices {
        let ask = self.settings.is_set(super::ENABLED_KEY).then(|| super::enabled(&self.settings));
        let provider = self
            .settings
            .is_set(super::DEFAULT_PROVIDER_KEY)
            .then(|| self.settings.get_str(super::DEFAULT_PROVIDER_KEY).unwrap_or_default());
        let keys = ask_keychain && ask == Some(true) && provider.is_none() && self.keys_stored();
        Choices { set_up: keys || configured_elsewhere(&self.settings), ask, provider }
    }

    /// [`Self::with_keys_stored`]'s answer, asked at most once a launch.
    fn keys_stored(&self) -> bool {
        let Some(ask) = &self.keys_stored else { return false };
        if let Some(known) = self.lock().keys_stored {
            return known;
        }
        let stored = ask();
        self.lock().keys_stored = Some(stored);
        stored
    }

    /// Look at the model, and turn Ask on if [`decide`] says so. Blocks on a framework call:
    /// call it off the main thread.
    pub fn check(&self, write: &Writer) -> Checked {
        let availability = self.model.availability();
        let changed = {
            let mut inner = self.lock();
            let changed = inner.last.as_ref() != Some(&availability);
            inner.last = Some(availability.clone());
            changed
        };
        let safe_mode = self.settings.unreadable().is_some();
        // The Keychain only when its answer can decide something: the model ready, and settings
        // that may be written.
        let choices = self.choices(availability.is_available() && !safe_mode);
        let decision = decide(&availability, &choices, safe_mode);
        let choose_apple = |write: &Writer| {
            if let Err(e) = write(super::DEFAULT_PROVIDER_KEY, Value::from(super::apple::ID)) {
                tracing::warn!("could not choose Apple's on-device model for Ask: {e}");
            }
            self.settings.get_str(super::DEFAULT_PROVIDER_KEY).as_deref() == Some(super::apple::ID)
        };
        let mut turned_on = false;
        let mut chose = false;
        match decision {
            Decision::Leave => {}
            Decision::TurnOn { choose_apple: choose } => {
                // The provider first, so that from the moment Ask is on it is on with Apple.
                if choose {
                    choose_apple(write);
                }
                // A value the disk refused is still in effect for the session (`Settings::set`),
                // so whether Ask is on is read back rather than taken from the write's result.
                if let Err(e) = write(super::ENABLED_KEY, Value::Bool(true)) {
                    tracing::warn!("turning Ask on: {e}");
                }
                turned_on = super::enabled(&self.settings);
                if turned_on {
                    tracing::info!("Apple's on-device model is available: Ask is on, answered on this Mac");
                    self.leave_notice(NOTICE, true);
                }
            }
            Decision::ChooseApple => {
                chose = choose_apple(write);
                if chose {
                    tracing::info!("Apple's on-device model is available: Ask answers with it, on this Mac");
                    self.leave_notice(NOTICE_CHOSE_APPLE, false);
                }
            }
        }
        Checked { availability, changed, turned_on: turned_on || chose }
    }

    /// The state as it is now — availability read again — with [`NOTICE`] if `take_notice` and
    /// it is waiting. Taking it marks it shown, for good.
    pub fn status(&self, take_notice: bool) -> OnDeviceStatus {
        let availability = self.model.availability();
        let facts = self.facts();
        let notice = take_notice.then(|| self.take_notice(&availability, facts)).flatten();
        status(&availability, facts, notice)
    }

    /// The state from the last look, without asking the model again.
    pub fn last_status(&self) -> OnDeviceStatus {
        let availability = self.lock().last.clone().unwrap_or_else(|| self.model.availability());
        status(&availability, self.facts(), None)
    }

    fn facts(&self) -> Facts {
        // No Keychain: `turns_on_by_itself` is about a switch never touched — Ask off — when no key
        // is read.
        let choices = self.choices(false);
        let will = decide(&Availability::Available, &choices, self.settings.unreadable().is_some());
        Facts {
            ask_on: super::enabled(&self.settings),
            apple_chosen: self.settings.get_str(super::DEFAULT_PROVIDER_KEY).as_deref() == Some(super::apple::ID),
            // Only what `decide` would do once the model is ready: turn Ask on — never while
            // `settings.json` could not be read, or with another provider set up.
            turns_on_by_itself: matches!(will, Decision::TurnOn { .. }),
        }
    }

    /// Leave `sentence` for the panel, unless a notice was ever shown; and remember that Dibs
    /// turned Ask on, when it did.
    fn leave_notice(&self, sentence: &str, turned_on: bool) {
        let record = {
            let mut inner = self.lock();
            inner.record.turned_on |= turned_on;
            if !inner.record.notice_shown {
                inner.record.notice_pending = Some(sentence.to_owned());
            }
            inner.record.clone()
        };
        self.save(&record);
    }

    /// The notice, if one is waiting and still true. Both sentences say Ask answers on this Mac
    /// with Apple's model: with Ask switched off since, another provider chosen, or the model gone,
    /// the sentence is dropped unsaid — not shown false, and not kept for a later show.
    fn take_notice(&self, availability: &Availability, facts: Facts) -> Option<String> {
        let still_true = facts.ask_on && facts.apple_chosen && availability.is_available();
        let (record, sentence) = {
            let mut inner = self.lock();
            let sentence = inner.record.notice_pending.take()?;
            if still_true {
                inner.record.notice_shown = true;
            }
            (inner.record.clone(), sentence)
        };
        self.save(&record);
        still_true.then_some(sentence)
    }

    /// Check now, then every [`WATCH_EVERY`] while the availability can change, on a thread of
    /// its own; announce whenever Ask was turned on or the state moved.
    pub fn start(self: &Arc<Self>, write: Arc<Writer>, announce: Arc<Announce>) {
        self.start_every(WATCH_EVERY, write, announce);
    }

    /// [`Self::start`], every `interval` — a test's few milliseconds.
    pub fn start_every(self: &Arc<Self>, interval: Duration, write: Arc<Writer>, announce: Arc<Announce>) {
        let this = self.clone();
        let spawned = std::thread::Builder::new().name("dibs-on-device".into()).spawn(move || {
            let mut first = true;
            loop {
                let checked = this.check(&*write);
                let line = match checked.availability.reason() {
                    None => "on-device model: available".to_owned(),
                    Some(reason) => format!("on-device model: unavailable ({})", reason.word()),
                };
                if first || checked.changed {
                    tracing::info!("{line}");
                }
                if checked.turned_on || (checked.changed && !first) {
                    announce(&this.last_status());
                }
                first = false;
                match checked.availability.reason() {
                    Some(reason) if !reason.can_change() => return,
                    _ => std::thread::sleep(interval),
                }
            }
        });
        if let Err(e) = spawned {
            tracing::warn!("could not start watching the on-device model: {e}");
        }
    }
}

/// Bedrock's profile or Region, or the OpenAI-compatible endpoint, set to something of the user's
/// own — a provider set up without a key Dibs would have to read the Keychain to find.
fn configured_elsewhere(settings: &Settings) -> bool {
    [super::bedrock::PROFILE_KEY, super::bedrock::REGION_KEY, super::COMPATIBLE_BASE_URL_KEY].iter().any(|key| {
        let shipped = crate::settings::schema::SCHEMA.iter().find(|d| d.key == *key).map(|d| d.default.clone());
        settings.is_set(key)
            && settings
                .get_str(key)
                .is_some_and(|value| !value.trim().is_empty() && shipped.as_ref().and_then(Value::as_str) != Some(value.trim()))
    })
}

/// The words for an unavailable model that will not become available here.
fn unsupported(reason: &Reason) -> (&'static str, &'static str) {
    const ELSEWHERE: &str = "Ask can use your own API key, or a local model with Ollama — or skip it.";
    match reason {
        Reason::DeviceNotEligible => (
            "Apple's on-device model can't run on this Mac",
            "It needs Apple silicon and Apple Intelligence. Ask can use your own API key, or a local model with \
             Ollama — or skip it.",
        ),
        Reason::OsTooOld => ("Apple's on-device model needs macOS 26", ELSEWHERE),
        Reason::NotBuilt => (
            "This build of Dibs has no on-device model",
            "It was built without Apple's FoundationModels. Ask can use your own API key, or a local model with \
             Ollama — or skip it.",
        ),
        _ => ("Apple's on-device model isn't available", ELSEWHERE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::apple::fake::FakeOnDevice;
    use serde_json::json;

    const NEVER_SET: Choices = Choices { ask: None, provider: None, set_up: false };

    fn chose(ask: Option<bool>, provider: Option<&str>) -> Choices {
        Choices { ask, provider: provider.map(str::to_owned), set_up: false }
    }

    #[test]
    fn ask_turns_on_by_itself_only_where_the_model_answers_and_nobody_has_chosen() {
        let available = Availability::Available;
        assert_eq!(decide(&available, &NEVER_SET, false), Decision::TurnOn { choose_apple: true });
        // Apple already chosen: on, with it.
        assert_eq!(decide(&available, &chose(None, Some("apple")), false), Decision::TurnOn { choose_apple: false });
        // A hosted provider chosen and the switch never touched: Dibs does not turn Ask on with
        // it — the notice would say nothing leaves the Mac, and it would be false.
        assert_eq!(decide(&available, &chose(None, Some("anthropic")), false), Decision::Leave);
        // Every reason the model cannot answer leaves the switch alone.
        for reason in [
            Reason::DeviceNotEligible,
            Reason::AppleIntelligenceNotEnabled,
            Reason::ModelNotReady,
            Reason::OsTooOld,
            Reason::NotBuilt,
            Reason::Other("x".into()),
        ] {
            assert_eq!(decide(&Availability::Unavailable(reason.clone()), &NEVER_SET, false), Decision::Leave, "{reason:?}");
        }
    }

    #[test]
    fn the_users_own_switch_and_provider_are_never_overruled() {
        let available = Availability::Available;
        // Switched off: stays off, whatever the model can do.
        assert_eq!(decide(&available, &chose(Some(false), None), false), Decision::Leave);
        assert_eq!(decide(&available, &chose(Some(false), Some("apple")), false), Decision::Leave);
        // Switched on with a provider chosen: nothing moves.
        assert_eq!(decide(&available, &chose(Some(true), Some("openai")), false), Decision::Leave);
        assert_eq!(decide(&available, &chose(Some(true), Some("apple")), false), Decision::Leave);
    }

    #[test]
    fn ask_turned_on_before_the_model_was_ready_gets_apple_so_a_key_moves_nothing_off_the_mac() {
        // The review's scenario: Ask turned on while the model downloaded, no provider ever
        // chosen. When the model is ready, Apple is chosen; with Ask off, nothing happens.
        assert_eq!(decide(&Availability::Available, &chose(Some(true), None), false), Decision::ChooseApple);
        assert_eq!(
            decide(&Availability::Unavailable(Reason::ModelNotReady), &chose(Some(true), None), false),
            Decision::Leave
        );
    }

    /// The bug hunt's #5 / I2: upgrading from 0.2.1, where the provider in use was the shipped
    /// `anthropic` — never written down — with its key stored, moved the user onto Apple's model
    /// the moment it was ready, and so did the model finishing its download. A provider set up is
    /// a provider in use: it is left alone.
    #[test]
    fn a_provider_the_user_set_up_is_never_replaced_by_apples() {
        let available = Availability::Available;
        let set_up = |ask| Choices { ask, provider: None, set_up: true };
        assert_eq!(decide(&available, &set_up(Some(true)), false), Decision::Leave);
        // Never turned on either: on, with nobody chosen, would ask that provider under a notice
        // saying nothing leaves the Mac.
        assert_eq!(decide(&available, &set_up(None), false), Decision::Leave);
        // Its control: nothing set up, and Apple is chosen as before.
        assert_eq!(decide(&available, &chose(Some(true), None), false), Decision::ChooseApple);
    }

    #[test]
    fn nothing_is_written_while_settings_json_could_not_be_read() {
        assert_eq!(decide(&Availability::Available, &NEVER_SET, true), Decision::Leave);
        assert_eq!(decide(&Availability::Available, &chose(Some(true), None), true), Decision::Leave);
    }

    fn facts(ask_on: bool, apple_chosen: bool, turns_on_by_itself: bool) -> Facts {
        Facts { ask_on, apple_chosen, turns_on_by_itself }
    }

    #[test]
    fn each_state_reads_as_the_owners_words() {
        // The copy is the specification: the webview renders these strings as written.
        let on = status(&Availability::Available, facts(true, true, false), None);
        assert_eq!((on.state, on.title.as_str()), (State::Available, "Ask is on, answered on this Mac"));
        assert_eq!(on.detail, "Apple's on-device model answers your questions. Nothing you ask leaves this Mac.");
        assert!(!on.can_open_settings);

        let off = status(&Availability::Unavailable(Reason::AppleIntelligenceNotEnabled), facts(false, false, true), None);
        assert_eq!((off.state, off.title.as_str()), (State::AppleIntelligenceOff, "Apple Intelligence is off"));
        assert_eq!(
            off.detail,
            "Turn it on in System Settings › Apple Intelligence & Siri and Ask turns on by itself, answered on this \
             Mac. Or add an API key, or use a local model."
        );
        assert!(off.can_open_settings, "the switch's place is one button away");
        assert_eq!(off.reason.as_deref(), Some("appleIntelligenceNotEnabled"));

        let downloading = status(&Availability::Unavailable(Reason::ModelNotReady), facts(false, false, true), None);
        assert_eq!((downloading.state, downloading.title.as_str()), (State::Downloading, "Apple's model is downloading"));
        assert_eq!(
            downloading.detail,
            "Ask turns on by itself when it's ready. Meanwhile you can add an API key, or use a local model."
        );

        let intel = status(&Availability::Unavailable(Reason::DeviceNotEligible), facts(false, false, true), None);
        assert_eq!((intel.state, intel.title.as_str()), (State::Unsupported, "Apple's on-device model can't run on this Mac"));
        assert_eq!(
            intel.detail,
            "It needs Apple silicon and Apple Intelligence. Ask can use your own API key, or a local model with \
             Ollama — or skip it."
        );
        let old = status(&Availability::Unavailable(Reason::OsTooOld), facts(false, false, true), None);
        assert_eq!(old.title, "Apple's on-device model needs macOS 26");
        assert_eq!(old.detail, "Ask can use your own API key, or a local model with Ollama — or skip it.");
        for reason in [Reason::NotBuilt, Reason::Other("new".into())] {
            let s = status(&Availability::Unavailable(reason.clone()), facts(false, false, true), None);
            assert_eq!(s.state, State::Unsupported, "{reason:?}");
            assert!(s.detail.contains("your own API key"), "{reason:?}: {}", s.detail);
        }
    }

    #[test]
    fn the_copy_never_promises_ask_will_turn_itself_on_over_the_user() {
        // Switched off, or on with another provider: "turns on by itself" would be false.
        for f in [facts(false, false, false), facts(true, false, false)] {
            for reason in [Reason::AppleIntelligenceNotEnabled, Reason::ModelNotReady] {
                let s = status(&Availability::Unavailable(reason.clone()), f, None);
                assert!(!s.detail.contains("by itself"), "{reason:?} {f:?}: {}", s.detail);
            }
        }
        let other = status(&Availability::Available, facts(true, false, false), None);
        assert_eq!(other.title, "Apple's on-device model is ready");
        assert!(other.detail.contains("Choose Apple on-device in Settings › Ask"), "{}", other.detail);
        let switched_off = status(&Availability::Available, facts(false, false, false), None);
        assert_eq!(switched_off.title, "Ask is off");
    }

    /// The bug hunt (0.5.0): with Ask off, the panel under the card's switch, in Settings › Ask and on
    /// ⌘5 promised "nothing you ask would leave this Mac" whatever the provider; the switch beside it
    /// then sent the first question to the hosted one already chosen. It promises only with Apple
    /// chosen, and otherwise says what keeps the questions here.
    #[test]
    fn ask_off_promises_nothing_leaves_the_mac_only_with_apple_chosen() {
        let chosen = status(&Availability::Available, facts(false, true, false), None);
        assert_eq!(chosen.title, "Ask is off");
        assert!(chosen.detail.contains("nothing you ask would leave this Mac"), "{}", chosen.detail);
        for f in [facts(false, false, false), facts(false, false, true)] {
            let other = status(&Availability::Available, f, None);
            assert_eq!(other.title, "Ask is off");
            assert!(!other.detail.contains("would leave"), "{f:?}: {}", other.detail);
            assert!(other.detail.contains("with Apple on-device as its provider"), "{f:?}: {}", other.detail);
        }
        // The browser harness says Rust's words (AGENTS.md §1.5).
        let mock = include_str!("../../../src/ipc/mock.ts");
        for said in ["with Apple on-device as its provider, and nothing you ask leaves this Mac.", "Ask is using another provider. Choose Apple on-device in Settings › Ask to keep questions on this Mac."] {
            assert!(mock.contains(said), "mock.ts does not say {said:?}");
        }
    }

    // ── The service ──────────────────────────────────────────────────────

    fn settings() -> (tempfile::TempDir, Arc<Settings>) {
        let dir = tempfile::tempdir().unwrap();
        let settings = Arc::new(Settings::load(dir.path()));
        (dir, settings)
    }

    fn direct(settings: &Arc<Settings>) -> impl Fn(&str, Value) -> Result<(), String> + Send + Sync {
        let settings = settings.clone();
        move |key: &str, value: Value| settings.set(key, value).map(|_| ()).map_err(|e| e.to_string())
    }

    #[test]
    fn a_first_launch_with_the_model_ready_turns_ask_on_with_apple_and_says_so_once() {
        let (dir, settings) = settings();
        let model = Arc::new(FakeOnDevice::available());
        let on_device = OnDevice::new(model, settings.clone(), Some(dir.path().to_path_buf()));
        let write = direct(&settings);

        let checked = on_device.check(&write);
        assert!(checked.turned_on);
        assert!(crate::ai::enabled(&settings));
        assert_eq!(settings.get_str(crate::ai::DEFAULT_PROVIDER_KEY).as_deref(), Some("apple"));

        // The tour and Settings do not take the notice; the panel does, once.
        assert_eq!(on_device.status(false).notice, None);
        assert_eq!(on_device.status(true).notice.as_deref(), Some(NOTICE));
        assert_eq!(on_device.status(true).notice, None, "never twice");

        // The next launch: nothing more to do, nothing more to say.
        let again = OnDevice::new(Arc::new(FakeOnDevice::available()), settings.clone(), Some(dir.path().to_path_buf()));
        assert!(!again.check(&write).turned_on);
        assert_eq!(again.status(true).notice, None, "the record survives a relaunch");
    }

    #[test]
    fn ask_the_user_turned_on_without_a_provider_answers_with_apple_once_the_model_is_ready() {
        let (dir, settings) = settings();
        settings.set(crate::ai::ENABLED_KEY, json!(true)).unwrap();
        let model = Arc::new(FakeOnDevice::unavailable(Reason::ModelNotReady));
        let on_device = OnDevice::new(model.clone(), settings.clone(), Some(dir.path().to_path_buf()));
        assert!(!on_device.check(&direct(&settings)).turned_on);
        assert!(!settings.is_set(crate::ai::DEFAULT_PROVIDER_KEY), "nothing chosen while it downloads");
        model.set_availability(Availability::Available);
        assert!(on_device.check(&direct(&settings)).turned_on, "a change to announce");
        assert_eq!(settings.get_str(crate::ai::DEFAULT_PROVIDER_KEY).as_deref(), Some("apple"));
        assert_eq!(on_device.status(true).notice.as_deref(), Some(NOTICE_CHOSE_APPLE));
        assert_eq!(on_device.status(true).notice, None);
    }

    #[test]
    fn a_hosted_provider_chosen_with_the_switch_untouched_is_not_turned_on_by_dibs() {
        let (dir, settings) = settings();
        settings.set(crate::ai::DEFAULT_PROVIDER_KEY, json!("anthropic")).unwrap();
        let on_device = OnDevice::new(Arc::new(FakeOnDevice::available()), settings.clone(), Some(dir.path().to_path_buf()));
        assert!(!on_device.check(&direct(&settings)).turned_on);
        assert!(!crate::ai::enabled(&settings));
        assert_eq!(settings.get_str(crate::ai::DEFAULT_PROVIDER_KEY).as_deref(), Some("anthropic"));
        assert_eq!(on_device.status(true).notice, None);
        // And the copy does not promise it.
        let off = OnDevice::new(
            Arc::new(FakeOnDevice::unavailable(Reason::AppleIntelligenceNotEnabled)),
            settings.clone(),
            None,
        );
        assert!(!off.status(false).detail.contains("by itself"), "{}", off.status(false).detail);
    }

    #[test]
    fn a_stored_key_keeps_its_provider_when_the_model_becomes_ready() {
        let (dir, settings) = settings();
        settings.set(crate::ai::ENABLED_KEY, json!(true)).unwrap();
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = asked.clone();
        let on_device = OnDevice::new(Arc::new(FakeOnDevice::available()), settings.clone(), Some(dir.path().to_path_buf()))
            .with_keys_stored(Arc::new(move || {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                true
            }));
        let checked = on_device.check(&direct(&settings));
        assert!(!checked.turned_on);
        assert!(!settings.is_set(crate::ai::DEFAULT_PROVIDER_KEY), "the provider in use stays the one in use");
        assert_eq!(on_device.status(true).notice, None, "and nothing claims questions stay on the Mac");
        assert!(asked.load(std::sync::atomic::Ordering::SeqCst) >= 1, "the Keychain was asked, with Ask on");
    }

    #[test]
    fn bedrock_or_a_compatible_endpoint_set_up_counts_without_any_key() {
        for (key, value) in [("ai.bedrockProfile", "work"), ("ai.compatibleBaseUrl", "http://localhost:1234/v1")] {
            let (dir, settings) = settings();
            settings.set(crate::ai::ENABLED_KEY, json!(true)).unwrap();
            settings.set(key, json!(value)).unwrap();
            let on_device = OnDevice::new(Arc::new(FakeOnDevice::available()), settings.clone(), Some(dir.path().to_path_buf()));
            assert!(!on_device.check(&direct(&settings)).turned_on, "{key}");
            assert!(!settings.is_set(crate::ai::DEFAULT_PROVIDER_KEY), "{key}");
        }
    }

    #[test]
    fn with_ask_never_touched_no_key_is_looked_for() {
        // Ask off — never set — reads no Keychain item (`service::with_ai_off_no_keychain_item_is_read`).
        let (dir, settings) = settings();
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = asked.clone();
        let on_device = OnDevice::new(Arc::new(FakeOnDevice::available()), settings.clone(), Some(dir.path().to_path_buf()))
            .with_keys_stored(Arc::new(move || {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                true
            }));
        assert!(on_device.check(&direct(&settings)).turned_on, "the owner's decision: on by itself");
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    /// The bug hunt's #6: the notice was taken as it was left — so Ask switched off, or another
    /// provider chosen, before the panel next showed still read "Ask is on now… Nothing you ask
    /// leaves this Mac".
    #[test]
    fn a_notice_that_is_no_longer_true_is_never_shown() {
        let (dir, settings) = settings();
        let on_device = OnDevice::new(Arc::new(FakeOnDevice::available()), settings.clone(), Some(dir.path().to_path_buf()));
        assert!(on_device.check(&direct(&settings)).turned_on);
        settings.set(crate::ai::ENABLED_KEY, json!(false)).unwrap();
        assert_eq!(on_device.status(true).notice, None, "Ask is off");

        let (dir, settings) = self::settings();
        let on_device = OnDevice::new(Arc::new(FakeOnDevice::available()), settings.clone(), Some(dir.path().to_path_buf()));
        assert!(on_device.check(&direct(&settings)).turned_on);
        settings.set(crate::ai::DEFAULT_PROVIDER_KEY, json!("openai")).unwrap();
        assert_eq!(on_device.status(true).notice, None, "another provider answers");
    }

    #[test]
    fn the_copy_never_promises_ask_turns_on_by_itself_while_settings_json_could_not_be_read() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("settings.json"), b"{,}").unwrap();
        let settings = Arc::new(Settings::load(dir.path()));
        assert!(settings.unreadable().is_some(), "the premise: safe mode");
        let on_device = OnDevice::new(Arc::new(FakeOnDevice::unavailable(Reason::ModelNotReady)), settings, None);
        let detail = on_device.status(false).detail;
        assert!(!detail.contains("by itself"), "{detail}");
    }

    #[test]
    fn a_user_who_switched_ask_off_keeps_it_off_when_the_model_arrives() {
        let (dir, settings) = settings();
        settings.set(crate::ai::ENABLED_KEY, json!(false)).unwrap();
        let model = Arc::new(FakeOnDevice::available());
        let on_device = OnDevice::new(model, settings.clone(), Some(dir.path().to_path_buf()));
        assert!(!on_device.check(&direct(&settings)).turned_on);
        assert!(!crate::ai::enabled(&settings));
        assert_eq!(on_device.status(true).notice, None);
        assert_eq!(on_device.status(false).title, "Ask is off");
    }

    #[test]
    fn a_notice_already_shown_is_not_shown_again_after_a_reset_turns_ask_on_twice() {
        let (dir, settings) = settings();
        let on_device = OnDevice::new(Arc::new(FakeOnDevice::available()), settings.clone(), Some(dir.path().to_path_buf()));
        on_device.check(&direct(&settings));
        assert!(on_device.status(true).notice.is_some());
        // settings.json lost (a reset): Ask is turned on again, silently.
        let (_fresh_dir, fresh) = self::settings();
        let after_reset = OnDevice::new(Arc::new(FakeOnDevice::available()), fresh.clone(), Some(dir.path().to_path_buf()));
        assert!(after_reset.check(&direct(&fresh)).turned_on);
        assert_eq!(after_reset.status(true).notice, None);
    }

    #[test]
    fn the_watch_turns_ask_on_when_the_download_finishes_and_announces_it() {
        let (dir, settings) = settings();
        let model = Arc::new(FakeOnDevice::unavailable(Reason::ModelNotReady));
        let on_device = Arc::new(OnDevice::new(model.clone(), settings.clone(), Some(dir.path().to_path_buf())));
        let heard: Arc<Mutex<Vec<OnDeviceStatus>>> = Arc::default();
        let tell = heard.clone();
        on_device.start_every(
            Duration::from_millis(5),
            Arc::new(direct(&settings)),
            Arc::new(move |status: &OnDeviceStatus| tell.lock().unwrap().push(status.clone())),
        );
        for _ in 0..100 {
            if model.checks() >= 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!crate::ai::enabled(&settings), "not while it downloads");
        model.set_availability(Availability::Available);
        for _ in 0..400 {
            if crate::ai::enabled(&settings) && !heard.lock().unwrap().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(crate::ai::enabled(&settings), "on by itself once the model was ready");
        let heard = heard.lock().unwrap();
        assert!(heard.iter().any(|s| s.state == State::Available && s.ask_on), "{heard:?}");
        assert!(heard.iter().all(|s| s.notice.is_none()), "an announcement never carries the notice");
    }

    #[test]
    fn a_reason_that_cannot_change_is_not_watched() {
        let (_dir, settings) = settings();
        let model = Arc::new(FakeOnDevice::unavailable(Reason::DeviceNotEligible));
        let on_device = Arc::new(OnDevice::new(model.clone(), settings.clone(), None));
        on_device.start_every(Duration::from_millis(1), Arc::new(direct(&settings)), Arc::new(|_: &OnDeviceStatus| {}));
        for _ in 0..400 {
            if model.checks() >= 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        // Fifty intervals later, still the one look: the watch ended.
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(model.checks(), 1, "looked at once, at launch, and never again");
    }
}
