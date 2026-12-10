//! The BYOK AI provider layer behind the Ask surface (spec §8).
//!
//! Shape of the module, and why:
//!
//! | File | Holds |
//! |---|---|
//! | `provider.rs` | The `AiProvider` trait, the shared value types, the error taxonomy, the `HttpTransport` seam, and the two pure stream framers. |
//! | `anthropic.rs` · `openai.rs` · `gemini.rs` · `compatible.rs` · `bedrock.rs` | One provider each: how it shapes a request, how it frames a stream, how it names an error. |
//! | `apple/` | Apple's on-device model: no key, no network, no tools of its own — the snapshot differ, the 4,096-token budget, the native seam and its fake. |
//! | `on_device.rs` | Ask on by default with Apple's model where it can answer: the launch-time decision, the one-time notice, the watch for a model that becomes ready, and the state the tour and Settings › Ask show. |
//! | `presets.rs` | The one-key verbs (rewrite, summarise, translate): their prompts, sent "bare" — without Ask's own system prompt. |
//! | `selection.rs` | The frontmost app's selection, read once when the panel opens, behind every gate it must pass. |
//! | `aws.rs` | Signing in to AWS for `bedrock.rs`: which profile, its credentials (by `aws-config`, over `transport.rs`), and SigV4. |
//! | `eventstream.rs` | The third pure framer: the AWS event stream's binary, checksummed messages. |
//! | `transport.rs` | The one file that reaches `reqwest`: one adapter, one method, no logic. |
//! | `service.rs` | What the IPC commands drive — key management, provider/model resolution, and one streaming turn with cancellation, going round the tool loop when the model calls tools. |
//! | `kept.rs` | The sink that keeps each finished turn in `store::conversations` for ⌘Y, while [`keep_history`] says so, and says on the answer when it could not. |
//! | `system_prompt.rs` | The system prompt every question is sent with: who Dibs is, today's date, the zone, locale and units, the tools, how to answer and cite, and the user's own `ai.aboutMe`. |
//! | `clock.rs` | Local time through `libc`, for that prompt and for tools that speak in the user's days. |
//! | `tools/` | The provider-neutral tools: registry, schemas, policy (auto or ask first), the retrievers over clips and notes, and the slots the vault, recall and answers streams fill. |
//! | `fake.rs` | A scripted provider and a scripted transport, so both the UI and every provider are testable with no network and no key. |
//!
//! **Keys never leave the keychain except as an HTTP header.** They are read per
//! call by `ApiKey::fetch`, never held in a provider struct, never written to
//! settings, never sent to a webview, and structurally unable to appear in a
//! `Debug` rendering or a `tracing` line — see `crate::secrets` for the
//! mechanism (the type lives there so that the *store's* signature enforces it)
//! and `provider`'s tests for the assertions. `service::AiService` is the only
//! thing the command layer holds, and it exposes no method that can return key
//! material: "is a key stored for this provider" answers `bool`.
//!
//! **The socket is one file wide.** Providers depend on `HttpTransport`;
//! `transport::ReqwestTransport` is the single implementation that touches a
//! network, and everything else in this module is tested against
//! `fake::FakeTransport` with recorded fixtures. That is the reason the seam is
//! here rather than at four `reqwest` call sites — and the reason the streaming
//! path, the cancel path and every provider's wire format are assertable in unit
//! tests with no network, no key and no keychain prompt.

pub mod answered;
pub mod anthropic;
pub mod apple;
pub mod aws;
pub mod bedrock;
pub mod clock;
pub mod compatible;
pub mod eventstream;
pub mod fake;
pub mod gemini;
pub mod kept;
pub mod on_device;
pub mod openai;
pub mod presend;
pub mod presets;
pub mod provider;
pub mod selection;
pub mod service;
pub mod system_prompt;
pub mod tools;
pub mod transport;

use crate::secrets::Secrets;
use crate::settings::Settings;
use provider::{AiError, AiProvider, HttpTransport, Result};
use std::sync::Arc;

/// The settings key naming the provider to use when the user has not switched
/// one for the current conversation.
pub const DEFAULT_PROVIDER_KEY: &str = "ai.defaultProvider";
/// The settings key naming the model to use by default.
pub const DEFAULT_MODEL_KEY: &str = "ai.defaultModel";
/// The settings key holding the OpenAI-compatible endpoint.
pub const COMPATIBLE_BASE_URL_KEY: &str = "ai.compatibleBaseUrl";
/// The settings key that turns the whole AI surface on. Off in the schema — and turned on by
/// Dibs itself, once, where Apple's on-device model can answer and the user has never chosen
/// (`on_device`): that model sends nothing off the Mac, so the reason for "off" does not apply.
pub const ENABLED_KEY: &str = "ai.enabled";
/// The settings key that lets a thinking model take its own default time. Off by default.
pub const THINK_HARDER_KEY: &str = "ai.thinkHarder";
/// The settings key that lets Ask look things up in the user's clips and notes. Off by default.
pub const TOOLS_KEY: &str = "ai.tools";
/// The settings key for whether Ask offers, once, to turn look-ups on when a question needs them.
pub const OFFER_LOOKUPS_KEY: &str = "ai.offerLookups";
/// The settings key for whether Ask keeps its conversations for ⌘Y. On by default.
pub const KEEP_HISTORY_KEY: &str = "ai.keepConversationHistory";

