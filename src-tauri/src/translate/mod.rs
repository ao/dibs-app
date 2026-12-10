//! ⌘⇧T on this Mac: Apple's Translation framework, with no model and no network, where it can —
//! and the AI verb where it cannot (`ai::presets::Verb::Translate`).
//!
//! `TranslationSession(installedSource:target:)` is macOS 26's: a session over languages already
//! downloaded, usable outside SwiftUI. So [`route`] decides, from what the framework says about
//! the pair, which of three things ⌘⇧T does:
//!
//! - **On the Mac**, when both languages are downloaded. Nothing leaves the Mac, and Ask AI does
//!   not need to be on — there is no model.
//! - **Point to Settings**, when the pair is supported but a language is not downloaded: macOS
//!   downloads translation languages only from System Settings › General › Language & Region ›
//!   Translation Languages (or from a SwiftUI sheet Dibs's panel cannot host), so the refusal
//!   names that place and the card offers a button to it. Not a quiet hand-off to a cloud
//!   provider: the user asked for a translation, not for their text to leave the Mac.
//! - **The AI verb**, with Ask on, when this Mac cannot translate the pair at all — before macOS
//!   26, a pair Apple does not support, a language it cannot detect. Never silently: the route
//!   carries why, and `ipc::commands::ask_verb` puts it on the card with "↵ translates it with …"
//!   before anything goes to a model off the Mac. Apple's own model, on this Mac too, is not asked
//!   about.
//!
//! The decision is pure over the [`Translator`] seam; the framework is in
//! `swift/DibsNative/Translation.swift`, reached through `platform::macos::native::translate`.

use crate::ai::presets::{base_language, language_name, translation_target};
use std::sync::{Arc, Mutex};

/// Where the System Settings button goes for a language that is not downloaded.
pub const SETTINGS_PANE: &str = "translationLanguages";

/// What the framework says about translating `source` into `target` on this Mac.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pair {
    /// Both downloaded: it can be done now.
    Installed,
    /// Supported, and not downloaded.
    NotInstalled,
    /// Not a pair this Mac translates.
    Unsupported,
    /// No on-device translation now: `osTooOld` before macOS 26, `notBuilt` with no bridge,
    /// `unanswered` when the framework did not answer in time.
    NoTranslation(String),
}

/// Apple's Translation framework, behind a seam (AGENTS.md §1.5).
pub trait Translator: Send + Sync {
    /// The language `text` is in, as a code (`fr`, `zh-Hans`), when it can be told.
    fn detect(&self, text: &str) -> Option<String>;
    fn pair(&self, source: &str, target: &str) -> Pair;
    /// Translate. Blocks until the framework answers or gives up; called off the main thread.
    fn translate(&self, text: &str, source: &str, target: &str) -> Result<String, String>;
}

/// What ⌘⇧T does with a text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    OnDevice { source: String, target: String },
    /// The AI verb, into `target` — and `why` this Mac cannot do it, which the card says before
    /// anything is sent to a model that would take the text off the Mac (`ipc::commands::ask_verb`).
    Model { target: String, why: String },
    /// Neither; `settings_pane` is the System Settings button, when there is one.
    Refused { message: String, settings_pane: Option<&'static str> },
}