/// Whether the user has turned Ask AI on.
///
/// The one reader of [`ENABLED_KEY`] in Rust, so every gate — provider
/// construction, the Ask chord, the tray item, the `ai.*` verbs, the selection
/// read — asks the same question the same way. `false` when the value is
/// missing or mistyped: a settings file that cannot say "on" is not consent to
/// send anything anywhere.
pub fn enabled(settings: &Settings) -> bool {
    settings.get_bool(ENABLED_KEY).unwrap_or(false)
}

/// Whether the user has let models think as long as they like ([`THINK_HARDER_KEY`]).
///
/// Read per ask by `AiService`, so flipping it in Settings changes the next question.
/// `false` when missing or mistyped, which is the shipped default and the answer that
/// starts sooner.
pub fn think_harder(settings: &Settings) -> bool {
    settings.get_bool(THINK_HARDER_KEY).unwrap_or(false)
}

/// Whether Ask may offer tools ([`TOOLS_KEY`]). Read per question, so switching it on or off
/// changes the next one. `false` when missing or mistyped: what a look-up finds is sent to the
/// provider, and a settings file that cannot say "yes" is not the user allowing that.
pub fn tools_enabled(settings: &Settings) -> bool {
    settings.get_bool(TOOLS_KEY).unwrap_or(false)
}

/// Whether a finished Ask turn is kept ([`KEEP_HISTORY_KEY`]): Ask on, and the switch on. Read per
/// turn by `ask_send` and `ask_verb`, so switching it off keeps nothing from the next turn on —
/// and nothing asked while it was off is written later, because nothing was held to write.
///
/// A key the user never set reads as the schema's `true` (`Settings::get`), and so does one that is
/// not a bool: Settings › Ask draws `Settings::effective`, which reports the schema default for it,
/// and a switch drawn on while nothing is kept is a setting that lies (REVIEW M2).
pub fn keep_history(settings: &Settings) -> bool {
    enabled(settings)
        && settings.get_bool(KEEP_HISTORY_KEY).unwrap_or_else(|| {
            crate::settings::schema::SCHEMA
                .iter()
                .find(|def| def.key == KEEP_HISTORY_KEY)
                .and_then(|def| def.default.as_bool())
                .unwrap_or(false)
        })
}

/// The namespace every AI verb lives in (`ai.ask`, `ai.structure`). The one-key verbs —
/// rewrite, summarise, translate (`presets`) — are keys on a row rather than ⌘K verbs, and are
/// gated by `ask_verb` itself.
///
/// A namespace rather than a list of ids, because `Registry::register` already
/// forces every id into `namespace.verb` form — so a new AI verb is withheld
/// while AI is off by being named like one, with nobody having to remember a
/// second table.
pub const VERB_NAMESPACE: &str = "ai";

/// The verbs named outside [`VERB_NAMESPACE`] that are Ask all the same: a file's *Ask about
/// this* attaches it to the next question (`actions::fileverbs`), and with Ask off there is no
/// question to attach it to.
pub const ASK_VERBS_ELSEWHERE: &[&str] = &["files.ask"];

/// Whether `id` is an AI verb.
pub fn is_ai_verb(id: &str) -> bool {
    id.split_once('.')
        .is_some_and(|(namespace, _)| namespace == VERB_NAMESPACE)
        || ASK_VERBS_ELSEWHERE.contains(&id)
}

/// Whether the palette must hold `id` back right now: an AI verb, with AI off.
pub fn withholds_verb(settings: &Settings, id: &str) -> bool {
    is_ai_verb(id) && !enabled(settings)
}

/// Join a base URL and an absolute path without producing a double slash.
///
/// `ai.compatibleBaseUrl` is typed by a human, and "http://localhost:11434/v1/"
/// is at least as likely as the version without the trailing slash. A `//` in the
/// path is a 404 on some servers and silently fine on others, which is the worst
/// combination — it works for whoever tested it and fails for someone else.
pub(crate) fn join(base: &str, path: &str) -> String {
    format!("{}{}", base.trim_end_matches('/'), path)
}

/// Which provider. One enum rather than bare strings, so a typo is a compile
/// error and the mapping from a settings value to an implementation exists in
/// exactly one place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProviderId {
    Anthropic,
    OpenAi,
    Gemini,
    /// Any OpenAI-shaped endpoint: Ollama, LM Studio, Groq, OpenRouter.
    Compatible,
    /// Amazon Bedrock, signed in with an AWS profile or a Bedrock API key.
    Bedrock,
    /// Apple's on-device model (FoundationModels): no key, no network. Appended last, so every
    /// stored `ai.defaultProvider` and conversation row keeps its meaning.
    Apple,
}

impl ProviderId {
    /// Every variant, so the `⌘M` picker and the tests can enumerate providers
    /// without matching.
    pub const ALL: &'static [ProviderId] = &[
        ProviderId::Anthropic,
        ProviderId::OpenAi,
        ProviderId::Gemini,
        ProviderId::Compatible,
        ProviderId::Bedrock,
        ProviderId::Apple,
    ];

    /// The id used in three places at once: the `ai.defaultProvider` settings
    /// variant, the keychain account the provider's key is stored under, and the
    /// `provider` column of `conversations`. One function for all three is what
    /// keeps a stored key findable by the provider that needs it —
    /// `provider_ids_match_the_settings_schema` pins the first of those.
    pub fn as_str(&self) -> &'static str {
        match self {
            ProviderId::Anthropic => anthropic::ID,
            ProviderId::OpenAi => openai::ID,
            ProviderId::Gemini => gemini::ID,
            ProviderId::Compatible => compatible::ID,
            ProviderId::Bedrock => bedrock::ID,
            ProviderId::Apple => apple::ID,
        }
    }

    /// `None` for an unrecognised id rather than a default, because silently
    /// falling back to Anthropic when settings say `openai` would send a request
    /// to a provider the user did not choose, with a key they did not intend to
    /// use.
    pub fn from_str_opt(s: &str) -> Option<ProviderId> {
        ProviderId::ALL.iter().copied().find(|p| p.as_str() == s)
    }

    /// What to call this provider in front of a human.
    ///
    /// Here rather than in the UI so that the model picker, the settings key
    /// field and any error message all spell it the same way — and so that the
    /// spelling the vendor uses ("OpenAI", not "Openai") is stated once.
    pub fn display_name(&self) -> &'static str {
        match self {
            ProviderId::Anthropic => "Anthropic",
            ProviderId::OpenAi => "OpenAI",
            ProviderId::Gemini => "Google Gemini",
            ProviderId::Compatible => "OpenAI-compatible",
            ProviderId::Bedrock => "Amazon Bedrock",
            ProviderId::Apple => apple::DISPLAY_NAME,
        }
    }

    /// Whether this provider requires a stored key before it can be used.
    ///
    /// False for `Compatible`, whose endpoint may be a local server that takes no
    /// credential, for `Bedrock`, which signs in with an AWS profile unless a key is
    /// stored, and for `Apple`, which runs on this Mac and has no key at all. The settings
    /// UI uses this to decide whether an empty key field is a problem or just an empty field.
    pub fn requires_key(&self) -> bool {
        !matches!(self, ProviderId::Compatible | ProviderId::Bedrock | ProviderId::Apple)
    }

    /// Whether this provider answers on this Mac and never takes a key: Apple's on-device model.
    /// Nothing stored under its id is ever read (`AiService::status`).
    pub fn on_device(&self) -> bool {
        matches!(self, ProviderId::Apple)
    }
}

/// Build the provider `id`, reading whatever configuration it needs from
/// `settings`.
///
/// Takes the transport rather than creating one so a caller can share a single
/// connection pool across providers, and so a test can pass a fake.
///
/// **Refuses outright while Ask AI is off** ([`enabled`]). This is the choke
/// point for AI requests, not one gate among several: every request to a model
/// provider is made by a provider, every provider is made here, and `AiService`
/// holds the transport they share. Hiding the Ask surface stops a user *asking*; this is what
/// stops a stale panel, a hidden window or a future caller from *sending*.
pub fn build(
    id: ProviderId,
    transport: Arc<dyn HttpTransport>,
    secrets: Arc<Secrets>,
    settings: &Settings,
) -> Result<Arc<dyn AiProvider>> {
    build_with(id, transport, secrets, settings, aws::AwsFiles::standard(), apple::system_model())
}