/// The decision — see the module comment.
pub fn route(translator: &dyn Translator, text: &str, named: Option<&str>, preferred: &[String], ask_on: bool) -> Route {
    let refused = |message: String| Route::Refused { message, settings_pane: None };
    let source = translator.detect(text);
    let target = match translation_target(named, source.as_deref(), preferred) {
        Ok(target) => target,
        Err(message) => return refused(message),
    };
    let into = language_name(&target);
    let Some(source) = source else {
        // On the Mac a session needs its source language; a model does not.
        return if ask_on {
            let why = "Dibs couldn't tell which language this is in, so it can't translate it on this Mac.".to_owned();
            Route::Model { target, why }
        } else {
            refused(format!(
                "Dibs couldn't tell which language this is in, so it can't translate it on this Mac. Turn on Ask \
                 in Settings › Ask to translate it into {into} with your model."
            ))
        };
    };
    if base_language(&source) == base_language(&target) {
        return refused(format!("This is already in {}.", language_name(&base_language(&source))));
    }
    let from = language_name(&source);
    match translator.pair(&source, &target) {
        Pair::Installed => Route::OnDevice { source, target },
        Pair::NotInstalled => Route::Refused {
            message: format!(
                "{from} to {into} isn't downloaded for translation on this Mac. Download the languages in System \
                 Settings › General › Language & Region › Translation Languages, then press ⌘⇧T again."
            ),
            settings_pane: Some(SETTINGS_PANE),
        },
        Pair::Unsupported if ask_on => Route::Model { target, why: format!("This Mac can't translate {from} to {into}.") },
        Pair::Unsupported => refused(format!(
            "This Mac can't translate {from} to {into}. Turn on Ask in Settings › Ask to translate it with your model."
        )),
        Pair::NoTranslation(why) if ask_on => Route::Model {
            target,
            why: match why.as_str() {
                "osTooOld" => "On-device translation needs macOS 26.",
                "unanswered" => "Translation on this Mac did not answer.",
                _ => "This build of Dibs can't translate on the Mac.",
            }
            .to_owned(),
        },
        Pair::NoTranslation(why) => refused(match why.as_str() {
            "osTooOld" => {
                "On-device translation needs macOS 26. Turn on Ask in Settings › Ask to translate with your model.".to_owned()
            }
            "unanswered" => "Translation on this Mac did not answer. Try again in a moment, or turn on Ask in Settings › \
                             Ask to translate with your model."
                .to_owned(),
            _ => "This build of Dibs can't translate on the Mac. Turn on Ask in Settings › Ask to translate with your \
                  model."
                .to_owned(),
        }),
    }
}

/// The translator wherever there is no bridge.
pub struct NotBuilt;

impl Translator for NotBuilt {
    fn detect(&self, _text: &str) -> Option<String> {
        None
    }
    fn pair(&self, _source: &str, _target: &str) -> Pair {
        Pair::NoTranslation("notBuilt".into())
    }
    fn translate(&self, _text: &str, _source: &str, _target: &str) -> Result<String, String> {
        Err("This build of Dibs cannot translate on the Mac.".into())
    }
}

/// This Mac's translator: the Swift bridge on macOS, [`NotBuilt`] elsewhere.
pub fn system_translator() -> Arc<dyn Translator> {
    #[cfg(target_os = "macos")]
    {
        Arc::new(crate::platform::macos::native::translate::MacTranslator)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Arc::new(NotBuilt)
    }
}

/// A translator that answers from a script and keeps what it was asked. Not `#[cfg(test)]`, for
/// `ai::fake`'s reason: `ipc::commands`' tests drive it too.
pub struct FakeTranslator {
    pub detected: Option<String>,
    pub pair: Pair,
    pub result: Result<String, String>,
    asked: Mutex<Vec<(String, String, String)>>,
}

impl FakeTranslator {
    pub fn new(detected: Option<&str>, pair: Pair, result: Result<&str, &str>) -> Self {
        Self {
            detected: detected.map(str::to_owned),
            pair,
            result: result.map(str::to_owned).map_err(str::to_owned),
            asked: Mutex::new(Vec::new()),
        }
    }

    /// Every `(text, source, target)` translated.
    pub fn asked(&self) -> Vec<(String, String, String)> {
        self.asked.lock().unwrap().clone()
    }
}