/// [`build`], with the AWS profile files Bedrock reads named — `AiService` passes its own, so
/// a test never reads the `~/.aws` of the machine it runs on — and the on-device model Apple's
/// provider talks to, for the same reason. Constructing a provider reads nothing; a file is
/// opened only when Bedrock is asked something, and the model only when Apple is.
pub fn build_with(
    id: ProviderId,
    transport: Arc<dyn HttpTransport>,
    secrets: Arc<Secrets>,
    settings: &Settings,
    aws_files: aws::AwsFiles,
    on_device: Arc<dyn apple::OnDeviceModel>,
) -> Result<Arc<dyn AiProvider>> {
    if !enabled(settings) {
        return Err(AiError::Disabled);
    }
    Ok(match id {
        ProviderId::Anthropic => Arc::new(anthropic::Anthropic::new(transport, secrets)),
        ProviderId::OpenAi => Arc::new(openai::OpenAi::new(transport, secrets)),
        ProviderId::Gemini => Arc::new(gemini::Gemini::new(transport, secrets)),
        ProviderId::Compatible => {
            let base_url = settings.get_str(COMPATIBLE_BASE_URL_KEY).unwrap_or_default();
            Arc::new(compatible::Compatible::new(transport, secrets, base_url)?)
        }
        ProviderId::Bedrock => Arc::new(bedrock::Bedrock::new(transport, secrets, settings, aws_files)),
        ProviderId::Apple => Arc::new(apple::Apple::new(on_device)),
    })
}

/// The provider id named by `ai.defaultProvider`.
///
/// An unrecognised value is a `Config` error naming the key, not a fallback: the
/// settings validator already restricts this key to four variants, so a bad
/// value here means something wrote settings.json by hand, and guessing on their
/// behalf would route a prompt to an unintended provider.
pub fn default_provider_id(settings: &Settings) -> Result<ProviderId> {
    let configured = settings.get_str(DEFAULT_PROVIDER_KEY).unwrap_or_default();
    ProviderId::from_str_opt(&configured).ok_or_else(|| {
        AiError::Config(format!(
            "{DEFAULT_PROVIDER_KEY} is '{configured}', which is not one of {:?}",
            ProviderId::ALL
                .iter()
                .map(ProviderId::as_str)
                .collect::<Vec<_>>()
        ))
    })
}

/// Build the provider named by `ai.defaultProvider`.
pub fn default_provider(
    transport: Arc<dyn HttpTransport>,
    secrets: Arc<Secrets>,
    settings: &Settings,
) -> Result<Arc<dyn AiProvider>> {
    build(default_provider_id(settings)?, transport, secrets, settings)
}

/// The model named by `ai.defaultModel`.
///
/// Here rather than at the call site so the Ask surface and any AI action
/// (spec §9's declarative `"provider": "default"`) resolve it the same way.
pub fn default_model(settings: &Settings) -> Option<String> {
    settings
        .get_str(DEFAULT_MODEL_KEY)
        .map(|m| m.trim().to_owned())
        .filter(|m| !m.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::fake::FakeTransport;
    use crate::settings::schema::{SettingKind, SCHEMA};

    /// An install where the user has turned Ask AI on — the premise of every test here
    /// that builds a provider. The shipped default is off, and the two tests that are
    /// about that state use [`settings_as_shipped`].
    fn settings() -> (tempfile::TempDir, Settings) {
        let (dir, settings) = settings_as_shipped();
        settings.set(ENABLED_KEY, serde_json::json!(true)).unwrap();
        (dir, settings)
    }

    fn settings_as_shipped() -> (tempfile::TempDir, Settings) {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        (dir, settings)
    }

    #[test]
    fn ai_is_off_until_the_user_turns_it_on() {
        // AGENTS.md §1.7, and the reason the key exists: a fresh install has an HTTP client
        // in it and no consent to use it. The schema's default and `enabled` must say the
        // same thing, because the Settings checkbox renders one and every gate reads the other.
        // Where Apple's on-device model can answer, Dibs turns the switch on by itself at
        // launch — once, and never over the user's own choice (`on_device::decide`) — which is
        // a write of the setting, not a different default: this stays true.
        let def = SCHEMA
            .iter()
            .find(|d| d.key == ENABLED_KEY)
            .expect("ai.enabled must exist in the settings schema");
        assert_eq!(def.default, serde_json::json!(false), "ai.enabled must ship off");

        let (_dir, settings) = settings_as_shipped();
        assert!(!enabled(&settings), "a fresh install reads as AI off");

        settings.set(ENABLED_KEY, serde_json::json!(true)).unwrap();
        assert!(enabled(&settings), "and the switch is what turns it on");
    }

    #[test]
    fn exactly_the_ask_rows_wait_for_the_switch() {
        // The set, not a count, and in both directions. Deleting one of these `requires`
        // would draw a control for a surface that is off (AGENTS.md §1.1) — a provider
        // picker over a switch that says nothing is sent, or a chord field for a chord Rust
        // will not register — and nothing else would fail. A new `ai.*` row added with
        // `requires: None` fails here too, so it cannot ship ungated by omission.
        //
        // Fourteen, where DIBS-136 criterion 2 says five: the two Ask chords are gated as well,
        // because a chord for a surface that is off is the §1.1 control in its purest form,
        // and `ai.thinkHarder`, Bedrock's profile and Region, `ai.aboutMe`, `ai.tools`,
        // `ai.offerLookups` and `ai.readSelection` came later and configure nothing while
        // nothing is asked.
        let gated: std::collections::BTreeSet<&str> = SCHEMA
            .iter()
            .filter(|d| d.requires == Some(ENABLED_KEY))
            .map(|d| d.key)
            .collect();
        let expected: std::collections::BTreeSet<&str> = [
            "ai.defaultProvider",
            "ai.defaultModel",
            "ai.compatibleBaseUrl",
            "ai.attachSelectionAutomatically",
            "ai.keepConversationHistory",
            "ai.thinkHarder",
            "ai.bedrockProfile",
            "ai.bedrockRegion",
            "ai.aboutMe",
            "ai.tools",
            "ai.offerLookups",
            "ai.readSelection",
            "hotkey.surface.ask",
            "hotkey.ask",
        ]
        .into_iter()
        .collect();
        assert_eq!(gated, expected);

        let ungated_ai: Vec<&str> = SCHEMA
            .iter()
            .filter(|d| d.key.starts_with("ai.") && d.key != ENABLED_KEY && d.requires.is_none())
            .map(|d| d.key)
            .collect();
        assert!(ungated_ai.is_empty(), "ai.* rows drawn while AI is off: {ungated_ai:?}");
    }

    #[test]
    fn models_are_asked_to_think_briefly_until_the_user_says_otherwise() {
        // The user's report was "the responses are extremely slow" on a model that thinks
        // before answering and streams none of it. The schema's default and the reader
        // must agree, because the Settings switch renders one and every ask reads the other.
        let def = SCHEMA
            .iter()
            .find(|d| d.key == THINK_HARDER_KEY)
            .expect("ai.thinkHarder must exist in the settings schema");
        assert_eq!(def.default, serde_json::json!(false), "ai.thinkHarder must ship off");
        assert_eq!(def.section, "Ask");
        // The tooltip says what each provider is actually sent, and that it costs.
        let tooltip = def.tooltip.unwrap_or_default();
        assert!(tooltip.contains("OpenAI models use their own default"), "{tooltip}");
        assert!(tooltip.contains("medium"), "{tooltip}");

        let (_dir, settings) = settings();
        assert!(!think_harder(&settings), "a fresh install asks for brief thinking");

        settings.set(THINK_HARDER_KEY, serde_json::json!(true)).unwrap();
        assert!(think_harder(&settings));
    }

    #[test]
    fn history_is_kept_only_while_ask_is_on_and_the_switch_says_so() {
        // The switch ships on, and the privacy page promises Ask's conversations are kept: the
        // reader and the schema must agree on that. Off must mean nothing new is written, and
        // with Ask itself off there is no turn to keep — a translation made on this Mac while
        // Ask is off included (`ask_verb`).
        let def = SCHEMA
            .iter()
            .find(|d| d.key == KEEP_HISTORY_KEY)
            .expect("ai.keepConversationHistory must exist in the settings schema");
        assert_eq!(def.default, serde_json::json!(true), "history ships on");

        let (_dir, settings) = settings_as_shipped();
        assert!(!keep_history(&settings), "with Ask off nothing is kept");

        settings.set(ENABLED_KEY, serde_json::json!(true)).unwrap();
        assert!(keep_history(&settings), "Ask on and the key unset reads as the schema's on");

        settings.set(KEEP_HISTORY_KEY, serde_json::json!(false)).unwrap();
        assert!(!keep_history(&settings), "the switch off keeps nothing new");
    }

    /// Every sentence about the switch's default is true: it is on as shipped, for everyone. They also
    /// said it began off for someone who had used a version before 0.5.0, which a launch stored for
    /// them; that step went with the upgrade path from before 0.5.0 (the 0.5.1 design, decision 2),
    /// and a sentence still promising it would be a setting that lies (AGENTS.md §1.7).
    #[test]
    fn the_copy_says_conversations_are_kept_as_shipped_and_promises_no_other_default() {
        let flat = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let def = SCHEMA.iter().find(|d| d.key == KEEP_HISTORY_KEY).expect("the switch");
        assert_eq!(def.default, serde_json::json!(true), "the copy says on as shipped");
        let tooltip = def.tooltip.unwrap_or_default();
        assert!(tooltip.ends_with(" On as shipped."), "{tooltip}");
        assert!(!tooltip.contains("to begin with"), "{tooltip}");
        // And what else takes them (the owner's decision, 2026-11-05: `trash::forget_everything`).
        assert!(tooltip.contains("delete them from ⌘Y or choose Erase everything now"), "{tooltip}");
        for name in ["docs/privacy.md", "README.md"] {
            let text = flat(&std::fs::read_to_string(format!("../{name}")).expect(name));
            assert!(text.contains("It is on as shipped. "), "{name} does not say the default");
            assert!(!text.contains("off to begin with"), "{name} promises another default");
            assert!(text.contains("Erase everything now erases them all"), "{name} does not say the erase takes them");
        }
    }

    #[test]
    fn a_mistyped_history_switch_reads_as_settings_shows_it() {
        // REVIEW M2. Settings › Ask draws `effective()`, which reports a bool key's schema default
        // for a value that is not a bool — so a hand-edited `"true"` is drawn on. Read as off here,
        // the switch said on while nothing was kept: a setting that lies (AGENTS.md §1.7).
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("settings.json"),
            serde_json::json!({ ENABLED_KEY: true, KEEP_HISTORY_KEY: "true" }).to_string(),
        )
        .unwrap();
        let settings = Settings::load(dir.path());
        let drawn = settings.effective()[KEEP_HISTORY_KEY].as_bool().expect("drawn as a bool");
        assert_eq!(keep_history(&settings), drawn, "Rust and Settings disagree about the switch");
    }

    #[test]
    fn ask_looks_nothing_up_until_the_user_turns_look_ups_on() {
        // What a look-up finds goes to the provider; that is the user's to allow, not a default.
        let def = SCHEMA.iter().find(|d| d.key == TOOLS_KEY).expect("ai.tools must exist in the settings schema");
        assert_eq!(def.default, serde_json::json!(false), "ai.tools must ship off");
        let (_dir, settings) = settings();
        assert!(!tools_enabled(&settings), "a fresh install offers no tools");
        settings.set(TOOLS_KEY, serde_json::json!(true)).unwrap();
        assert!(tools_enabled(&settings));

        let offer = SCHEMA.iter().find(|d| d.key == OFFER_LOOKUPS_KEY).expect("ai.offerLookups must exist");
        assert_eq!(offer.default, serde_json::json!(true));
        assert_eq!(offer.requires, Some(ENABLED_KEY));
    }

    #[test]
    fn the_ask_tooltips_say_what_goes_with_every_question() {
        let tooltip = |key: &str| SCHEMA.iter().find(|d| d.key == key).and_then(|d| d.tooltip).unwrap_or_default();
        let enabled = tooltip(ENABLED_KEY);
        assert!(enabled.contains("today's date, your time zone and your locale"), "{enabled}");
        assert!(enabled.contains("only if you turn on look-ups"), "{enabled}");
        let selection = tooltip("ai.attachSelectionAutomatically");
        assert!(!selection.contains("Nothing is ever sent without being shown"), "no longer true: {selection}");
        let about = tooltip(system_prompt::ABOUT_ME_KEY);
        assert!(about.contains("whether or not you write anything here"), "{about}");
        let tools = tooltip(TOOLS_KEY);
        assert!(tools.contains("Off by default"), "{tools}");
    }

    #[test]
    fn about_me_ships_empty_and_an_over_long_one_is_refused_where_it_is_typed() {
        let def = SCHEMA
            .iter()
            .find(|d| d.key == system_prompt::ABOUT_ME_KEY)
            .expect("ai.aboutMe must exist in the settings schema");
        assert_eq!(def.default, serde_json::json!(""));
        // The privacy statement is made where the field is.
        assert!(def.tooltip.is_some_and(|t| t.contains("Sent word for word with every question")));
        let (_dir, settings) = settings();
        let long = "x".repeat(system_prompt::ABOUT_ME_MAX_CHARS + 1);
        assert!(settings.set(system_prompt::ABOUT_ME_KEY, serde_json::json!(long)).is_err());
        assert!(settings.set(system_prompt::ABOUT_ME_KEY, serde_json::json!("I work in Leeds.")).is_ok());
    }

    #[test]
    fn no_provider_can_be_built_while_ai_is_off() {
        // The single choke point. Every request to a model provider goes through a
        // provider, and every provider comes from `build` — so refusing here is what makes
        // "no AI request while AI is off" structural rather than a promise each caller keeps.
        // `service::tests::with_ai_off_no_entry_point_reaches_the_network` holds the same
        // claim from the IPC side, with a transport that would have answered.
        let (_dir, settings) = settings_as_shipped();

        for id in ProviderId::ALL {
            let refused = build(
                *id,
                Arc::new(FakeTransport::new()),
                Arc::new(Secrets::in_memory()),
                &settings,
            );
            assert!(
                matches!(refused, Err(AiError::Disabled)),
                "{id:?} was built while ai.enabled is false"
            );
        }
        assert!(matches!(
            default_provider(
                Arc::new(FakeTransport::new()),
                Arc::new(Secrets::in_memory()),
                &settings
            ),
            Err(AiError::Disabled)
        ));
    }

    #[test]
    fn only_the_ai_namespace_is_withheld_and_only_while_ai_is_off() {
        // The namespace is the property (`VERB_NAMESPACE`), so the edges are what can go
        // wrong: a verb that merely *mentions* "ai" must not vanish with the feature.
        assert!(is_ai_verb("ai.ask"));
        assert!(is_ai_verb("ai.transform"));
        for other in ["case.upper", "app.trash", "aim.verb", "mail.ai", "ai", ""] {
            assert!(!is_ai_verb(other), "{other} is not an AI verb");
        }

        let (_dir, settings) = settings_as_shipped();
        assert!(withholds_verb(&settings, "ai.ask"));
        assert!(!withholds_verb(&settings, "case.upper"));

        settings.set(ENABLED_KEY, serde_json::json!(true)).unwrap();
        assert!(!withholds_verb(&settings, "ai.ask"));
    }

    #[test]
    fn provider_ids_match_the_settings_schema() {
        // `ai.defaultProvider`'s variants are what a user's settings.json can
        // contain. If this enum drifted from that list, a perfectly valid setting
        // would resolve to no provider and Ask would fail with a config error the
        // user could not act on.
        let def = SCHEMA
            .iter()
            .find(|d| d.key == DEFAULT_PROVIDER_KEY)
            .expect("ai.defaultProvider must exist in the settings schema");

        let SettingKind::Enum(variants) = def.kind else {
            panic!("ai.defaultProvider must be an Enum, got {:?}", def.kind);
        };

        let ids: Vec<&str> = ProviderId::ALL.iter().map(ProviderId::as_str).collect();
        assert_eq!(
            ids, variants,
            "ProviderId and the ai.defaultProvider schema variants must agree, \
             in the same order"
        );
    }

    #[test]
    fn the_shipped_default_provider_resolves() {
        // Guards the first-run path: a default nothing can build would make Ask
        // unusable out of the box.
        let default = SCHEMA
            .iter()
            .find(|d| d.key == DEFAULT_PROVIDER_KEY)
            .unwrap()
            .default
            .as_str()
            .unwrap()
            .to_owned();

        assert!(ProviderId::from_str_opt(&default).is_some(), "{default}");
    }

    #[test]
    fn every_provider_id_round_trips() {
        for id in ProviderId::ALL {
            assert_eq!(ProviderId::from_str_opt(id.as_str()), Some(*id));
        }
        // No silent fallback for something unrecognised.
        assert_eq!(ProviderId::from_str_opt("skynet"), None);
        assert_eq!(ProviderId::from_str_opt(""), None);
    }

    #[test]
    fn only_a_local_endpoint_bedrock_and_apples_model_can_run_without_a_stored_key() {
        // A local Ollama takes no credential, and Bedrock signs in with an AWS profile the
        // user already has; the three other hosted APIs need a key pasted in. Bedrock's key
        // is optional, so demanding one would refuse the route the user asked for ("use keys
        // or local profiles"). Apple's on-device model has no key at all: asking for one would
        // put a key field in front of the one provider that never needs it.
        assert!(ProviderId::Anthropic.requires_key());
        assert!(ProviderId::OpenAi.requires_key());
        assert!(ProviderId::Gemini.requires_key());
        assert!(!ProviderId::Compatible.requires_key());
        assert!(!ProviderId::Bedrock.requires_key());
        assert!(!ProviderId::Apple.requires_key());
        assert_eq!(
            ProviderId::ALL.iter().filter(|id| id.on_device()).collect::<Vec<_>>(),
            [&ProviderId::Apple],
            "only Apple's model is on the device"
        );
    }

    #[test]
    fn apple_is_appended_last_so_every_stored_id_keeps_its_meaning() {
        // `ai.defaultProvider` and `conversations.provider` hold these strings; a variant inserted
        // in the middle would not change them, but the schema's order is pinned to this one
        // (`provider_ids_match_the_settings_schema`), and appending is the rule for both.
        assert_eq!(ProviderId::ALL.last(), Some(&ProviderId::Apple));
        assert_eq!(ProviderId::Apple.as_str(), "apple");
        assert_eq!(ProviderId::Apple.display_name(), "Apple on-device");
    }

    #[test]
    fn bedrocks_profile_and_region_ship_as_the_aws_clis_own_defaults() {
        // `default` is the profile `aws` uses when none is named, and a blank Region means the
        // profile's own — so a Mac where `aws` already works needs nothing typed here.
        let def = |key: &str| SCHEMA.iter().find(|d| d.key == key).unwrap_or_else(|| panic!("{key}"));
        let profile = def(bedrock::PROFILE_KEY);
        assert_eq!(profile.default, serde_json::json!("default"));
        assert_eq!(profile.kind, SettingKind::Text);
        let region = def(bedrock::REGION_KEY);
        assert_eq!(region.default, serde_json::json!(""));
        assert_eq!(region.kind, SettingKind::Text);
        for def in [profile, region] {
            assert_eq!(def.section, "Ask");
            assert_eq!(def.requires, Some(ENABLED_KEY));
            // The privacy promise is made where the field is, not only in the README.
            assert!(def.tooltip.is_some_and(|t| t.contains("~/.aws")), "{}", def.key);
        }

        let (_dir, settings) = settings();
        assert_eq!(bedrock::profile_setting(&settings), "default");
        assert_eq!(bedrock::region_setting(&settings), "");
        settings.set(bedrock::PROFILE_KEY, serde_json::json!("  ")).unwrap();
        assert_eq!(bedrock::profile_setting(&settings), "default", "blank is the AWS CLI's default");
    }

    #[test]
    fn joining_a_base_url_never_produces_a_double_slash() {
        // `ai.compatibleBaseUrl` is typed by a human, and a `//` is a 404 on some
        // servers and fine on others — the worst kind of bug to ship.
        assert_eq!(join("http://x.test/v1", "/models"), "http://x.test/v1/models");
        assert_eq!(join("http://x.test/v1/", "/models"), "http://x.test/v1/models");
        assert_eq!(join("http://x.test/v1///", "/models"), "http://x.test/v1/models");
    }

    #[test]
    fn each_provider_id_builds_the_implementation_that_reports_it() {
        let (_dir, settings) = settings();

        for id in ProviderId::ALL {
            let built = build(
                *id,
                Arc::new(FakeTransport::new()),
                Arc::new(Secrets::new()),
                &settings,
            )
            .unwrap_or_else(|e| panic!("{id:?} failed to build: {e}"));

            // The id a provider reports must be the id it was asked for,
            // because that same string is the keychain account its key lives
            // under — a mismatch would look for the key in the wrong place.
            assert_eq!(built.id(), id.as_str(), "{id:?}");
        }
    }

    #[test]
    fn the_default_provider_is_built_from_settings() {
        let (_dir, settings) = settings();

        let provider = default_provider(
            Arc::new(FakeTransport::new()),
            Arc::new(Secrets::new()),
            &settings,
        )
        .unwrap();
        assert_eq!(provider.id(), anthropic::ID);

        settings
            .set(DEFAULT_PROVIDER_KEY, serde_json::json!("gemini"))
            .unwrap();
        let provider = default_provider(
            Arc::new(FakeTransport::new()),
            Arc::new(Secrets::new()),
            &settings,
        )
        .unwrap();
        assert_eq!(provider.id(), gemini::ID);
    }

    #[test]
    fn a_compatible_provider_with_an_empty_base_url_reports_a_config_error() {
        // The setting has a non-empty default, so this only happens if someone
        // cleared it — and a silent fallback would send prompts to whatever is
        // listening on the default port.
        let (_dir, settings) = settings();
        settings
            .set(COMPATIBLE_BASE_URL_KEY, serde_json::json!(""))
            .unwrap();

        let err = build(
            ProviderId::Compatible,
            Arc::new(FakeTransport::new()),
            Arc::new(Secrets::new()),
            &settings,
        )
        .err()
        .expect("an empty base URL must be rejected");

        assert!(matches!(err, AiError::Config(_)), "{err:?}");
    }

    #[test]
    fn the_shipped_compatible_base_url_is_a_local_endpoint() {
        // Spec §8.3 points this at a local Ollama by default, which is also the
        // configuration the `local` badge exists for.
        let (_dir, settings) = settings();
        let base = settings.get_str(COMPATIBLE_BASE_URL_KEY).unwrap();

        assert!(
            compatible::is_local_base_url(&base),
            "the shipped default should be local, got {base}"
        );
    }

    #[test]
    fn the_default_model_ships_blank_and_a_chosen_one_is_read_from_settings() {
        // Blank means "Dibs picks": the Ask surface chooses a recommended model from what
        // the provider itself lists (`resolveChoice` in `src/surfaces/ask/models.ts`) and
        // always sends that choice by name. The shipped `claude-opus-5` was a guess about
        // one provider's catalogue, wrong for the other three and for Anthropic's own
        // retirements.
        let (_dir, settings) = settings();
        assert_eq!(default_model(&settings), None);

        settings
            .set(DEFAULT_MODEL_KEY, serde_json::json!("gemini-flash-latest"))
            .unwrap();
        assert_eq!(default_model(&settings).as_deref(), Some("gemini-flash-latest"));

        // A blank field means "I have not chosen", not "use a model named
        // nothing" — which would be a confusing 404 from the provider.
        settings.set(DEFAULT_MODEL_KEY, serde_json::json!("   ")).unwrap();
        assert_eq!(default_model(&settings), None);
    }
}