impl Translator for FakeTranslator {
    fn detect(&self, _text: &str) -> Option<String> {
        self.detected.clone()
    }
    fn pair(&self, _source: &str, _target: &str) -> Pair {
        self.pair.clone()
    }
    fn translate(&self, text: &str, source: &str, target: &str) -> Result<String, String> {
        self.asked.lock().unwrap().push((text.to_owned(), source.to_owned(), target.to_owned()));
        self.result.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preferred() -> Vec<String> {
        vec!["en-GB".into()]
    }

    #[test]
    fn a_pair_on_the_mac_is_translated_on_the_mac_with_ask_on_or_off() {
        let translator = FakeTranslator::new(Some("fr"), Pair::Installed, Ok("Hello"));
        for ask_on in [true, false] {
            assert_eq!(
                route(&translator, "Bonjour", None, &preferred(), ask_on),
                Route::OnDevice { source: "fr".into(), target: "en-GB".into() },
                "ask_on {ask_on}"
            );
        }
    }

    #[test]
    fn a_language_not_downloaded_points_to_settings_and_never_quietly_to_a_cloud() {
        let translator = FakeTranslator::new(Some("fr"), Pair::NotInstalled, Ok(""));
        for ask_on in [true, false] {
            let Route::Refused { message, settings_pane } = route(&translator, "Bonjour", None, &preferred(), ask_on) else {
                panic!("refused, with ask_on {ask_on}");
            };
            assert_eq!(settings_pane, Some(SETTINGS_PANE));
            assert!(message.contains("Translation Languages"), "{message}");
            assert!(message.contains("French"), "{message}");
            assert!(message.contains("English"), "{message}");
        }
    }

    #[test]
    fn an_older_mac_falls_back_to_the_ai_verb_only_while_ask_is_on() {
        // NaturalLanguage tells the language on every macOS; what the older one lacks is the session.
        let translator = FakeTranslator::new(Some("fr"), Pair::NoTranslation("osTooOld".into()), Ok(""));
        assert!(matches!(
            route(&translator, "Bonjour", None, &preferred(), true),
            Route::Model { target, .. } if target == "en-GB"
        ));
        let Route::Refused { message, settings_pane } = route(&translator, "Bonjour", None, &preferred(), false) else {
            panic!("refused");
        };
        assert!(message.contains("macOS 26"), "{message}");
        assert!(message.contains("Ask"), "{message}");
        assert_eq!(settings_pane, None);
    }

    #[test]
    fn an_unsupported_pair_or_an_unknown_language_goes_to_the_model_or_says_why() {
        let unsupported = FakeTranslator::new(Some("tlh"), Pair::Unsupported, Ok(""));
        assert!(matches!(route(&unsupported, "nuqneH", None, &preferred(), true), Route::Model { target, .. } if target == "en-GB"));
        assert!(matches!(route(&unsupported, "nuqneH", None, &preferred(), false), Route::Refused { .. }));
        let unknown = FakeTranslator::new(None, Pair::Installed, Ok(""));
        assert!(matches!(route(&unknown, "???", None, &preferred(), true), Route::Model { target, .. } if target == "en-GB"));
        let Route::Refused { message, .. } = route(&unknown, "???", None, &preferred(), false) else { panic!() };
        assert!(message.contains("couldn't tell"), "{message}");
    }

    /// The bug hunt's #4: a translation this Mac could not make went to the saved provider with no
    /// word first. The route now carries why, which the card says before anything is sent
    /// (`ipc::commands::ask_verb`, which asks first for any model off the Mac).
    #[test]
    fn a_translation_this_mac_cannot_make_says_why_before_any_model_is_asked() {
        for (translator, says) in [
            (FakeTranslator::new(Some("fr"), Pair::NoTranslation("osTooOld".into()), Ok("")), "macOS 26"),
            (FakeTranslator::new(Some("tlh"), Pair::Unsupported, Ok("")), "can't translate"),
            (FakeTranslator::new(None, Pair::Installed, Ok("")), "couldn't tell"),
            (FakeTranslator::new(Some("fr"), Pair::NoTranslation("unanswered".into()), Ok("")), "did not answer"),
            (FakeTranslator::new(Some("fr"), Pair::NoTranslation("notBuilt".into()), Ok("")), "can't translate on the Mac"),
        ] {
            let Route::Model { why, .. } = route(&translator, "texte", None, &preferred(), true) else {
                panic!("to the model, for {says}");
            };
            assert!(why.contains(says), "{says}: {why:?}");
            assert!(translator.asked().is_empty(), "nothing translated on the way");
        }
    }

    #[test]
    fn text_already_in_the_named_language_is_not_translated() {
        let translator = FakeTranslator::new(Some("fr"), Pair::Installed, Ok(""));
        let Route::Refused { message, .. } = route(&translator, "Bonjour", Some("fr-FR"), &preferred(), true) else {
            panic!("refused");
        };
        assert!(message.contains("already in French"), "{message}");
    }

    #[test]
    fn with_no_language_named_the_target_is_the_users_own() {
        // German text, an English reader: into English. English text, an English and French
        // reader: into French — the next language they read.
        let german = FakeTranslator::new(Some("de"), Pair::Installed, Ok(""));
        assert_eq!(route(&german, "Hallo", None, &preferred(), false), Route::OnDevice { source: "de".into(), target: "en-GB".into() });
        let english = FakeTranslator::new(Some("en"), Pair::Installed, Ok(""));
        let both = vec!["en-GB".to_owned(), "fr-FR".to_owned()];
        assert_eq!(route(&english, "Hello", None, &both, false), Route::OnDevice { source: "en".into(), target: "fr-FR".into() });
    }
}
