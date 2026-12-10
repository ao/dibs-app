//! The provider-agnostic vocabulary of the Ask surface: the trait every
//! provider implements, the types that cross the boundary, the error taxonomy,
//! and the two pure stream framers (`SseBuffer`, `JsonObjectScanner`) that the
//! four JSON-streaming providers are built from. Bedrock's binary framer is the
//! third, in `eventstream.rs`.
//!
//! Three decisions shape this file.
//!
//! **Keys are values with no `Display`.** `ApiKey` redacts itself in `Debug`
//! and `Display`, and the only way to reach the bytes is `expose()`. That turns
//! "never log a key" from a rule reviewers must remember into a property the
//! type system enforces: a `tracing::debug!("{spec:?}")` on a request holding a
//! key prints `<redacted>` whether or not the author thought about it.
//!
//! **HTTP is a seam, not a dependency.** Providers take an `Arc<dyn
//! HttpTransport>` rather than owning an HTTP client. Everything that makes a
//! provider a provider — how it shapes a request, how it frames a stream, how
//! it reports an error — is then reachable in a unit test with recorded
//! fixtures and no network, no key, and no keychain prompt. The socket itself
//! is one small adapter (see `ai::mod`'s header for its status).
//!
//! **Framing is a pure function over bytes.** A streaming parser is exactly the
//! kind of code that breaks on input no test thought to produce — a chunk
//! boundary mid-JSON, a `[DONE]` with no trailing newline, an error object
//! where a delta was expected. Keeping the framers pure means those cases are
//! three-line tests rather than an afternoon with a proxy.

use super::tools::{ToolCall, ToolChoice, ToolRound, ToolSpec};
use crate::secrets::Secrets;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::pin::Pin;
use thiserror::Error;
use tokio::sync::mpsc;

/// Anthropic's Messages API requires `max_tokens`, and every other provider
/// accepts a cap, so Dibs always sends one rather than leaving the ceiling to
/// whatever a provider defaults to — an unbounded answer in a 300ms-budget
/// panel is a worse failure than a truncated one.
pub const DEFAULT_MAX_TOKENS: u32 = 4096;

/// How much of a non-2xx body to keep when a provider answers with an error.
///
/// Error bodies are usually a few hundred bytes of JSON, but a misconfigured
/// `ai.compatibleBaseUrl` can point at something that streams HTML forever.
/// Capping the read means a wrong URL produces a message, not unbounded memory.
const MAX_ERROR_BODY_BYTES: usize = 8 * 1024;

/// How much of a JSON body to keep on the *success* path — the `models()` calls.
///
/// A separate constant because the two limits answer different questions, and
/// sharing one silently broke `models()`. 8 KiB is right for an error body, and
/// far too small for a model list: OpenAI's `/v1/models` exceeds it and Gemini's
/// `/v1beta/models` is tens of kilobytes, so both arrived truncated, failed to
/// parse, and surfaced as `AiError::Decode`. The ⌘M picker could never populate
/// for two of the four providers.
///
/// Still capped, for the same reason the error path is: `ai.compatibleBaseUrl`
/// is user-typed and may point at something that streams forever.
const MAX_JSON_BODY_BYTES: usize = 4 * 1024 * 1024;

/// How much of an unparseable error body to quote back to the user. Long enough
/// to recognise an HTML error page or a proxy banner, short enough not to fill
/// the panel.
const ERROR_SNIPPET_CHARS: usize = 200;

/// How much of a provider's own error message to show. Longer than a snippet, because these
/// are words meant for a person — OpenAI's context-length refusal is ~150 characters and names
/// both numbers — and still bounded, because an error body is a peer's bytes and up to
/// [`MAX_ERROR_BODY_BYTES`] of them would otherwise reach the panel.
const ERROR_MESSAGE_CHARS: usize = 500;

/// How long reading an error body may take, whatever its size.
///
/// The read deadline (`transport::READ_TIMEOUT`) bounds silence, not duration: a body that
/// trickles a byte every few seconds is never silent for long enough, and an error body of
/// [`MAX_ERROR_BODY_BYTES`] at that rate takes hours. Measured against a server doing exactly
/// that (`tests/chaos_network.rs`): the turn never ended, so the user waited on a spinner to
/// be told a request had failed. An error page is a few hundred bytes; five seconds is far
/// beyond what one takes on any connection that works, and what arrived by then is still
/// quoted. A busy status is retried once, so a turn spends at most twice this on error bodies.
const ERROR_BODY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);

/// [`ERROR_BODY_DEADLINE`] for a model list, which is a real answer of up to tens of
/// kilobytes and gets longer — still finite, for the same trickling server.
const JSON_BODY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(15);

/// The most answer text one turn may stream before Dibs stops reading.
///
/// [`MAX_FRAME_BYTES`] bounds one frame, and nothing bounded their sum: a local model caught
/// in a repetition loop, or an endpoint that ignores `max_tokens`, can stream well-formed
/// frames forever, and the answer grew in memory — Dibs's, and the panel's — until something
/// killed the process, clipboard capture with it (`tests/chaos_network.rs`). 4 MiB is about a
/// thousand times the largest answer Dibs asks for ([`DEFAULT_MAX_TOKENS`] tokens), so no
/// real answer comes near it, and what arrived is kept on screen.
pub(crate) const MAX_ANSWER_BYTES: usize = 4 * 1024 * 1024;

/// How many bytes either framer may hold while waiting for a delimiter.
///
/// Both framers buffer until they can see a boundary — a blank line for SSE, a
/// balanced closing brace for the JSON scanner — and a peer that never sends one
/// would otherwise make them grow until the process dies. That is not a
/// hypothetical: `ai.compatibleBaseUrl` is typed by a human and can point at
/// anything, and a hostile or broken endpoint answering `200` with an endless
/// stream of bytes containing no `\n\n` is the cheapest denial of service
/// available against this app.
///
/// 1 MiB is roughly sixteen times the largest frame any of the four providers
/// has been observed to send, so no legitimate stream comes near it, and it
/// bounds the damage at "one panel shows a decode error" rather than "the
/// clipboard manager was OOM-killed and stopped recording".
///
/// `pub(crate)` because the third framer, `eventstream::EventStreamDecoder`, holds the same line.
pub(crate) const MAX_FRAME_BYTES: usize = 1024 * 1024;

// ─── Keys ────────────────────────────────────────────────────────────────────

/// The redacting API-key wrapper, defined in `crate::secrets` beside the store
/// that hands it out and re-exported here so that `ai::provider::ApiKey` — the
/// name every provider already uses — keeps working.
///
/// It lives there rather than here on purpose: `Secrets::get` returns this type,
/// so "a keychain read cannot produce a bare `String`" is a property of the
/// store's signature rather than of each caller's discipline. See that module's
/// header for the full argument.
pub use crate::secrets::ApiKey;

impl ApiKey {
    /// Read `provider`'s key from the keychain at call time.
    ///
    /// In this module rather than beside the type (Rust allows an inherent
    /// `impl` anywhere in the defining crate) because the *error* is the AI
    /// layer's: `MissingKey` is the variant spec §10's inline key prompt keys
    /// off, and `secrets` has no business knowing about it.
    ///
    /// Deliberately fetched per call rather than cached in a provider struct: a
    /// key held in a struct would outlive the call that needed it, would show up
    /// in any future `#[derive(Debug)]` on that struct, and would go stale the
    /// moment the user rotated it in settings. Reading per call costs one
    /// keychain round-trip and removes all three problems.
    pub fn fetch(secrets: &Secrets, provider: &str) -> Result<Self> {
        secrets.get(provider).ok_or_else(|| AiError::MissingKey {
            provider: provider.to_owned(),
        })
    }
}

// ─── Errors ──────────────────────────────────────────────────────────────────

/// Why a provider call failed, kept as data rather than a string.
///
/// Spec §10 requires the provider's real status and message to survive to the
/// UI: a 401 needs "check your key", a 429 needs "wait", a 400 needs "shorten
/// the prompt". Collapsing those into one "AI failed" is the failure mode this
/// enum exists to prevent. `MissingKey` is its own variant for the same reason
/// — it is the one error with an inline remedy, so the UI must be able to
/// recognise it without string-matching a message.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum AiError {
    /// No key in the keychain for this provider. Spec §10: an inline prompt to
    /// add one, never a dead end.
    #[error("no API key stored for {provider}")]
    MissingKey { provider: String },

    /// The provider answered, and said no. `status` and `message` are its own,
    /// verbatim.
    #[error("{provider} returned {status}: {message}")]
    Provider {
        provider: String,
        status: u16,
        message: String,
    },

    /// The request never got an answer — DNS, TLS, connection refused, or a
    /// stream that died mid-body. Distinguished from `Provider` because a local
    /// Ollama that is not running is a completely different fix from a rejected
    /// key.
    #[error("could not reach {provider}: {message}")]
    Network { provider: String, message: String },

    /// The provider answered with something Dibs could not read. Surfaced
    /// rather than swallowed, because the alternative is a silent empty answer.
    #[error("{provider} sent a response Dibs could not read: {message}")]
    Decode { provider: String, message: String },

    /// Dibs's own configuration is wrong — an unknown provider id, an empty
    /// `ai.compatibleBaseUrl`, a key that could not be a header value. Separate
    /// from `Provider` because no amount of retrying fixes it.
    #[error("{0}")]
    Config(String),

    /// A provider that signs in with something other than a stored key could not: Amazon
    /// Bedrock's AWS profile is missing, its SSO session has ended, its `credential_process`
    /// failed. `message` says which and names the command that fixes it (`aws::explain_credentials`).
    ///
    /// Its own variant rather than `Config` or `MissingKey`: nothing in Dibs's settings is
    /// wrong, and "add an API key" is one remedy of several rather than *the* one.
    #[error("{message}")]
    Credentials { provider: String, message: String },

    /// The OS keychain refused a read or a write.
    ///
    /// Its own variant rather than folded into `Config`, because the two need
    /// opposite responses: a rejected key means "fix what you pasted", while a
    /// keychain failure means "macOS would not let us in" and the thing the user
    /// typed was fine. Collapsing them would send someone to re-copy a key that
    /// was never the problem.
    #[error("{message}")]
    Keychain { message: String },

    /// The user has not turned Ask AI on (`ai.enabled`), so no provider is built
    /// and nothing is sent. The message says where the switch is, because every
    /// surface that could have led here is hidden while it is off — reaching this
    /// at all means something is stale, and the person reading it needs the way
    /// out rather than a reason.
    #[error("Ask AI is turned off (ai.enabled). Turn it on in Settings → Ask.")]
    Disabled,

    /// A provider that runs on this Mac cannot answer here: Apple's on-device model with Apple
    /// Intelligence off, still downloading, on a Mac or a macOS that cannot run it — or a
    /// generation the framework stopped. `message` is the whole sentence, with its fix
    /// (`ai::apple::Reason::objection`, `ai::apple::Failure::sentence`).
    ///
    /// Its own variant: no key, endpoint or setting of Dibs's is wrong, and the remedy is often
    /// a switch in System Settings — or a wait.
    #[error("{message}")]
    Unavailable { provider: String, message: String },
}

impl AiError {
    /// The HTTP status, when there was one. This is what lets the UI branch on
    /// 401 versus 429 without parsing the message.
    pub fn status(&self) -> Option<u16> {
        match self {
            AiError::Provider { status, .. } => Some(*status),
            _ => None,
        }
    }

    /// Whether the remedy is "add a key", so the UI can render its inline
    /// key field instead of an error (spec §10).
    pub fn is_missing_key(&self) -> bool {
        matches!(self, AiError::MissingKey { .. })
    }

    /// Which provider failed, for a message that names it.
    pub fn provider(&self) -> Option<&str> {
        match self {
            AiError::MissingKey { provider }
            | AiError::Provider { provider, .. }
            | AiError::Network { provider, .. }
            | AiError::Decode { provider, .. }
            | AiError::Credentials { provider, .. }
            | AiError::Unavailable { provider, .. } => Some(provider),
            AiError::Config(_) | AiError::Keychain { .. } | AiError::Disabled => None,
        }
    }
}

pub type Result<T> = std::result::Result<T, AiError>;

// ─── Values crossing the boundary ────────────────────────────────────────────

/// Token counts, when the provider reports them.
///
/// Optional everywhere it appears because local models generally report
/// nothing, and a zero would read as "free" rather than "unknown".
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub input_tokens: u32,
    pub output_tokens: u32,
}

/// One model a provider offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    /// The id the provider expects in a request — what goes into
    /// `CompletionRequest::model`.
    pub id: String,
    /// What to show a human. Falls back to `id` when a provider offers nothing
    /// better.
    pub display_name: String,
    /// Which provider serves it, so a flattened picker across providers stays
    /// unambiguous.
    pub provider: String,
    /// True when inference happens on this machine.
    ///
    /// Carried on the model rather than inferred in the UI because spec §8.2
    /// wants locally-served models badged: "nothing leaves this machine" is a
    /// property worth seeing, and only the provider knows whether its endpoint
    /// is a loopback address.
    pub local: bool,
    /// Context window in tokens, when the provider publishes it.
    pub context_window: Option<u32>,
}

/// Who said a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
}

impl Role {
    /// Every variant, so a test can assert round-tripping is exhaustive and
    /// callers can enumerate roles without matching.
    pub const ALL: &'static [Role] = &[Role::System, Role::User, Role::Assistant];

    /// The value stored in `messages.role` and sent on the wire to OpenAI and
    /// Anthropic. Must agree with the serde representation, which
    /// `role_db_and_wire_representations_agree` asserts — a disagreement would
    /// make a conversation reload with the turns attributed to the wrong side.
    pub fn as_str(&self) -> &'static str {
        match self {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
        }
    }

    /// `None` for an unrecognised value rather than a default, because
    /// defaulting a bad row to `User` would silently rewrite history.
    pub fn from_str_opt(s: &str) -> Option<Role> {
        Role::ALL.iter().copied().find(|r| r.as_str() == s)
    }
}

/// One turn of a conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub role: Role,
    pub content: String,
}

impl Message {
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            content: content.into(),
        }
    }

    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: Role::System,
            content: content.into(),
        }
    }
}

/// Everything a provider needs to produce one answer.
///
/// Holds no key and no transport — only what the user asked. That is what makes
/// it safe to `Debug`-log a whole request while debugging a provider, and it is
/// asserted by `debug_on_a_request_cannot_leak_a_key`.
///
/// `messages` is the full thread, not just the latest turn: providers are
/// stateless, so a follow-up (spec §8.2's `↵`) means resending the
/// conversation. The caller decides how much history to include;
/// `ai.keepConversationHistory` decides only whether the turn is kept afterwards
/// (`ai::kept`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletionRequest {
    /// Which conversation this answer belongs to, so `ai:delta` events can be
    /// routed when more than one Ask window is streaming.
    pub conversation_id: String,
    pub model: String,
    pub messages: Vec<Message>,
    /// System prompt, kept out of `messages` because Anthropic and Gemini both
    /// take it as a separate top-level field and reject a system turn inside
    /// the message list.
    pub system: Option<String>,
    pub max_tokens: u32,
    /// `f64`, not `f32`, because this value's only destination is a JSON number.
    /// A `0.2f32` widened for serialisation becomes `0.20000000298023224` on the
    /// wire — harmless to most providers, but it turns up verbatim in error
    /// messages and request logs, and there is no precision argument for `f32`
    /// on a value the user typed as one decimal place.
    pub temperature: Option<f64>,
    /// `ai.thinkHarder`: let a model that thinks before answering take its own default
    /// time. Off unless the user turns it on, because thinking is not streamed: a Gemini
    /// Flash model left at its default thinks at medium or high, nothing reaches the
    /// panel until it has finished, and the user's report was "the responses are
    /// extremely slow". Off means "think briefly", which only Gemini reads today; see
    /// `gemini::thinking_ladder` for what that means per model generation.
    pub think_harder: bool,
    /// The system prompt for a stage that leaves the tools out (`provider::Stage::drops_tools`):
    /// the same prompt, without the tool list — a model told it can search the history, and then
    /// handed no tool to do it with, says it searched. `None` uses `system` either way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_without_tools: Option<String>,
    /// The tools the model may call this round (`ai::tools`). Empty for a plain question, and
    /// for a provider path that cannot take them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ToolSpec>,
    /// Whether the model may call one of `tools` this round, or must answer in words.
    #[serde(default)]
    pub tool_choice: ToolChoice,
    /// The tool rounds of this question so far, after `messages`: what the model asked for and
    /// what came back. Each provider puts them on its wire its own way.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_rounds: Vec<ToolRound>,
    /// A one-key verb's request (`service::TurnMode::Bare`): its instructions and the framed text,
    /// nothing of Ask's. Apple's provider fits it into the window its own way (`apple::budget::fit`):
    /// the answer is as long as the text, and a cut is made inside the text's markers, with no
    /// marker of its own for a rewrite to copy.
    #[serde(default)]
    pub bare: bool,
    /// Clip ids whose text is present without a `dibs://clip/` link. This is provenance for the
    /// provider-boundary privacy gate, never part of a provider's wire payload.
    #[serde(skip)]
    pub source_clips: Vec<String>,
    /// Vault passages that belong in this exact request. They carry identity and placement, not
    /// provider text, until `vault::ask::compose_for_provider` fresh-reads and authorises each one
    /// at the provider boundary. Provider serializers never see this structural metadata.
    #[serde(skip)]
    pub vault_segments: Vec<crate::vault::ask::ProviderSegment>,
    /// The gate's first result for this turn, shared only with the persistence sink.
    #[serde(skip)]
    pub vault_outcomes: crate::vault::ask::VaultOutcomeLedger,
    /// The dialogue before explicit vault text was composed. The clip gate scans this copy, so a
    /// `dibs://clip/` string inside a note remains note data rather than becoming a citation.
    #[serde(skip)]
    pub clip_gate_messages: Option<Vec<Message>>,
}

impl CompletionRequest {
    /// A request with Dibs's defaults filled in, so callers state only what
    /// they actually chose.
    pub fn new(
        conversation_id: impl Into<String>,
        model: impl Into<String>,
        messages: Vec<Message>,
    ) -> Self {
        Self {
            conversation_id: conversation_id.into(),
            model: model.into(),
            messages,
            system: None,
            max_tokens: DEFAULT_MAX_TOKENS,
            temperature: None,
            // The shipped default of `ai.thinkHarder`, so a caller that never reads the
            // setting gets the answer that starts sooner.
            think_harder: false,
            system_without_tools: None,
            tools: Vec::new(),
            tool_choice: ToolChoice::Auto,
            tool_rounds: Vec::new(),
            bare: false,
            source_clips: Vec::new(),
            vault_segments: Vec::new(),
            vault_outcomes: crate::vault::ask::VaultOutcomeLedger::default(),
            clip_gate_messages: None,
        }
    }

    /// Every clip whose bytes this exact outgoing payload contains or derives from.
    ///
    /// Links are parsed from all provider-visible text, including assistant answers and tool
    /// results. `source_clips` covers text whose internal link was deliberately stripped before
    /// sending, such as “Ask AI about this” and clip verbs.
    pub fn clip_references(&self) -> Vec<String> {
        let message_source = self.clip_gate_messages.as_ref().unwrap_or(&self.messages);
        let mut texts: Vec<String> = message_source.iter().map(|message| message.content.clone()).collect();
        // The system prompt documents the `dibs://clip/<id>` syntax with examples; those are
        // instructions, not clip payload. Any caller-supplied clip text is named in `source_clips`.
        for round in &self.tool_rounds {
            texts.push(round.text.clone());
            texts.extend(round.results.iter().map(|result| result.content.to_string()));
            if let Some(replay) = &round.replay {
                texts.push(replay.content.to_string());
            }
        }
        let mut clips = crate::sync::derived::cited_clips(texts.iter().map(String::as_str));
        // And 0.5.0's links, until the bridge goes: migration 13 never rewrites a clip's text, so a
        // 0.5.0 answer kept as a clip still cites the clips it quotes in the old scheme.
        clips.extend(crate::bridge_0_5_0::clips_cited_in_0_5_0_links(texts.iter().map(String::as_str)));
        clips.extend(self.source_clips.iter().filter(|id| !id.is_empty()).cloned());
        for round in &self.tool_rounds {
            for result in &round.results {
                clips.extend(result.source_clips.iter().filter(|id| !id.is_empty()).cloned());
            }
        }
        clips.sort();
        clips.dedup();
        clips
    }

    /// Whether this request carries tools or tool history — what decides that a provider must
    /// describe them on its wire.
    pub fn uses_tools(&self) -> bool {
        !self.tools.is_empty() || !self.tool_rounds.is_empty()
    }

    /// The system prompt, drawn from the explicit field or from a leading
    /// `Role::System` turn.
    ///
    /// Callers build message lists both ways — a saved prompt supplies a system
    /// string, a reloaded conversation has it as row zero — and three providers
    /// need it hoisted out of the list. Resolving that in one place keeps the
    /// three request builders from each inventing their own answer.
    pub fn effective_system(&self) -> Option<String> {
        self.system_from(self.system.as_deref())
    }

    /// [`Self::effective_system`] for a stage that sends the tools (`true`) or leaves them out:
    /// without them, [`Self::system_without_tools`] when there is one.
    pub fn effective_system_for(&self, with_tools: bool) -> Option<String> {
        match (&self.system_without_tools, with_tools) {
            (Some(plain), false) => self.system_from(Some(plain)),
            _ => self.effective_system(),
        }
    }

    fn system_from(&self, base: Option<&str>) -> Option<String> {
        let mut parts: Vec<&str> = Vec::new();
        if let Some(s) = base {
            parts.push(s);
        }
        parts.extend(
            self.messages
                .iter()
                .filter(|m| m.role == Role::System)
                .map(|m| m.content.as_str()),
        );

        if parts.is_empty() {
            None
        } else {
            Some(parts.join("\n\n"))
        }
    }

    /// The turns to send as a message list: everything except system turns,
    /// which `effective_system` has already claimed.
    pub fn dialogue(&self) -> impl Iterator<Item = &Message> {
        self.messages.iter().filter(|m| m.role != Role::System)
    }
}

/// One thing that happened while an answer streamed.
///
/// Diverges from the sketch in spec §5.5, which has `Error(String)`: the frozen
/// `AiErrorPayload` in `ipc::events` already carries `status: Option<u16>`
/// alongside the message, and spec §10 requires that status to reach the UI. An
/// `Error` variant that dropped it would make the payload unfillable.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    /// A fragment of the answer, to append to what the user is already reading.
    Delta(String),
    /// The answer is complete. Terminal.
    Done { usage: Option<Usage> },
    /// The answer failed. Terminal. Carries the provider's own words, because
    /// spec §10 says never swallow.
    Error {
        message: String,
        status: Option<u16>,
    },
    /// The turn is alive and has no text to show: the provider sent something that is not answer
    /// text — a reasoning model's thinking (`delta.reasoning_content`, `delta.reasoning`), a
    /// keep-alive — or the ask is being sent again (a busy retry, a Gemini step down). At most
    /// one per [`HEARTBEAT_EVERY`], and none while text is arriving.
    ///
    /// The panel gives up on a turn that hears nothing for three minutes (`useAsk.ts`,
    /// `STALLED_AFTER_MS`) and only text re-armed it, so a model that thought for longer — LM
    /// Studio, Ollama, DeepSeek and OpenRouter all stream the thinking as frames of their own —
    /// had a live answer cancelled under it.
    Alive,
    /// The model asked for a tool (`ai::tools`), its arguments complete. Not terminal: the
    /// provider's own end follows, and `AiService::run` decides whether to go round again.
    /// Never reaches the panel as text.
    ToolCall(ToolCall),
    /// The assistant turn's content blocks as the provider must be sent them back, verbatim —
    /// thinking and its signatures included (`tools::Replay`). Sent before the turn's end by a
    /// provider whose tool rounds need it; kept by `AiService::converse`, never shown.
    Replay(serde_json::Value),
    /// A card for the panel about how the question was sent — Apple's provider saying what it cut
    /// when the model asked for less (`apple::fit_card`). `AiService::converse` hands it on as a
    /// tool card; never text, never an ending.
    Card(super::tools::ToolCard),
}

/// What an answer the provider stopped at its output cap ends with: never `Done`, which `ai::
/// answered` would record as finished for ↵ to paste — half a rewrite over the text it was made
/// from. `wrote`: some of the answer is on screen, and stays.
///
/// Read by each parser from the provider's own word for it: Anthropic's and Bedrock's
/// `max_tokens` (and `model_context_window_exceeded`), OpenAI's `finish_reason: "length"` — which
/// every OpenAI-compatible server sends too — and Gemini's `MAX_TOKENS`.
pub(crate) fn cut_short(wrote: bool) -> StreamEvent {
    StreamEvent::Error { message: if wrote { CUT_SHORT } else { CUT_BEFORE_ANY_ANSWER }.to_owned(), status: None }
}

/// [`cut_short`]'s sentence when some of the answer arrived.
pub const CUT_SHORT: &str =
    "The model reached the most it may write at once, so this answer is cut short. Copy what is here, or ask for \
     less to get the rest.";

/// [`cut_short`]'s sentence when none did — a model that thinks before it answers can spend all of it thinking.
pub const CUT_BEFORE_ANY_ANSWER: &str =
    "The model reached the most it may write before it wrote any answer — a model that thinks first can spend all \
     of it thinking. Try again, or choose another model in Settings › Ask.";

/// The most often [`StreamEvent::Alive`] goes out: a second, far inside the panel's three
/// minutes, and far fewer events than the frames a thinking model streams.
pub(crate) const HEARTBEAT_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

impl StreamEvent {
    /// Whether this event ends the stream. Both the streaming driver and the UI
    /// need this rule, so it lives with the type rather than being re-derived
    /// by matching in two places.
    pub fn is_terminal(&self) -> bool {
        matches!(self, StreamEvent::Done { .. } | StreamEvent::Error { .. })
    }
}

/// What every AI provider does, and all the Ask surface knows about any of them.
///
/// `id` returns `&'static str` rather than spec §5.5's `&str` so the id can be
/// copied into an event payload or an error without borrowing the provider or
/// allocating — provider ids are compile-time constants in every
/// implementation.
#[async_trait]
pub trait AiProvider: Send + Sync {
    /// Stable id, matching the `ai.defaultProvider` setting's variants and the
    /// keychain account name the provider's key is stored under. One string for
    /// all three uses means a settings value, a keychain entry, and a provider
    /// can never drift apart.
    fn id(&self) -> &'static str;

    /// The models this provider currently offers.
    ///
    /// Asked over the network rather than hardcoded: a shipped model list is
    /// stale the day a provider renames something, and for the OpenAI-compatible
    /// provider the list is whatever the user has pulled locally, which Dibs
    /// cannot know. The `⌘M` picker is expected to cache the result — spec
    /// §8.1's 300ms budget is about showing the panel, not about listing models.
    async fn models(&self) -> Result<Vec<ModelInfo>>;

    /// Stream one answer, sending each event to `tx` as it arrives.
    ///
    /// Returning `Ok(())` after the receiver is dropped is the cancel path:
    /// spec §8.2's `Esc` drops the receiver, which ends this call and drops the
    /// response body, which aborts the HTTP request. A user-initiated cancel is
    /// not an error and must not surface as one.
    async fn complete_ai_request(&self, req: CompletionRequest, tx: mpsc::Sender<StreamEvent>) -> Result<()>;

    /// Whether the model itself may call tools (`ai::tools`). True for every hosted provider.
    /// False for Apple's on-device model, whose 4,096-token window is not one to put in charge of
    /// what is looked up: `AiService` runs the calculators and look-ups before sending instead,
    /// and shows them as cards (`service::AiService::presend`).
    fn calls_tools(&self) -> bool {
        true
    }
}

// ─── The HTTP seam ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Post,
}

impl HttpMethod {
    pub fn as_str(&self) -> &'static str {
        match self {
            HttpMethod::Get => "GET",
            HttpMethod::Post => "POST",
        }
    }
}

/// A header value that knows whether it is a secret.
///
/// This is what makes `HttpRequestSpec`'s `Debug` safe to log: an
/// `Authorization` or `x-api-key` value is a `Secret` and prints `<redacted>`,
/// while `content-type` prints normally and stays useful for debugging.
#[derive(Clone)]
pub enum HeaderValue {
    Plain(String),
    Secret(ApiKey),
}

impl HeaderValue {
    /// The bytes to actually put on the wire.
    pub fn expose(&self) -> &str {
        match self {
            HeaderValue::Plain(v) => v,
            HeaderValue::Secret(k) => k.expose(),
        }
    }

    /// Whether this value must never be rendered. The HTTP adapter uses it to
    /// mark the header sensitive with its client, where that is supported.
    pub fn is_secret(&self) -> bool {
        matches!(self, HeaderValue::Secret(_))
    }
}

impl fmt::Debug for HeaderValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HeaderValue::Plain(v) => write!(f, "{v:?}"),
            HeaderValue::Secret(_) => f.write_str("<redacted>"),
        }
    }
}

/// A request, fully built, not yet sent.
///
/// Splitting "decide what to send" from "send it" is what makes every provider's
/// wire format assertable in a unit test: the builders are pure functions
/// returning this, and the tests read the struct instead of a captured socket.
#[derive(Clone)]
pub struct HttpRequestSpec {
    pub method: HttpMethod,
    pub url: String,
    pub headers: Vec<(String, HeaderValue)>,
    pub body: Option<Vec<u8>>,
}

impl HttpRequestSpec {
    /// Look a header up case-insensitively, since HTTP header names are.
    pub fn header(&self, name: &str) -> Option<&HeaderValue> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v)
    }

    /// The body as text. For tests and for the JSON providers, whose bodies are
    /// always UTF-8.
    pub fn body_str(&self) -> String {
        self.body
            .as_deref()
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_default()
    }
}

/// A URL with anywhere a credential can hide removed: the userinfo component
/// and the query string. Scheme, host, port and path survive, which is what a
/// URL is actually logged for.
///
/// Both halves matter, and neither is hypothetical. `ai.compatibleBaseUrl` is a
/// free-text setting aimed at exactly the audience — corporate gateways, local
/// proxies — that gets handed URLs shaped like
/// `https://svc:sk-live-abc@gateway.corp/v1` or `…/v1?api-key=…`. Redacting the
/// `authorization` header while printing the URL verbatim protects the key the
/// user put in the right place and leaks the one they did not.
///
/// Read by `url`, the parser reqwest sends the request with, so what is left out is exactly
/// what the request carries as userinfo and as a query. The hand-written split this replaced
/// disagreed with it, and leaked: `https:////svc:key@gateway/v1` was an empty host and a path to
/// that split, and printed whole — while reqwest reads userinfo there and sends it as the
/// request's credentials. Found by the `url_safety` fuzz target, which holds this to `url`.
///
/// Must never panic, and must degrade to "print less" rather than "print the original":
/// `Url::parse` does not panic, and a URL it cannot read — which reqwest cannot send either —
/// or one with no host prints as `<unparseable url>`.
pub(crate) fn redacted_url(url: &str) -> String {
    let unparseable = || "<unparseable url>".to_owned();
    let Ok(parsed) = url::Url::parse(url) else {
        return unparseable();
    };
    let Some(host) = parsed.host_str() else {
        return unparseable();
    };
    let mut out = format!("{}://", parsed.scheme());
    if !parsed.username().is_empty() || parsed.password().is_some() {
        out.push_str("<redacted>@");
    }
    out.push_str(host);
    if let Some(port) = parsed.port() {
        out.push_str(&format!(":{port}"));
    }
    out.push_str(parsed.path());
    // The fragment is never sent to a server, and is dropped rather than reasoned about.
    if parsed.query().is_some() {
        out.push_str("?<redacted>");
    }
    out
}

impl fmt::Debug for HttpRequestSpec {
    /// Hand-written for three reasons. Secret header values must render as
    /// `<redacted>` — that is the whole point of `HeaderValue`. The body is
    /// summarised by length rather than dumped: it holds the user's prompt and
    /// any attached clip, and spilling that into a log would undercut the
    /// concealed-type work in spec §7.1 as surely as leaking a key would. And
    /// the URL goes through `redacted_url`, because a URL is the single
    /// most-logged string in any HTTP stack and this one can contain userinfo or
    /// a key in the query.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpRequestSpec")
            .field("method", &self.method)
            .field("url", &format_args!("{}", redacted_url(&self.url)))
            .field("headers", &self.headers)
            .field(
                "body",
                &format_args!("<{} bytes>", self.body.as_ref().map_or(0, Vec::len)),
            )
            .finish()
    }
}

/// A response body, as it arrives.
///
/// Chunk errors are `String` rather than `AiError` so the transport stays
/// ignorant of which provider it is talking to — the caller, which knows, wraps
/// them.
pub type ByteStream =
    Pin<Box<dyn futures_util::Stream<Item = std::result::Result<Vec<u8>, String>> + Send>>;

pub struct HttpResponse {
    pub status: u16,
    /// The response headers, name and value, as text; a value that is not text is left out.
    ///
    /// The providers read none of them. `aws::ThroughTransport` hands them on to the AWS SDK,
    /// which needs two: `x-amzn-errortype`, without which an SSO portal's 401 is an unnamed
    /// error rather than the expired session `aws::explain_credentials` answers with
    /// `aws sso login`, and `Date`, which it corrects a skewed clock by.
    pub headers: Vec<(String, String)>,
    pub body: ByteStream,
}

impl fmt::Debug for HttpResponse {
    /// Hand-written because `body` is a trait object, so there is no derive to
    /// reach for — and because there should not be. The stream is unread by
    /// contract (see `HttpTransport::send_http_request`), so a `Debug` that described its
    /// contents would have to consume the thing it was describing, and what it
    /// printed would be model output framed for nobody: the user's answer, on
    /// its way to a log.
    ///
    /// Status is enough. `expect_err` in the transport tests needs this bound,
    /// and what it wants to tell you is which response arrived when none should
    /// have.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpResponse")
            .field("status", &self.status)
            .field("body", &format_args!("<unread stream>"))
            .finish()
    }
}

/// The one thing the AI layer needs from the network.
///
/// Narrow on purpose: a trait this small has an obvious fake, which is what
/// lets every provider be tested end-to-end — request built, response
/// framed, events emitted — with recorded fixtures and no socket.
#[async_trait]
pub trait HttpTransport: Send + Sync {
    /// Send `req` and return the status plus an unread body. Returning before
    /// the body is consumed is required, not incidental: streaming is the whole
    /// feature, and a transport that buffered would add the answer's full
    /// generation time to the first visible token.
    async fn send_http_request(&self, req: HttpRequestSpec) -> std::result::Result<HttpResponse, String>;
}

// ─── Framing: pure functions over bytes ──────────────────────────────────────

/// One parsed Server-Sent Events frame.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SseFrame {
    /// The `event:` field. Anthropic dispatches on this; OpenAI omits it
    /// entirely and puts the type inside `data`.
    pub event: Option<String>,
    /// The `data:` field, with multiple `data:` lines joined by newlines per
    /// the SSE specification.
    pub data: String,
}

/// Reassembles SSE frames from arbitrarily-chopped byte chunks.
///
/// The chunk boundaries a provider produces have nothing to do with the frame
/// boundaries it means: a single `data: {...}` line routinely arrives split
/// across two reads, and a naive "parse each chunk" implementation drops
/// exactly the tokens that were unlucky. Buffering until a blank line is what
/// makes that class of bug impossible rather than rare.
#[derive(Debug, Default)]
pub struct SseBuffer {
    buf: Vec<u8>,
    /// How much of `buf` is known to hold no frame boundary, so the next read is searched from
    /// there rather than from the start.
    ///
    /// Without it every `push` searched the whole unframed tail again, so a frame that arrived in
    /// many small reads cost the square of its length: a megabyte without a blank line, a byte per
    /// read, is half a trillion comparisons before the ceiling ends it — minutes of CPU on a
    /// stream a slow proxy, or a hostile `compatible` endpoint, can drip. Found reading the framer
    /// to write the `ai_stream` fuzz target; `a_frame_arriving_in_small_reads_is_searched_once_not_once_per_read`
    /// measures it.
    searched: usize,
    /// The last byte read was a carriage return, so a line feed that begins the next read is the
    /// second half of its CRLF rather than a line break of its own.
    after_cr: bool,
    /// Set once the unframed tail passed `MAX_FRAME_BYTES`. Terminal: a framer
    /// that has thrown bytes away cannot resynchronise, so continuing would
    /// produce a frame stitched from two halves of different events.
    overflowed: bool,
}

impl SseBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed bytes; get back every frame they completed.
    ///
    /// A carriage return is a line break, and a line feed straight after one is the same break:
    /// the SSE specification makes CR, LF and CRLF all one line ending, and the JSON payloads
    /// inside `data:` escape a real carriage return as the two characters `\` `r`, so a CR in
    /// the stream is never data. One bool, carried between reads, is the whole of the state, so
    /// a CRLF split across two chunks is still one break.
    ///
    /// This used to drop every `\r` instead, and said that normalised "CRLF, LF and lone-CR
    /// framing in one pass". It normalised the first two: a stream framed with lone CRs lost its
    /// line breaks altogether, so `data: a\r\rdata: b\r\r` was no frame until the body ended
    /// and then one line, `data: adata: b`. The property that CR framing reads as LF framing
    /// (`ai_stream`'s, and `mod properties`') now pins it.
    ///
    /// Bounded: a peer that streams forever without a blank line trips
    /// `MAX_FRAME_BYTES`, after which this returns nothing and
    /// [`Self::overflow_message`] explains why. Every frame that *did* complete
    /// before the ceiling was reached is still returned, so a stream that goes
    /// wrong late keeps the text the user has already read.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<SseFrame> {
        if self.overflowed {
            return Vec::new();
        }
        for &byte in chunk {
            match byte {
                b'\r' => {
                    self.buf.push(b'\n');
                    self.after_cr = true;
                }
                b'\n' if self.after_cr => self.after_cr = false,
                other => {
                    self.buf.push(other);
                    self.after_cr = false;
                }
            }
        }

        let mut frames = Vec::new();
        // A frame ends at a blank line, i.e. two consecutive newlines. The search starts one byte
        // before where the last one stopped, because the first of the two may be that byte.
        while let Some(at) = find(&self.buf[self.searched.saturating_sub(1)..], b"\n\n") {
            let end = self.searched.saturating_sub(1) + at;
            let block = self.buf.drain(..end + 2).collect::<Vec<u8>>();
            self.searched = 0;
            let text = String::from_utf8_lossy(&block[..end]);
            if let Some(frame) = parse_sse_block(&text) {
                frames.push(frame);
            }
        }
        self.searched = self.buf.len();

        // Checked after draining, so the ceiling applies to one unterminated
        // frame rather than to the whole answer: a long conversation streams far
        // more than a megabyte in total, and capping the total would kill
        // healthy streams.
        if self.buf.len() > MAX_FRAME_BYTES {
            self.overflowed = true;
            // Released immediately. Holding a megabyte of a stream nobody will
            // read is the memory this ceiling exists to reclaim.
            self.buf = Vec::new();
            self.searched = 0;
        }
        frames
    }

    /// Flush a trailing frame that never got its blank line.
    ///
    /// Providers do terminate the last frame properly, but a connection cut
    /// after the final `data:` line would otherwise discard a complete,
    /// already-generated event. Recovering it is free; discarding it loses the
    /// end of the user's answer.
    pub fn finish(&mut self) -> Vec<SseFrame> {
        if self.overflowed || self.buf.is_empty() {
            return Vec::new();
        }
        let text = String::from_utf8_lossy(&self.buf).into_owned();
        self.buf.clear();
        self.searched = 0;
        self.after_cr = false;
        parse_sse_block(&text).into_iter().collect()
    }

    /// Why this buffer stopped framing, if it did.
    ///
    /// A `String` rather than a bool because it becomes the `AiError::Decode`
    /// message the user reads, and "the response could not be read" without the
    /// reason is the swallowed error spec §10 forbids.
    pub fn overflow_message(&self) -> Option<String> {
        self.overflowed.then(|| {
            format!(
                "the response streamed more than {MAX_FRAME_BYTES} bytes with no \
                 event boundary, so it is not a Server-Sent Events stream Dibs \
                 can read"
            )
        })
    }
}

/// Parse one frame's worth of lines. `None` when the block carries nothing —
/// a comment-only keep-alive, or trailing whitespace.
fn parse_sse_block(block: &str) -> Option<SseFrame> {
    let mut event = None;
    let mut data = String::new();
    let mut has_data = false;

    for line in block.split('\n') {
        // Blank lines are frame separators, and a line starting with ':' is a
        // comment — providers use those as keep-alives.
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        let (field, value) = match line.split_once(':') {
            // One optional space after the colon is part of the framing, not
            // the value.
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line, ""),
        };
        match field {
            "event" => event = Some(value.to_owned()),
            "data" => {
                if has_data {
                    data.push('\n');
                }
                data.push_str(value);
                has_data = true;
            }
            // `id:` and `retry:` are SSE fields Dibs has no use for; anything
            // else is a provider extension. Ignoring both keeps a new field
            // from breaking a stream.
            _ => {}
        }
    }

    if !has_data && event.is_none() {
        None
    } else {
        Some(SseFrame { event, data })
    }
}

/// Index of `needle` in `haystack`.
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Pulls complete top-level JSON objects out of a byte stream.
///
/// Gemini's `streamGenerateContent` does not speak SSE: it streams a JSON array,
/// so the wire carries `[`, then an object, then `,`, then an object, and
/// finally `]` — with chunk boundaries anywhere, including inside a string.
/// Brace-counting with string and escape awareness is what turns that into a
/// sequence of parseable objects; counting braces without tracking strings
/// breaks on the first `}` inside a quoted answer, which is to say almost
/// immediately when the model is asked about code.
#[derive(Debug, Default)]
pub struct JsonObjectScanner {
    buf: Vec<u8>,
    scanned: usize,
    depth: usize,
    in_string: bool,
    escaped: bool,
    object_start: Option<usize>,
    /// Set once a single unterminated object passed `MAX_FRAME_BYTES`. Terminal
    /// for the same reason as `SseBuffer`'s: the discarded bytes cannot be
    /// recovered, so brace-depth state is now meaningless.
    overflowed: bool,
}

impl JsonObjectScanner {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed bytes; get back the text of every top-level object they completed.
    ///
    /// Bounded: the buffer is released between objects, but an object that never
    /// closes — an unterminated string, a missing brace, a peer streaming
    /// garbage — keeps `depth > 0` forever and would otherwise retain every byte
    /// that followed. Past `MAX_FRAME_BYTES` the scanner gives up and
    /// [`Self::overflow_message`] says so.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        if self.overflowed {
            return Vec::new();
        }
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();

        while self.scanned < self.buf.len() {
            let byte = self.buf[self.scanned];
            self.scanned += 1;

            if self.in_string {
                if self.escaped {
                    self.escaped = false;
                } else if byte == b'\\' {
                    self.escaped = true;
                } else if byte == b'"' {
                    self.in_string = false;
                }
                continue;
            }

            match byte {
                b'"' => self.in_string = true,
                b'{' => {
                    if self.depth == 0 {
                        self.object_start = Some(self.scanned - 1);
                    }
                    self.depth += 1;
                }
                b'}' => {
                    // saturating rather than panicking: a malformed stream with
                    // an unmatched '}' must degrade, not take the app down.
                    self.depth = self.depth.saturating_sub(1);
                    if self.depth == 0 {
                        if let Some(start) = self.object_start.take() {
                            out.push(
                                String::from_utf8_lossy(&self.buf[start..self.scanned])
                                    .into_owned(),
                            );
                        }
                    }
                }
                // The array's own brackets, commas and whitespace are framing,
                // not content.
                _ => {}
            }
        }

        // Outside any object nothing scanned can still be needed, so the buffer
        // is released. Without this a long answer would retain every chunk of
        // itself for the life of the stream.
        if self.depth == 0 && !self.in_string {
            self.buf.clear();
            self.scanned = 0;
        } else if self.buf.len() > MAX_FRAME_BYTES {
            // Mid-object and over the ceiling: the branch above can never fire
            // for this input, which is exactly why the ceiling is needed here
            // rather than at the top of the function.
            self.overflowed = true;
            self.buf = Vec::new();
            self.scanned = 0;
            self.depth = 0;
            self.in_string = false;
            self.escaped = false;
            self.object_start = None;
        }
        out
    }

    /// Whether the stream ended mid-object, i.e. the response was truncated.
    /// Callers turn this into an error event rather than a silent short answer.
    ///
    /// False after an overflow: the state it reads was reset, and
    /// [`Self::overflow_message`] is the more specific reason to report.
    pub fn has_incomplete_object(&self) -> bool {
        self.depth > 0 || self.object_start.is_some()
    }

    /// Why this scanner stopped, if it did. See `SseBuffer::overflow_message`.
    pub fn overflow_message(&self) -> Option<String> {
        self.overflowed.then(|| {
            format!(
                "a single JSON object in the response grew past {MAX_FRAME_BYTES} \
                 bytes without closing, so the stream could not be read"
            )
        })
    }
}

/// Turns raw bytes into `StreamEvent`s for one provider's framing.
///
/// A trait rather than a closure because every implementation is stateful:
/// usage accumulates across frames, and the buffered tail of a partial chunk
/// has to live somewhere between calls.
pub trait ChunkParser: Send {
    /// Events completed by these bytes.
    fn push(&mut self, chunk: &[u8]) -> Vec<StreamEvent>;

    /// Events implied by the body ending. Flushes buffered framing and is a
    /// parser's chance to report truncation.
    fn finish(&mut self) -> Vec<StreamEvent>;

    /// A framing failure this parser cannot continue past, if one has happened.
    ///
    /// Separate from returning a `StreamEvent::Error` because the two say
    /// different things to different readers: the event puts a message in front
    /// of the user beside whatever text already arrived, while this makes
    /// `stream_completion` return `AiError::Decode` so the *caller* knows the
    /// turn is dead and must not be persisted as a complete answer. A parser
    /// that can always resynchronise — the test doubles, and any future
    /// line-oriented format — inherits the default and reports nothing.
    fn decode_failure(&self) -> Option<String> {
        None
    }
}

/// Pull `error.message` out of a provider error body.
///
/// Anthropic, OpenAI and Gemini all nest the human-readable reason at
/// `error.message`; Ollama uses a bare `{"error": "..."}`. Trying all shapes in
/// one place means every provider gets the real message with no per-provider
/// error-parsing code, which is what spec §10's "surface the real status and
/// message" requires.
pub fn extract_error_message(body: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;

    if let Some(m) = value.pointer("/error/message").and_then(|m| m.as_str()) {
        return Some(m.to_owned());
    }
    // Ollama and several compatible servers.
    if let Some(m) = value.get("error").and_then(|e| e.as_str()) {
        return Some(m.to_owned());
    }
    if let Some(m) = value.get("message").and_then(|m| m.as_str()) {
        return Some(m.to_owned());
    }
    None
}

/// A short, human-readable stand-in when an error body is not the JSON the
/// provider's own documentation promises — typically an HTML page from a proxy
/// or a load balancer. Quoting it beats reporting nothing, because it is the
/// only clue that the request never reached the provider at all.
///
/// A body that is not text at all — a compressed page a proxy sent without saying so, or
/// garbage — is described by its size instead: quoted, it put a line of replacement
/// characters and terminal escapes in the panel (`tests/chaos_network.rs`).
pub fn body_snippet(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return "the provider sent an empty error body".to_owned();
    }
    let total = trimmed.chars().count();
    let unreadable = trimmed
        .chars()
        .filter(|c| *c == char::REPLACEMENT_CHARACTER || (c.is_control() && !c.is_whitespace()))
        .count();
    if unreadable * 10 > total {
        return format!("the provider sent an error body that is not text ({} bytes read)", body.len());
    }
    readable(trimmed, ERROR_SNIPPET_CHARS)
}

/// A peer's words, fit for the panel: control characters out — an error body is bytes from
/// the network, and ESC or BEL would otherwise reach the screen as they are — each run of
/// whitespace as one space, and at most `max` characters, the cut marked with `…`.
pub fn readable(text: &str, max: usize) -> String {
    let mut out = String::new();
    let mut count = 0;
    let mut gap = false;
    for c in text.trim().chars() {
        if c.is_whitespace() || c.is_control() {
            gap = !out.is_empty();
            continue;
        }
        if count == max {
            out.push('…');
            return out;
        }
        if gap {
            out.push(' ');
            count += 1;
            gap = false;
            if count == max {
                out.push('…');
                return out;
            }
        }
        out.push(c);
        count += 1;
    }
    out
}

/// A provider's error body as one sentence for the panel: its own message when it sent one,
/// else a snippet of what it sent.
pub fn error_message(body: &[u8]) -> String {
    extract_error_message(body)
        .map(|message| readable(&message, ERROR_MESSAGE_CHARS))
        .filter(|message| !message.is_empty())
        .unwrap_or_else(|| body_snippet(body))
}

/// Read a body to the end, capped at `max_bytes`.
///
/// The cap is a parameter rather than a constant because the two callers want
/// different answers: an error body wants to be small enough to quote back, a
/// model list wants to arrive intact. Sharing one limit is what broke
/// `models()` — see `MAX_JSON_BODY_BYTES`.
///
/// And by time: whatever had arrived by `within` is the body.
pub(crate) async fn collect_body(
    body: &mut ByteStream,
    max_bytes: usize,
    within: std::time::Duration,
) -> Vec<u8> {
    use futures_util::StreamExt;

    let deadline = tokio::time::Instant::now() + within;
    let mut out = Vec::new();
    loop {
        let chunk = match tokio::time::timeout_at(deadline, body.next()).await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => break,
            Err(_) => {
                tracing::debug!(bytes = out.len(), "stopped reading a body that was still arriving");
                break;
            }
        };
        match chunk {
            Ok(bytes) => out.extend_from_slice(&bytes),
            // A truncated error body is still worth reporting; there is nothing
            // better to do with the read failure than use what arrived.
            Err(_) => break,
        }
        if out.len() >= max_bytes {
            break;
        }
    }
    out
}

/// Send a request whose whole body is one JSON document, and return it parsed.
/// The `models()` path for every provider.
pub(crate) async fn fetch_json(
    provider: &str,
    transport: &dyn HttpTransport,
    spec: HttpRequestSpec,
) -> Result<serde_json::Value> {
    tracing::debug!(provider, url = %redacted_url(&spec.url), "listing models");

    let mut resp = transport
        .send_http_request(spec)
        .await
        .map_err(|message| AiError::Network {
            provider: provider.to_owned(),
            message,
        })?;

    let body = collect_body(&mut resp.body, MAX_JSON_BODY_BYTES, JSON_BODY_DEADLINE).await;

    if !is_success(resp.status) {
        return Err(AiError::Provider {
            provider: provider.to_owned(),
            status: resp.status,
            message: error_message(&body),
        });
    }

    serde_json::from_slice(&body).map_err(|e| AiError::Decode {
        provider: provider.to_owned(),
        message: e.to_string(),
    })
}

/// Whether an HTTP status means "here is your answer".
pub fn is_success(status: u16) -> bool {
    (200..300).contains(&status)
}

/// Whether sending the identical request again could plausibly succeed.
///
/// Observed, not theorised: Gemini answered `503` twice in one session for a model
/// that had worked minutes earlier —
/// `provider rejected request provider="gemini" status=503`. Google's own answer to
/// that status is "the model is overloaded, try again later", so the request was
/// fine and the user had nothing to fix. Reporting it as a failure makes Dibs look
/// broken for something a second attempt fixes.
///
/// `429` is included because every provider here uses it for rate limiting, which is
/// the same shape of problem. `4xx` otherwise is **not** retried: a 401 needs a new
/// key and a 404 needs a different model, and repeating either only doubles the
/// latency before the user reads the message that would have helped.
pub fn is_retryable(status: u16) -> bool {
    matches!(status, 429 | 500 | 502 | 503 | 504)
}

/// How long to wait before the one retry.
///
/// Short enough that a user who has just pressed ↵ reads it as the request being
/// slow rather than as the app having stalled, and long enough to be past the
/// instantaneous spike that produces most 503s.
const RETRY_AFTER: std::time::Duration = std::time::Duration::from_millis(600);

/// One request of an ask that can be put more than one way, and what it asks for.
///
/// Exists for Gemini's `thinkingConfig` (`gemini::thinking_ladder`). Dibs asks a model
/// to think briefly so that its answer starts sooner, and the way to say "briefly" changed
/// across model generations; a model that does not take the one it was sent answers 400,
/// a refusal of the setting rather than of the user's question. So such an ask carries its
/// stages, most wanted first, and a 400 sends the next one. Every stage but the last asks
/// for something, and the last is the request Dibs sent before any of this — so a step
/// down can only ever end where every ask used to be.
pub(crate) struct Stage {
    /// What this stage's request asks for, for the log: `thinkingLevel LOW`.
    pub name: &'static str,
    pub spec: HttpRequestSpec,
    /// This stage leaves the request's tools out — for a model that refuses tools. It is
    /// stepped to only when a refusal says tools are what was refused ([`tools_unsupported`]),
    /// and a refusal of anything else never lands on it.
    pub drops_tools: bool,
}

/// Whether a refusal says the request's tools are what was refused — a model or a server that
/// does not do tool calls — rather than anything else about the request.
///
/// Read from the provider's own words, because there is no status for it: Ollama answers
/// "… does not support tools", Bedrock "This model doesn't support tool use.", Gemini "Function
/// calling is not enabled for models/gemma-…", OpenAI "Unrecognized request argument supplied:
/// tools", llama.cpp "tools param requires --jinja flag". Only these move an ask to a stage
/// without its tools: a 400 about the context length, a schema or anything else is reported
/// as it is, and does not quietly cost the user their look-ups.
pub(crate) fn tools_unsupported(message: &str) -> bool {
    let message = message.to_lowercase();
    let about_tools = message.contains("tool") || message.contains("function call");
    let refused = [
        "not support",
        "n't support",
        "not supported",
        "unsupported",
        "not enabled",
        "not available",
        "unrecognized request argument",
        "requires --",
    ]
    .iter()
    .any(|words| message.contains(words));
    about_tools && refused
}

/// The stage each provider and model last had accepted, in this process.
///
/// Where that model's next ask starts: a model that refused a stage once refuses it every
/// time, and paying a rejected round trip on every question would hand back the latency
/// the setting exists to save. Only a success is recorded — a stage is remembered because
/// the provider answered it, never because the one above it failed — so a 400 that every
/// stage gets, such as a bad key, leaves nothing behind. For the life of the process
/// rather than on disk: a provider can start accepting a stage on any day, and the next
/// launch is a cheap time to find out.
static ACCEPTED: std::sync::Mutex<std::collections::BTreeMap<(&'static str, String), &'static str>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

fn accepted_before(provider: &'static str, model: &str) -> Option<&'static str> {
    ACCEPTED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&(provider, model.to_owned()))
        .copied()
}

fn remember_accepted(provider: &'static str, model: &str, stage: &'static str) {
    ACCEPTED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert((provider, model.to_owned()), stage);
}

/// One ask of one provider, and the `info` line it ends in — however it ends.
///
/// Written for the report "the responses are extremely slow", and shaped to say where the
/// time went. Every time is measured from [`Ask::start`], which each provider calls first
/// thing in `complete`, before its keychain read:
///
/// - `total_ms` — until the ask ended: its terminal event handed on, its error returned,
///   or, for a cancel, its future dropped. What `AiService` does before calling `complete`
///   (building the provider, checking a key is stored) is not in it.
/// - `headers_ms` — until the response headers of the request the provider accepted, so
///   it includes every rejected attempt before that one, the busy-retry wait and any step
///   down. Absent when no request was accepted.
/// - `first_text_ms` — until the first answer text was handed to the panel's channel; for
///   a thinking model, that is after its thinking. Absent when no text arrived.
/// - `chunks` — how many pieces of answer text were handed on. A `first_text_ms` close to
///   `total_ms` on a many-chunk answer means the text arrived in one lump — something
///   buffered the stream — rather than the model being slow to start.
/// - `stage` — for an ask with [`Stage`]s, what the last request sent asked for.
/// - `step_downs` — how many 400s moved this ask down a stage.
/// - `outcome` — `done`, `error` or `cancelled`.
///
/// The line is written from `Drop` because a cancel never returns: `AiService` drops the
/// provider's future to abort the request. Every other ending records its outcome first,
/// so an outcome still unset at the drop is a cancel — which is why a failure before the
/// first request goes through [`Ask::check`].
///
/// Counts and times only. Never the prompt, the answer or a header (AGENTS.md §1.4).
pub(crate) struct Ask<'a> {
    provider: &'static str,
    model: &'a str,
    started: std::time::Instant,
    headers: Option<std::time::Duration>,
    first_text: Option<std::time::Duration>,
    chunks: usize,
    stage: Option<&'static str>,
    step_downs: usize,
    outcome: Option<&'static str>,
    /// When anything last went to the panel's channel, text or [`StreamEvent::Alive`] — what
    /// [`Ask::heartbeat`] measures [`HEARTBEAT_EVERY`] from.
    last_sent: Option<std::time::Instant>,
    /// How many tool calls were handed on: an answer that is all tool calls and no text is a
    /// round of the loop, not an empty answer.
    tool_calls: usize,
}

impl<'a> Ask<'a> {
    /// Start the clock on an ask of `model`. The first thing a provider's `complete` does.
    pub(crate) fn start(provider: &'static str, model: &'a str) -> Self {
        Self {
            provider,
            model,
            started: std::time::Instant::now(),
            headers: None,
            first_text: None,
            chunks: 0,
            stage: None,
            step_downs: 0,
            outcome: None,
            last_sent: None,
            tool_calls: 0,
        }
    }

    /// Whether the provider has said anything that counts as an answer: text, or a tool call.
    fn said_something(&self) -> usize {
        self.chunks + self.tool_calls
    }

    /// Tell the panel the turn is alive ([`StreamEvent::Alive`]) unless something went to it in
    /// the last [`HEARTBEAT_EVERY`]. `false` when the receiver has gone.
    pub(crate) async fn heartbeat(&mut self, tx: &mpsc::Sender<StreamEvent>) -> bool {
        // From the ask's start when nothing has gone yet: the panel armed its watchdog when it
        // sent the question, and an answer that begins within the second needs no word first.
        if !heartbeat_due(self.last_sent.unwrap_or(self.started), std::time::Instant::now()) {
            return true;
        }
        self.forward(tx, StreamEvent::Alive).await
    }

    /// The provider accepted the ask — response headers, or a generation started on this Mac —
    /// for `headers_ms`.
    pub(crate) fn accepted(&mut self) {
        self.headers = Some(self.started.elapsed());
    }

    /// Pass `result` through, noting a failure, so an ask that ends before its first
    /// request — at the keychain — is logged as the error it is rather than as a cancel.
    pub(crate) fn check<T>(&mut self, result: Result<T>) -> Result<T> {
        if result.is_err() {
            self.outcome = Some("error");
        }
        result
    }

    /// Forward `event` to the panel and note it. `false` when the receiver has gone, which
    /// is the cancel path (spec §8.2's Esc), not a failure.
    pub(crate) async fn forward(&mut self, tx: &mpsc::Sender<StreamEvent>, event: StreamEvent) -> bool {
        let at = self.started.elapsed();
        // A heartbeat is neither text nor an ending, so an ask of thinking alone still ends as one
        // that sent no text.
        let (text, ends) = match &event {
            StreamEvent::Delta(_) => (true, None),
            StreamEvent::Done { .. } => (false, Some("done")),
            StreamEvent::Error { .. } => (false, Some("error")),
            StreamEvent::Alive => (false, None),
            StreamEvent::ToolCall(_) => {
                self.tool_calls += 1;
                (false, None)
            }
            StreamEvent::Replay(_) | StreamEvent::Card(_) => (false, None),
        };
        if tx.send(event).await.is_err() {
            return false;
        }
        self.last_sent = Some(std::time::Instant::now());
        if text {
            self.chunks += 1;
            if self.first_text.is_none() {
                self.first_text = Some(at);
            }
        }
        if let Some(outcome) = ends {
            self.outcome = Some(outcome);
        }
        true
    }
}

/// Whether a heartbeat may go now: the last thing the panel heard — or the ask's start — was at
/// least [`HEARTBEAT_EVERY`] ago. Pure, so the rate is a table rather than a timing test.
fn heartbeat_due(last: std::time::Instant, now: std::time::Instant) -> bool {
    now.saturating_duration_since(last) >= HEARTBEAT_EVERY
}

/// `model` fit for the shipped log: an ARN with its account segment replaced by `…`.
///
/// A Bedrock application inference profile is invoked by its ARN —
/// `arn:aws:bedrock:us-east-1:111122223333:application-inference-profile/abc123` — and the ask's
/// lines are written at `info`, to the file a user attaches to a bug report. The account is the
/// part of that string that identifies someone; the Region and the profile id stay, because
/// they are what the line is read for. Anything that is not an ARN is logged as it is.
pub(crate) fn loggable_model(model: &str) -> std::borrow::Cow<'_, str> {
    let parts: Vec<&str> = model.splitn(6, ':').collect();
    match parts.as_slice() {
        ["arn", partition, service, region, account, resource] if !account.is_empty() => {
            std::borrow::Cow::Owned(format!("arn:{partition}:{service}:{region}:…:{resource}"))
        }
        _ => std::borrow::Cow::Borrowed(model),
    }
}

impl Drop for Ask<'_> {
    fn drop(&mut self) {
        fn ms(d: std::time::Duration) -> u64 {
            u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
        }
        let model = loggable_model(self.model);
        // An absent field never happened: no request was accepted, no text arrived, or the
        // ask had only one way to be put.
        tracing::info!(
            provider = self.provider,
            model = model.as_ref(),
            headers_ms = self.headers.map(ms),
            first_text_ms = self.first_text.map(ms),
            total_ms = ms(self.started.elapsed()),
            chunks = self.chunks,
            outcome = self.outcome.unwrap_or("cancelled"),
            stage = self.stage,
            step_downs = self.step_downs,
            "ask finished"
        );
    }
}

/// Drive one streaming request: send it, frame the body with `parser`, and
/// forward every event to `tx`.
///
/// This is the only place the providers share behaviour, and deliberately
/// so — it is where the rules from spec §10 live, and a rule implemented four
/// times is a rule that holds in three places. Specifically: a non-2xx status
/// becomes an `AiError::Provider` carrying the provider's own status and
/// message; a dropped receiver is a successful cancel, not an error; and a
/// stream that ends without a terminator is resolved rather than left hanging.
pub(crate) async fn stream_completion(
    ask: Ask<'_>,
    transport: &dyn HttpTransport,
    spec: HttpRequestSpec,
    parser: Box<dyn ChunkParser>,
    tx: &mpsc::Sender<StreamEvent>,
) -> Result<()> {
    // One stage, so nothing to step down to and no name to log.
    let only = Stage {
        name: "the request",
        spec,
        drops_tools: false,
    };
    stream_completion_in_stages(ask, transport, vec![only], parser, tx).await
}

/// [`stream_completion`] for an ask that can be put more than one way: a 400 sends the
/// next of `stages`, which is never empty. See [`Stage`].
pub(crate) async fn stream_completion_in_stages(
    mut ask: Ask<'_>,
    transport: &dyn HttpTransport,
    stages: Vec<Stage>,
    parser: Box<dyn ChunkParser>,
    tx: &mpsc::Sender<StreamEvent>,
) -> Result<()> {
    let result = match open(transport, stages, &mut ask, tx).await {
        Ok(resp) => read(resp, parser, tx, &mut ask).await,
        Err(err) => Err(err),
    };
    // A failure returned rather than streamed — a 401, a refused connection — is an error
    // even though no `Error` event went to the panel.
    ask.check(result)
}

/// Send the ask until the provider accepts a request or refuses it for good.
///
/// Two kinds of re-send, each bounded. A busy provider (429, 5xx) is sent the same
/// request again, once per ask. A 400 sends the next stage, if there is one. So an ask
/// is never more than its stages plus one request: two for one stage, three for a
/// versioned Gemini model (its setting, then none), and four — the ceiling — for a
/// version-less Gemini id: the first request, one busy retry and two step-downs.
///
/// Safe to repeat here and nowhere else: every status is checked *before* any of the body
/// has been forwarded to `tx`, so re-sending cannot duplicate text the user has already
/// read. Once a delta has gone out the turn is committed and a second request would append
/// a second answer to the first. That is why this is not a loop around the whole body.
async fn open(
    transport: &dyn HttpTransport,
    stages: Vec<Stage>,
    ask: &mut Ask<'_>,
    tx: &mpsc::Sender<StreamEvent>,
) -> Result<HttpResponse> {
    let provider = ask.provider;
    let staged = stages.len() > 1;
    // Where this model was last accepted; the top when it never was, or when that stage is
    // not on this ask's ladder (`ai.thinkHarder` changed since).
    let mut at = accepted_before(provider, ask.model)
        .and_then(|accepted| stages.iter().position(|stage| stage.name == accepted))
        .unwrap_or(0);

    let mut retried_busy = false;
    loop {
        let stage = &stages[at];
        if staged {
            ask.stage = Some(stage.name);
        }
        // Logged at debug with the spec's own redacting Debug, so the URL and
        // header names are available while diagnosing a provider without the key or
        // the prompt text being written anywhere.
        tracing::debug!(provider, request = ?stage.spec, "streaming completion");

        let mut resp = transport
            .send_http_request(stage.spec.clone())
            .await
            .map_err(|message| AiError::Network {
                provider: provider.to_owned(),
                message,
            })?;

        if is_success(resp.status) {
            ask.headers = Some(ask.started.elapsed());
            if staged {
                if ask.step_downs > 0 {
                    tracing::info!(
                        provider,
                        model = loggable_model(ask.model).as_ref(),
                        stage = stage.name,
                        status = resp.status,
                        "accepted a stage down; this model's next ask starts here"
                    );
                }
                remember_accepted(provider, ask.model, stage.name);
            }
            return Ok(resp);
        }

        let body = collect_body(&mut resp.body, MAX_ERROR_BODY_BYTES, ERROR_BODY_DEADLINE).await;
        let message = error_message(&body);
        tracing::warn!(provider, status = resp.status, "provider rejected request");

        // Exactly one retry, and only for a status that says "later", not "no".
        if is_retryable(resp.status) && !retried_busy {
            retried_busy = true;
            tracing::info!(
                provider,
                status = resp.status,
                "retrying once — the provider said it was busy, not that the request was wrong"
            );
            // A turn being asked again is alive: each request can wait a minute for its
            // headers, and the panel hears nothing else until one is accepted.
            ask.heartbeat(tx).await;
            tokio::time::sleep(RETRY_AFTER).await;
            continue;
        }

        // Any 400, not one whose message names the setting: Google often answers
        // "Request contains an invalid argument." and names the field only in `details`.
        // The stage below asks for less, so nothing that worked before can break here.
        //
        // Except where tools are concerned, which is the one step that costs the user
        // something: only a refusal that says tools are unsupported moves the ask to a stage
        // without them, and it goes there at once; any other refusal stays on its own side
        // of that line (`Stage::drops_tools`).
        if resp.status == 400 {
            let here = stages[at].drops_tools;
            let to_drop_tools = !here && tools_unsupported(&message);
            let next_at = stages[at + 1..]
                .iter()
                .position(|stage| if to_drop_tools { stage.drops_tools } else { stage.drops_tools == here })
                .map(|offset| at + 1 + offset);
            if let Some(next) = next_at.map(|i| &stages[i]) {
                tracing::info!(
                    provider,
                    model = loggable_model(ask.model).as_ref(),
                    stage = stage.name,
                    status = resp.status,
                    next = next.name,
                    "refused at this stage; asking once more a stage down"
                );
                ask.step_downs += 1;
                at = next_at.unwrap_or(at + 1);
                ask.heartbeat(tx).await;
                continue;
            }
        }

        return Err(AiError::Provider {
            provider: provider.to_owned(),
            status: resp.status,
            message,
        });
    }
}

/// Frame an accepted response's body and forward every event.
async fn read(
    mut resp: HttpResponse,
    mut parser: Box<dyn ChunkParser>,
    tx: &mpsc::Sender<StreamEvent>,
    log: &mut Ask<'_>,
) -> Result<()> {
    use futures_util::StreamExt;

    let provider = log.provider;
    // Logged on the way *in* to the body, so a stream that then goes silent is
    // distinguishable from one that was never accepted. Without this the log for a
    // hung request and for a rejected one look identical: a single "streaming
    // completion" line and nothing after it, which is what "seems to just blink but
    // nothing happens" looked like from this side.
    tracing::debug!(provider, status = resp.status, "reading the answer");

    // Bytes as well as deltas (`log.chunks`), so the closing log can tell "the provider
    // sent nothing" from "the provider sent something Dibs could not read" without a
    // second run.
    let mut bytes_read: usize = 0;
    // The answer's text so far, for [`MAX_ANSWER_BYTES`].
    let mut answer_bytes: usize = 0;

    while let Some(chunk) = resp.body.next().await {
        let bytes = match chunk {
            Ok(bytes) => bytes,
            Err(message) => {
                // A connection that dies mid-answer, after the user is already
                // reading text. Reported as an event so the partial answer keeps
                // its place on screen, and as an error so the caller knows the
                // turn did not finish.
                let interrupted = StreamEvent::Error {
                    message: format!("the connection to {provider} was interrupted: {message}"),
                    status: None,
                };
                log.forward(tx, interrupted).await;
                return Err(AiError::Network {
                    provider: provider.to_owned(),
                    message,
                });
            }
        };

        bytes_read += bytes.len();

        for event in parser.push(&bytes) {
            if let StreamEvent::Delta(text) = &event {
                answer_bytes += text.len();
                if answer_bytes > MAX_ANSWER_BYTES {
                    let message = format!(
                        "{provider} kept answering past {} MiB — far more than Dibs asked for — \
                         so Dibs stopped reading; the answer so far is kept",
                        MAX_ANSWER_BYTES / (1024 * 1024)
                    );
                    return Err(decode_failed(message, tx, log).await);
                }
            }
            let event = textless_done_is_an_error(event, provider, log.said_something());
            let terminal = event.is_terminal();
            if !log.forward(tx, event).await {
                return Ok(()); // Esc: the receiver is gone, so stop and drop the body.
            }
            if terminal {
                tracing::debug!(provider, deltas = log.chunks, bytes_read, "answer complete");
                return Ok(());
            }
        }

        // After forwarding, not before: whatever the parser managed to frame
        // before it gave up is text the user should keep.
        if let Some(message) = parser.decode_failure() {
            return Err(decode_failed(message, tx, log).await);
        }

        // Any bytes at all are the provider talking, whether or not they framed into text — a
        // thinking model's reasoning frames are the long silence this exists for. Rate-limited,
        // and skipped when this chunk's own text has just gone out.
        if !log.heartbeat(tx).await {
            return Ok(()); // Esc, as above.
        }
    }

    for event in parser.finish() {
        let event = textless_done_is_an_error(event, provider, log.said_something());
        let terminal = event.is_terminal();
        if !log.forward(tx, event).await {
            return Ok(());
        }
        if terminal {
            tracing::debug!(
                provider,
                deltas = log.chunks,
                bytes_read,
                "answer complete at end of body"
            );
            return Ok(());
        }
    }

    if let Some(message) = parser.decode_failure() {
        return Err(decode_failed(message, tx, log).await);
    }

    // The body ended with no terminator. Two different situations, and
    // conflating them would either lose an answer or claim a phantom one:
    // text already arrived and is on screen, so the turn is done even though
    // the provider was impolite about it; or nothing arrived, which is a
    // failure the user must be told about rather than shown as an empty answer.
    let saw_delta = log.said_something() > 0;
    let closing = if saw_delta {
        StreamEvent::Done { usage: None }
    } else {
        StreamEvent::Error {
            message: format!("{provider} closed the stream without sending any content"),
            status: None,
        }
    };
    // `warn` when nothing arrived, because that is the case a user reports as "nothing
    // happens" — and `bytes_read` is what separates "the provider said nothing" from
    // "it said something in a shape the parser did not recognise", which are different
    // bugs with the same symptom.
    if saw_delta {
        tracing::debug!(
            provider,
            deltas = log.chunks,
            bytes_read,
            "answer ended without a terminator"
        );
    } else {
        tracing::warn!(
            provider,
            bytes_read,
            "the stream produced no content at all — the user sees an empty answer"
        );
    }
    log.forward(tx, closing).await;
    Ok(())
}

/// A `Done` that arrives with no answer text before it is reported as the failure it is.
///
/// The end-of-body rule below already said so for a stream that stopped without a terminator;
/// one that sent its terminator after nothing it could read ended as a *success* with an empty
/// answer — an empty bubble, and nothing to say why. That is what a provider whose wire format
/// moved under Dibs (a renamed `delta.content`) would look like on every question, which is
/// how a server answering in a shape the parser does not know showed it
/// (`tests/chaos_network.rs`).
fn textless_done_is_an_error(event: StreamEvent, provider: &str, deltas: usize) -> StreamEvent {
    match event {
        StreamEvent::Done { .. } if deltas == 0 => {
            tracing::warn!(provider, "the answer finished with no text in it");
            StreamEvent::Error {
                message: format!("{provider} finished without sending any text"),
                status: None,
            }
        }
        other => other,
    }
}

/// Report a framing failure both ways: as an event, so the panel says something
/// beside the partial answer, and as the error `stream_completion` returns.
///
/// One function because saying it in only one of the two places is the bug: an
/// event alone leaves the caller believing the turn completed, and an error alone
/// leaves the user watching a spinner that never resolves.
async fn decode_failed(
    message: String,
    tx: &mpsc::Sender<StreamEvent>,
    log: &mut Ask<'_>,
) -> AiError {
    let provider = log.provider;
    tracing::warn!(provider, "{message}");
    log.forward(
        tx,
        StreamEvent::Error {
            message: message.clone(),
            status: None,
        },
    )
    .await;
    AiError::Decode {
        provider: provider.to_owned(),
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::fake::{FakeHttpResponse, FakeTransport};

    // ── Keys and redaction ───────────────────────────────────────────────

    /// Every place a credential can hide in a URL, and the assertion that
    /// matters for each: the secret must be absent, and enough must survive that
    /// the log line is still worth writing.
    #[test]
    fn a_url_is_logged_without_its_credentials() {
        // Userinfo. This is the shape a corporate gateway gets handed, and the
        // reason this function exists — the `authorization` header is redacted
        // while this was printed verbatim.
        let out = redacted_url("https://svc:sk-live-abc@gateway.corp/v1/chat");
        assert!(!out.contains("sk-live-abc"), "{out}");
        assert!(!out.contains("svc"), "{out}");
        assert_eq!(out, "https://<redacted>@gateway.corp/v1/chat");

        // A password may itself contain '@', so the split must be on the LAST
        // one. Splitting on the first would leave the tail of the password in
        // what we then print as the host.
        let out = redacted_url("https://user:p@ss@host.test/v1");
        assert!(!out.contains("p@ss"), "{out}");
        assert_eq!(out, "https://<redacted>@host.test/v1");

        // Query strings. `?key=` is how Gemini-style APIs take a key.
        let out = redacted_url("https://host.test/v1/models?key=sk-should-not-appear");
        assert!(!out.contains("sk-should-not-appear"), "{out}");
        assert_eq!(out, "https://host.test/v1/models?<redacted>");

        // A query with no path at all: there is no '/' to split the authority
        // on, so a naive implementation carries the query into the host and
        // prints the secret. Printed as the request is made — to the path `/`.
        let out = redacted_url("https://host.test?api-key=sk-nope");
        assert!(!out.contains("sk-nope"), "{out}");
        assert_eq!(out, "https://host.test/?<redacted>");

        // Found by the `url_safety` fuzz target: extra slashes are nothing to the parser
        // reqwest uses, so this request carries `svc:sk-live-abc` as its credentials — and the
        // hand-written split read an empty host and printed the rest, key and all, as a path.
        let out = redacted_url("https:////svc:sk-live-abc@gateway.corp/v1");
        assert_eq!(out, "https://<redacted>@gateway.corp/v1");

        // Fragments are never sent to a server, but are dropped rather than
        // reasoned about.
        let out = redacted_url("https://host.test/v1#sk-nope");
        assert!(!out.contains("sk-nope"), "{out}");

        // The ordinary case must survive intact, or nobody will keep the call.
        // Port included: it is diagnostic and carries nothing secret.
        assert_eq!(
            redacted_url("http://127.0.0.1:11434/v1/chat/completions"),
            "http://127.0.0.1:11434/v1/chat/completions"
        );

        // Degrade to printing less, never to printing the original. A logging
        // path must not panic and must not fall back to the raw string.
        assert_eq!(redacted_url("not-a-url"), "<unparseable url>");
        assert_eq!(redacted_url(""), "<unparseable url>");
    }

    #[test]
    fn the_request_debug_impl_redacts_the_url_too() {
        // The regression this guards: `stream_completion` logs the whole spec
        // with `?spec`, so the Debug impl is the real logging path. A redaction
        // that only covered the explicit `url = %…` site would leave this one
        // leaking.
        let spec = HttpRequestSpec {
            method: HttpMethod::Post,
            url: "https://svc:sk-live-xyz@gateway.corp/v1?key=sk-also-secret".into(),
            headers: vec![(
                "x-api-key".into(),
                HeaderValue::Secret(ApiKey::new("sk-header-secret")),
            )],
            body: Some(b"the user's prompt and their clipboard".to_vec()),
        };

        let rendered = format!("{spec:?}");

        assert!(!rendered.contains("sk-live-xyz"), "{rendered}");
        assert!(!rendered.contains("sk-also-secret"), "{rendered}");
        assert!(!rendered.contains("sk-header-secret"), "{rendered}");
        // The body holds the prompt and any attached clip: summarised, not dumped.
        assert!(!rendered.contains("clipboard"), "{rendered}");
        // Still useful: host and path survive.
        assert!(rendered.contains("gateway.corp/v1"), "{rendered}");
    }

    #[test]
    fn debug_and_display_on_a_key_render_nothing_usable() {
        let key = ApiKey::new("sk-ant-SUPERSECRET-0123456789");

        assert_eq!(format!("{key:?}"), "ApiKey(<redacted>)");
        assert_eq!(format!("{key}"), "<redacted>");
        // The value is still reachable deliberately, or the key could not be sent.
        assert_eq!(key.expose(), "sk-ant-SUPERSECRET-0123456789");
    }

    #[test]
    fn debug_on_a_request_spec_redacts_secret_headers_but_keeps_the_rest() {
        let spec = HttpRequestSpec {
            method: HttpMethod::Post,
            url: "https://api.anthropic.com/v1/messages".into(),
            headers: vec![
                (
                    "x-api-key".into(),
                    HeaderValue::Secret(ApiKey::new("sk-ant-SUPERSECRET")),
                ),
                ("content-type".into(), HeaderValue::Plain("application/json".into())),
            ],
            body: Some(b"{\"model\":\"m\"}".to_vec()),
        };

        let rendered = format!("{spec:?}");

        assert!(
            !rendered.contains("SUPERSECRET"),
            "key material must never reach a Debug rendering: {rendered}"
        );
        assert!(rendered.contains("<redacted>"), "{rendered}");
        // Still useful for debugging: the URL and the non-secret headers survive.
        assert!(rendered.contains("api.anthropic.com"), "{rendered}");
        assert!(rendered.contains("application/json"), "{rendered}");
    }

    #[test]
    fn debug_on_a_request_spec_summarises_the_body_rather_than_dumping_it() {
        // The body carries the user's prompt and any attached clip. Spec §7.1
        // spends real effort keeping that class of content out of places it does
        // not belong; a Debug impl that dumped it would undo that.
        let spec = HttpRequestSpec {
            method: HttpMethod::Post,
            url: "https://example.test/v1".into(),
            headers: vec![],
            body: Some(b"my bank password is hunter2".to_vec()),
        };

        let rendered = format!("{spec:?}");
        assert!(!rendered.contains("hunter2"), "{rendered}");
        assert!(rendered.contains("<27 bytes>"), "{rendered}");
    }

    #[test]
    fn debug_on_a_request_cannot_leak_a_key() {
        // CompletionRequest holds no credential by construction — this asserts
        // that stays true if someone adds a field.
        let req = CompletionRequest::new(
            "conv-1",
            "claude-opus-5",
            vec![Message::user("hello")],
        );
        let key = ApiKey::new("sk-ant-SUPERSECRET");
        let rendered = format!("{req:?}");

        assert!(!rendered.contains("SUPERSECRET"), "{rendered}");
        assert!(!rendered.contains(key.expose()), "{rendered}");
    }

    #[tokio::test]
    async fn a_key_never_reaches_tracing_output_on_the_real_streaming_path() {
        // The leak this guards against is invisible in review: a `tracing::debug!`
        // added later with `{spec:?}` or `{:#?}` would ship a key into every
        // user's log file, and nothing else in the build would notice.
        const SECRET: &str = "sk-ant-SUPERSECRET-do-not-log-me";

        // Through `diagnostics::test_logs`: its "something was logged" check failed whenever
        // another thread had cached these callsites as unwanted (that module says how). The
        // guard spans the awaits, on this current-thread runtime's one thread.
        let (logs, _guard) =
            crate::diagnostics::test_logs::capture_until_dropped(tracing::Level::TRACE);

        let transport = FakeTransport::new();
        transport.push(FakeHttpResponse::ok(vec![
            "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
            "data: [DONE]\n\n",
        ]));

        let spec = HttpRequestSpec {
            method: HttpMethod::Post,
            url: "https://api.example.test/v1/chat/completions".into(),
            headers: vec![(
                "authorization".into(),
                HeaderValue::Secret(ApiKey::new(SECRET)),
            )],
            body: Some(b"{\"model\":\"m\"}".to_vec()),
        };

        let (tx, mut rx) = mpsc::channel(16);
        stream_completion(
            Ask::start("openai", "test-model"),
            &transport,
            spec,
            Box::new(crate::ai::openai::OpenAiParser::new()),
            &tx,
        )
        .await
        .unwrap();
        drop(tx);
        while rx.recv().await.is_some() {}

        let captured = logs.text();
        assert!(
            !captured.is_empty(),
            "the test proves nothing if nothing was logged"
        );
        assert!(
            !captured.contains(SECRET) && !captured.contains("SUPERSECRET"),
            "a key reached tracing output:\n{captured}"
        );
        // And the header really did go out — otherwise this test would pass by
        // the key simply never being attached.
        let sent = transport.sent();
        assert_eq!(sent[0].header("authorization").unwrap().expose(), SECRET);
    }

    #[test]
    fn fetching_an_absent_key_is_its_own_error_so_the_ui_can_prompt_inline() {
        // Spec §10: a missing key gets an inline prompt, not a dead end. Uses a
        // provider name nothing could have stored, so it reads the real keychain
        // without a prompt and without a write.
        let err = ApiKey::fetch(&Secrets::new(), "dibs-test-absent-provider-9f3a").unwrap_err();

        assert!(err.is_missing_key(), "{err:?}");
        assert_eq!(err.status(), None);
    }

    #[test]
    fn provider_errors_keep_the_status_the_ui_needs_to_branch_on() {
        let unauthorized = AiError::Provider {
            provider: "anthropic".into(),
            status: 401,
            message: "invalid x-api-key".into(),
        };
        let throttled = AiError::Provider {
            provider: "anthropic".into(),
            status: 429,
            message: "rate limit exceeded".into(),
        };

        assert_eq!(unauthorized.status(), Some(401));
        assert_eq!(throttled.status(), Some(429));
        assert!(!unauthorized.is_missing_key());
        // The provider's own words survive, rather than collapsing to "AI failed".
        assert!(unauthorized.to_string().contains("invalid x-api-key"));
        assert_eq!(unauthorized.provider(), Some("anthropic"));
    }

    // ── SSE framing ──────────────────────────────────────────────────────

    #[test]
    fn sse_reassembles_a_frame_split_mid_json_across_two_reads() {
        // The bug this prevents: chunk boundaries have nothing to do with frame
        // boundaries, so a "parse each chunk" parser silently drops tokens.
        let mut sse = SseBuffer::new();

        assert!(sse.push(b"data: {\"choices\":[{\"del").is_empty());
        let frames = sse.push(b"ta\":{\"content\":\"hello\"}}]}\n\n");

        assert_eq!(frames.len(), 1);
        assert_eq!(
            frames[0].data,
            "{\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}"
        );
    }

    #[test]
    fn sse_handles_several_frames_arriving_in_one_read() {
        let mut sse = SseBuffer::new();
        let frames = sse.push(b"event: a\ndata: 1\n\nevent: b\ndata: 2\n\n");

        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].event.as_deref(), Some("a"));
        assert_eq!(frames[0].data, "1");
        assert_eq!(frames[1].event.as_deref(), Some("b"));
        assert_eq!(frames[1].data, "2");
    }

    #[test]
    fn sse_normalises_crlf_framing_even_when_a_chunk_splits_the_pair() {
        let mut sse = SseBuffer::new();
        assert!(sse.push(b"data: one\r").is_empty());
        let frames = sse.push(b"\n\r\n");

        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].data, "one");
    }

    #[test]
    fn a_stream_framed_with_lone_carriage_returns_reads_like_one_framed_with_newlines() {
        // CR alone is an SSE line ending. Dropping every `\r` ran a CR-framed stream's lines
        // together: no frame until the body ended, and then one garbled one.
        let lf: &[u8] = b"event: x\ndata: a\ndata: b\n\ndata: c\n\n";
        let cr: Vec<u8> = lf.iter().map(|b| if *b == b'\n' { b'\r' } else { *b }).collect();
        let read = |bytes: &[u8]| {
            let mut sse = SseBuffer::new();
            let mut frames = sse.push(bytes);
            frames.extend(sse.finish());
            frames
        };
        assert_eq!(read(&cr), read(lf));
        assert_eq!(read(lf).len(), 2);
        // And a CR that ends one read before an LF that starts the next is one break, not two.
        let mut sse = SseBuffer::new();
        assert!(sse.push(b"data: one\r").is_empty());
        assert_eq!(sse.push(b"\ndata: two\r\n\r\n").len(), 1, "one frame: `one` and `two` are two data lines");
    }

    #[test]
    fn sse_joins_multiple_data_lines_and_skips_comments() {
        let mut sse = SseBuffer::new();
        let frames = sse.push(b": keep-alive\ndata: line one\ndata: line two\n\n");

        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].data, "line one\nline two");
    }

    #[test]
    fn sse_ignores_a_comment_only_keep_alive_entirely() {
        let mut sse = SseBuffer::new();
        assert!(sse.push(b": ping\n\n").is_empty());
    }

    #[test]
    fn sse_finish_recovers_a_frame_that_never_got_its_blank_line() {
        let mut sse = SseBuffer::new();
        assert!(sse.push(b"data: last words").is_empty());

        let frames = sse.finish();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].data, "last words");
        // And the buffer is empty afterwards, so a second finish is a no-op.
        assert!(sse.finish().is_empty());
    }

    #[test]
    fn sse_tolerates_a_value_with_no_space_after_the_colon() {
        let mut sse = SseBuffer::new();
        let frames = sse.push(b"data:{\"a\":1}\n\n");
        assert_eq!(frames[0].data, "{\"a\":1}");
    }

    // ── JSON-array framing ───────────────────────────────────────────────

    #[test]
    fn json_scanner_pulls_objects_out_of_a_streamed_array() {
        let mut scanner = JsonObjectScanner::new();
        let objects = scanner.push(b"[{\"a\":1},\n{\"b\":2}]");

        assert_eq!(objects, vec!["{\"a\":1}".to_string(), "{\"b\":2}".to_string()]);
        assert!(!scanner.has_incomplete_object());
    }

    #[test]
    fn json_scanner_reassembles_an_object_split_across_reads() {
        let mut scanner = JsonObjectScanner::new();

        assert!(scanner.push(b"[{\"text\":\"hel").is_empty());
        assert!(scanner.has_incomplete_object());

        let objects = scanner.push(b"lo\"}]");
        assert_eq!(objects, vec!["{\"text\":\"hello\"}".to_string()]);
        assert!(!scanner.has_incomplete_object());
    }

    #[test]
    fn json_scanner_is_not_fooled_by_braces_inside_strings() {
        // The realistic failure: ask a model about code, get a `}` in the answer,
        // and a naive brace counter ends the object early.
        let mut scanner = JsonObjectScanner::new();
        let objects = scanner.push(b"[{\"text\":\"fn main() {} // }}\"}]");

        assert_eq!(objects.len(), 1);
        assert_eq!(objects[0], "{\"text\":\"fn main() {} // }}\"}");
    }

    #[test]
    fn json_scanner_handles_an_escaped_quote_before_a_brace() {
        let mut scanner = JsonObjectScanner::new();
        let objects = scanner.push(b"[{\"text\":\"a \\\" }\"}]");

        assert_eq!(objects.len(), 1);
        assert_eq!(objects[0], "{\"text\":\"a \\\" }\"}");
    }

    #[test]
    fn json_scanner_handles_nested_objects() {
        let mut scanner = JsonObjectScanner::new();
        let objects = scanner.push(b"[{\"a\":{\"b\":{\"c\":1}}}]");
        assert_eq!(objects, vec!["{\"a\":{\"b\":{\"c\":1}}}".to_string()]);
    }

    // ── Buffer ceilings ──────────────────────────────────────────────────

    #[test]
    fn an_sse_stream_with_no_frame_boundary_is_bounded_rather_than_unbounded() {
        // The attack, and it needs no attacker: `ai.compatibleBaseUrl` is a text
        // field, so a 200 from anything at all reaches this framer. Without a
        // ceiling, a peer that streams bytes containing no blank line grows this
        // buffer until Dibs is OOM-killed — taking clipboard capture with it,
        // which is the part the user would actually notice.
        let mut sse = SseBuffer::new();
        let chunk = vec![b'x'; 64 * 1024];

        let mut pushes = 0;
        while sse.overflow_message().is_none() {
            assert!(sse.push(&chunk).is_empty());
            pushes += 1;
            assert!(pushes < 1_000, "the ceiling never fired");
        }

        // Bounded near the ceiling, not at some multiple of it.
        assert!(
            pushes <= MAX_FRAME_BYTES / chunk.len() + 1,
            "gave up after {pushes} pushes of {} bytes",
            chunk.len()
        );
        // And the memory is handed back rather than held for the connection's life.
        assert!(sse.buf.is_empty());

        let message = sse.overflow_message().expect("a reason to show the user");
        assert!(message.contains("Server-Sent Events"), "{message}");

        // Terminal: a framer that dropped bytes cannot resynchronise, so a
        // well-formed frame arriving afterwards must not be trusted.
        assert!(sse.push(b"data: too late\n\n").is_empty());
        assert!(sse.finish().is_empty());
    }

    #[test]
    fn a_frame_arriving_in_small_reads_is_searched_once_not_once_per_read() {
        // Every push searched the whole unframed tail again, so this — just under the ceiling,
        // in 64-byte reads — was 16,000 searches of up to a megabyte each, billions of
        // comparisons; a byte per read would have been minutes. A smoke test in the shape of
        // `codec`'s megabyte one: the regression shows as a test that takes seconds instead of
        // milliseconds — measured on the EC2 builder's debug build, 12.1 s before the fix and
        // 9 ms after. It must still be one frame.
        let payload = "x".repeat(MAX_FRAME_BYTES - 64);
        let stream = format!("event: big\ndata: {payload}\n\n");
        let mut sse = SseBuffer::new();
        let mut frames = Vec::new();
        for piece in stream.as_bytes().chunks(64) {
            frames.extend(sse.push(piece));
        }
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].data.len(), payload.len());
        assert_eq!(sse.overflow_message(), None);
        // A boundary split across two reads is still found.
        let mut sse = SseBuffer::new();
        assert!(sse.push(b"data: a\n").is_empty());
        assert_eq!(sse.push(b"\ndata: b\n\n").len(), 2);
    }

    #[test]
    fn frames_that_completed_before_the_ceiling_survive_it() {
        // The user has already read those tokens. Throwing them away to report a
        // failure would make the failure worse than the bug.
        let mut sse = SseBuffer::new();

        let frames = sse.push(b"data: real answer\n\n");
        assert_eq!(frames.len(), 1);

        let flood = vec![b'x'; MAX_FRAME_BYTES + 1];
        assert!(sse.push(&flood).is_empty());
        assert!(sse.overflow_message().is_some());
    }

    #[test]
    fn a_json_object_that_never_closes_is_bounded_rather_than_unbounded() {
        // `JsonObjectScanner` releases its buffer only while `depth == 0`, so a
        // single unterminated object — a missing brace, or a peer streaming
        // something that merely starts like JSON — was the one input for which the
        // release could never fire.
        let mut scanner = JsonObjectScanner::new();
        assert!(scanner.push(b"[{\"text\":\"").is_empty());

        let chunk = vec![b'x'; 64 * 1024];
        let mut pushes = 0;
        while scanner.overflow_message().is_none() {
            assert!(scanner.push(&chunk).is_empty());
            pushes += 1;
            assert!(pushes < 1_000, "the ceiling never fired");
        }

        assert!(scanner.buf.is_empty(), "the buffer must be released");
        let message = scanner.overflow_message().unwrap();
        assert!(message.contains("without closing"), "{message}");

        // Terminal, and the truncation flag is not the reason to report — the
        // overflow is more specific and the state it read has been reset.
        assert!(scanner.push(b"more\"}]").is_empty());
        assert!(!scanner.has_incomplete_object());
    }

    #[test]
    fn a_legitimate_answer_is_nowhere_near_the_ceiling() {
        // Guards the over-correction: a ceiling low enough to fire on a real
        // answer would break the feature it protects. 4096 output tokens is
        // `DEFAULT_MAX_TOKENS`, i.e. the largest answer Dibs ever asks for, and
        // an SSE frame carries one token's worth of it.
        let mut sse = SseBuffer::new();
        let frame = format!("data: {{\"delta\":\"{}\"}}\n\n", "word ".repeat(200));
        for _ in 0..DEFAULT_MAX_TOKENS {
            assert_eq!(sse.push(frame.as_bytes()).len(), 1);
        }
        assert!(sse.overflow_message().is_none());
    }

    #[tokio::test]
    async fn a_framing_failure_reaches_both_the_panel_and_the_caller() {
        // Two audiences, two channels, and reporting to only one is a bug either
        // way round: an event alone leaves the caller thinking the turn finished,
        // and an error alone leaves the panel spinning forever.
        let transport = FakeTransport::new();
        transport.push(FakeHttpResponse::new(
            200,
            vec![
                Ok(b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n".to_vec()),
                Ok(vec![b'x'; MAX_FRAME_BYTES + 1]),
            ],
        ));

        let (tx, mut rx) = mpsc::channel(8);
        let err = stream_completion(
            Ask::start("compatible", "test-model"),
            &transport,
            spec(),
            Box::new(crate::ai::openai::OpenAiParser::new()),
            &tx,
        )
        .await
        .expect_err("an unreadable stream must not report success");
        drop(tx);

        assert!(matches!(err, AiError::Decode { .. }), "{err:?}");
        let events = drain(&mut rx).await;
        // The delta that did arrive keeps its place, and the failure is visible.
        assert_eq!(events[0], StreamEvent::Delta("hi".into()));
        assert!(matches!(events[1], StreamEvent::Error { .. }), "{events:?}");
    }

    #[test]
    fn json_scanner_releases_its_buffer_between_objects() {
        // A long answer must not retain every chunk of itself.
        let mut scanner = JsonObjectScanner::new();
        for _ in 0..100 {
            scanner.push(b"{\"a\":1},");
        }
        assert!(!scanner.has_incomplete_object());
        assert!(scanner.buf.is_empty());
    }

    // ── Error extraction ─────────────────────────────────────────────────

    #[test]
    fn error_message_is_extracted_from_every_shape_the_four_providers_use() {
        // Anthropic and Gemini.
        assert_eq!(
            extract_error_message(
                br#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#
            )
            .as_deref(),
            Some("invalid x-api-key")
        );
        // OpenAI.
        assert_eq!(
            extract_error_message(
                br#"{"error":{"message":"Rate limit reached","type":"rate_limit_error"}}"#
            )
            .as_deref(),
            Some("Rate limit reached")
        );
        // Ollama's bare string.
        assert_eq!(
            extract_error_message(br#"{"error":"model 'llama9' not found"}"#).as_deref(),
            Some("model 'llama9' not found")
        );
        // Some compatible servers use a top-level message.
        assert_eq!(
            extract_error_message(br#"{"message":"upstream timeout"}"#).as_deref(),
            Some("upstream timeout")
        );
    }

    #[test]
    fn a_non_json_error_body_is_quoted_rather_than_discarded() {
        // A proxy's HTML error page is the only clue that the request never
        // reached the provider, so it must survive to the user.
        assert_eq!(extract_error_message(b"<html>502 Bad Gateway</html>"), None);
        assert_eq!(body_snippet(b"  <html>502 Bad Gateway</html>  "), "<html>502 Bad Gateway</html>");
        assert_eq!(body_snippet(b"   "), "the provider sent an empty error body");
    }

    #[test]
    fn a_long_error_body_is_truncated_with_a_marker() {
        let long = "x".repeat(ERROR_SNIPPET_CHARS + 50);
        let snippet = body_snippet(long.as_bytes());

        assert_eq!(snippet.chars().count(), ERROR_SNIPPET_CHARS + 1);
        assert!(snippet.ends_with('…'));
    }

    // ── The shared streaming driver ──────────────────────────────────────

    async fn drain(rx: &mut mpsc::Receiver<StreamEvent>) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        while let Some(event) = rx.recv().await {
            out.push(event);
        }
        out
    }

    /// A parser that emits one delta per chunk, for testing the driver itself
    /// rather than any provider's framing.
    struct EchoParser {
        terminate: bool,
    }

    impl ChunkParser for EchoParser {
        fn push(&mut self, chunk: &[u8]) -> Vec<StreamEvent> {
            vec![StreamEvent::Delta(String::from_utf8_lossy(chunk).into_owned())]
        }
        fn finish(&mut self) -> Vec<StreamEvent> {
            if self.terminate {
                vec![StreamEvent::Done { usage: None }]
            } else {
                Vec::new()
            }
        }
    }

    fn spec() -> HttpRequestSpec {
        HttpRequestSpec {
            method: HttpMethod::Post,
            url: "https://example.test/v1".into(),
            headers: vec![],
            body: None,
        }
    }

    #[tokio::test]
    async fn a_non_2xx_status_becomes_a_provider_error_with_the_real_message() {
        let transport = FakeTransport::new();
        transport.push(FakeHttpResponse::new(
            401,
            vec![Ok(
                br#"{"error":{"message":"invalid x-api-key"}}"#.to_vec()
            )],
        ));

        let (tx, _rx) = mpsc::channel(4);
        let err = stream_completion(
            Ask::start("anthropic", "test-model"),
            &transport,
            spec(),
            Box::new(EchoParser { terminate: true }),
            &tx,
        )
        .await
        .unwrap_err();

        assert_eq!(err.status(), Some(401));
        assert!(err.to_string().contains("invalid x-api-key"), "{err}");
    }

    #[tokio::test]
    async fn a_transport_failure_is_a_network_error_naming_the_provider() {
        struct DeadTransport;

        #[async_trait]
        impl HttpTransport for DeadTransport {
            async fn send_http_request(
                &self,
                _req: HttpRequestSpec,
            ) -> std::result::Result<HttpResponse, String> {
                Err("connection refused".into())
            }
        }

        let (tx, _rx) = mpsc::channel(4);
        let err = stream_completion(
            Ask::start("compatible", "test-model"),
            &DeadTransport,
            spec(),
            Box::new(EchoParser { terminate: true }),
            &tx,
        )
        .await
        .unwrap_err();

        assert!(matches!(err, AiError::Network { .. }), "{err:?}");
        assert!(err.to_string().contains("connection refused"), "{err}");
    }

    #[tokio::test]
    async fn a_stream_that_ends_without_a_terminator_still_completes_the_turn() {
        // Text already on screen is real, so the turn is done — reporting a
        // failure after a visible answer would be the worse lie.
        let transport = FakeTransport::new();
        transport.push(FakeHttpResponse::ok(vec!["hello"]));

        let (tx, mut rx) = mpsc::channel(8);
        stream_completion(
            Ask::start("openai", "test-model"),
            &transport,
            spec(),
            Box::new(EchoParser { terminate: false }),
            &tx,
        )
        .await
        .unwrap();
        drop(tx);

        assert_eq!(
            drain(&mut rx).await,
            vec![
                StreamEvent::Delta("hello".into()),
                StreamEvent::Done { usage: None }
            ]
        );
    }

    #[tokio::test]
    async fn an_empty_successful_stream_is_reported_rather_than_shown_as_a_blank_answer() {
        let transport = FakeTransport::new();
        transport.push(FakeHttpResponse::ok(Vec::<&str>::new()));

        let (tx, mut rx) = mpsc::channel(8);
        stream_completion(
            Ask::start("gemini", "test-model"),
            &transport,
            spec(),
            Box::new(EchoParser { terminate: false }),
            &tx,
        )
        .await
        .unwrap();
        drop(tx);

        let events = drain(&mut rx).await;
        assert!(
            matches!(events.as_slice(), [StreamEvent::Error { .. }]),
            "{events:?}"
        );
    }

    #[tokio::test]
    async fn a_mid_stream_connection_failure_is_both_an_event_and_an_error() {
        let transport = FakeTransport::new();
        transport.push(FakeHttpResponse::new(
            200,
            vec![Ok(b"partial".to_vec()), Err("stream reset".into())],
        ));

        let (tx, mut rx) = mpsc::channel(8);
        let err = stream_completion(
            Ask::start("openai", "test-model"),
            &transport,
            spec(),
            Box::new(EchoParser { terminate: true }),
            &tx,
        )
        .await
        .unwrap_err();
        drop(tx);

        assert!(matches!(err, AiError::Network { .. }), "{err:?}");
        let events = drain(&mut rx).await;
        // The partial text keeps its place on screen, and the failure is visible.
        assert_eq!(events[0], StreamEvent::Delta("partial".into()));
        assert!(matches!(events[1], StreamEvent::Error { .. }), "{events:?}");
    }

    #[tokio::test]
    async fn a_dropped_receiver_is_a_successful_cancel_not_an_error() {
        // Spec §8.2: Esc cancels mid-stream. Returning an error here would make
        // the UI show a failure for something the user did on purpose.
        let transport = FakeTransport::new();
        transport.push(FakeHttpResponse::ok(vec!["a", "b", "c"]));

        let (tx, rx) = mpsc::channel(1);
        drop(rx);

        let result = stream_completion(
            Ask::start("openai", "test-model"),
            &transport,
            spec(),
            Box::new(EchoParser { terminate: true }),
            &tx,
        )
        .await;

        assert!(result.is_ok(), "{result:?}");
    }

    // ── The timing line ──────────────────────────────────────────────────

    /// The one `ask finished` line in `text`, or a panic that shows what was logged.
    fn timing_line(text: &str) -> &str {
        let lines: Vec<&str> = text.lines().filter(|l| l.contains("ask finished")).collect();
        assert_eq!(lines.len(), 1, "expected one timing line:\n{text}");
        lines[0]
    }

    #[tokio::test]
    async fn every_ask_ends_in_one_timing_line_that_holds_no_prompt_and_no_answer() {
        // The line exists to measure "the responses are extremely slow" on the user's own
        // Mac: when the provider accepted, when text first arrived, when it ended, and in
        // how many pieces. It lands in a file a user may attach to a bug report, so it
        // carries times and counts and never words (AGENTS.md §1.4).
        let (logs, _guard) =
            crate::diagnostics::test_logs::capture_until_dropped(tracing::Level::INFO);
        let transport = FakeTransport::new();
        transport.push(FakeHttpResponse::ok(vec!["ANSWER-ONE ", "ANSWER-TWO"]));
        let request = HttpRequestSpec {
            body: Some(b"{\"contents\":\"PROMPT-TEXT\"}".to_vec()),
            ..spec()
        };

        let (tx, mut rx) = mpsc::channel(8);
        stream_completion(
            Ask::start("gemini", "gemini-timing-test"),
            &transport,
            request,
            Box::new(EchoParser { terminate: true }),
            &tx,
        )
        .await
        .unwrap();
        drop(tx);
        drain(&mut rx).await;

        let text = logs.text();
        let line = timing_line(&text);
        for field in [
            r#"provider="gemini""#,
            r#"model="gemini-timing-test""#,
            "headers_ms=",
            "first_text_ms=",
            "total_ms=",
            "chunks=2",
            r#"outcome="done""#,
            "step_downs=0",
        ] {
            assert!(line.contains(field), "no {field} in: {line}");
        }
        // An ask with one request has no stages to name.
        assert!(!line.contains("stage="), "{line}");
        assert!(
            !text.contains("PROMPT-TEXT") && !text.contains("ANSWER-"),
            "the prompt or the answer reached the log:\n{text}"
        );
    }

    #[test]
    fn a_refusal_of_tools_is_told_from_every_other_refusal_by_its_words() {
        for refused in [
            "registry.ollama.ai/library/gemma:2b does not support tools",
            "This model doesn't support tool use.",
            "Function calling is not enabled for models/gemma-3-27b-it",
            "Unrecognized request argument supplied: tools",
            "tools param requires --jinja flag",
            "\"auto\" tool choice requires --enable-auto-tool-choice and --tool-call-parser to be set",
            "Tool use is not supported for this model",
            "The model `llama-3.1-8b` does not support function calling",
        ] {
            assert!(tools_unsupported(refused), "{refused}");
        }
        for other in [
            "This model's maximum context length is 8192 tokens",
            "Invalid 'tools[0].function.name': string does not match pattern '^[a-zA-Z0-9_-]+$'",
            "messages.2: `tool_use` ids were found without `tool_result` blocks immediately after",
            "API key not valid. Please pass a valid API key.",
            "The value for maxTokens exceeds the model's limit",
            "Unrecognized request argument supplied: reasoning_effort",
        ] {
            assert!(!tools_unsupported(other), "{other}");
        }
    }

    #[tokio::test]
    async fn a_refusal_of_anything_but_tools_never_drops_the_tools() {
        let transport = FakeTransport::new();
        transport.push(FakeHttpResponse::error(400, r#"{"error":{"message":"maximum context length is 8192 tokens"}}"#));
        transport.push(FakeHttpResponse::error(400, r#"{"error":{"message":"maximum context length is 8192 tokens"}}"#));
        transport.push(FakeHttpResponse::ok(vec!["answer"]));
        let stages = vec![
            Stage { name: "thinking low", spec: spec(), drops_tools: false },
            Stage { name: "no thinking", spec: spec(), drops_tools: false },
            Stage { name: "no tools", spec: spec(), drops_tools: true },
        ];
        let (tx, _rx) = mpsc::channel(8);
        let err = stream_completion_in_stages(
            Ask::start("compatible", "context-refusal-test"),
            &transport,
            stages,
            Box::new(EchoParser { terminate: true }),
            &tx,
        )
        .await
        .unwrap_err();
        assert_eq!(err.status(), Some(400));
        assert_eq!(transport.sent().len(), 2, "down the thinking ladder, never to the stage without tools");
    }

    #[tokio::test]
    async fn a_refusal_of_tools_goes_straight_to_the_stage_without_them() {
        let transport = FakeTransport::new();
        transport.push(FakeHttpResponse::error(400, r#"{"error":"registry.ollama.ai/library/gemma:2b does not support tools"}"#));
        transport.push(FakeHttpResponse::ok(vec!["answer"]));
        let with = HttpRequestSpec { url: "https://example.test/with".into(), ..spec() };
        let without = HttpRequestSpec { url: "https://example.test/without".into(), ..spec() };
        let stages = vec![
            Stage { name: "thinking low", spec: with.clone(), drops_tools: false },
            Stage { name: "no thinking", spec: with, drops_tools: false },
            Stage { name: "no tools", spec: without, drops_tools: true },
        ];
        let (tx, mut rx) = mpsc::channel(8);
        stream_completion_in_stages(
            Ask::start("compatible", "tools-refusal-test"),
            &transport,
            stages,
            Box::new(EchoParser { terminate: true }),
            &tx,
        )
        .await
        .unwrap();
        drop(tx);
        drain(&mut rx).await;
        let urls: Vec<String> = transport.sent().iter().map(|r| r.url.clone()).collect();
        assert_eq!(urls, ["https://example.test/with", "https://example.test/without"]);
    }

    #[tokio::test]
    async fn an_arn_in_the_logs_keeps_its_account_out() {
        // Review finding 6. A Bedrock application inference profile is invoked by its ARN, and
        // `model=` is logged at info — the shipped log, the one a user attaches to a report —
        // in the timing line and in the step-down lines. The account segment is the part that
        // identifies someone.
        const ARN: &str = "arn:aws:bedrock:us-east-1:111122223333:application-inference-profile/abc123";
        let (logs, _guard) =
            crate::diagnostics::test_logs::capture_until_dropped(tracing::Level::INFO);
        let transport = FakeTransport::new();
        transport.push(FakeHttpResponse::error(400, r#"{"message":"cap refused"}"#));
        transport.push(FakeHttpResponse::ok(vec!["answer"]));
        let stages = vec![
            Stage { name: "first", spec: spec(), drops_tools: false },
            Stage { name: "second", spec: spec(), drops_tools: false },
        ];

        let (tx, mut rx) = mpsc::channel(8);
        stream_completion_in_stages(
            Ask::start("bedrock", ARN),
            &transport,
            stages,
            Box::new(EchoParser { terminate: true }),
            &tx,
        )
        .await
        .unwrap();
        drop(tx);
        drain(&mut rx).await;

        let text = logs.text();
        assert!(!text.contains("111122223333"), "the account reached the log:\n{text}");
        assert!(timing_line(&text).contains("arn:aws:bedrock:us-east-1:…:application-inference-profile/abc123"));
        assert!(text.contains("refused at this stage"), "the step-down line was checked too:\n{text}");
    }

    #[tokio::test]
    async fn a_refused_ask_is_timed_as_an_error_with_no_header_time() {
        // A rejection is returned, not streamed, so no `Error` event says how it ended —
        // and the provider never accepted it, so a header time would be invented.
        let (logs, _guard) =
            crate::diagnostics::test_logs::capture_until_dropped(tracing::Level::INFO);
        let transport = FakeTransport::new();
        transport.push(FakeHttpResponse::error(401, r#"{"error":{"message":"bad key"}}"#));

        let (tx, _rx) = mpsc::channel(4);
        stream_completion(
            Ask::start("anthropic", "test-model"),
            &transport,
            spec(),
            Box::new(EchoParser { terminate: true }),
            &tx,
        )
        .await
        .unwrap_err();

        let text = logs.text();
        let line = timing_line(&text);
        assert!(line.contains(r#"outcome="error""#), "{line}");
        assert!(!line.contains("headers_ms") && !line.contains("first_text_ms"), "{line}");
        assert!(line.contains("chunks=0"), "{line}");
    }

    // ── The turn is alive while nothing is text ─────────────────────────

    #[test]
    fn a_heartbeat_goes_at_most_once_a_second() {
        let at = std::time::Instant::now();
        let ms = std::time::Duration::from_millis;
        assert!(!heartbeat_due(at, at), "at once");
        assert!(!heartbeat_due(at, at + ms(999)));
        assert!(heartbeat_due(at, at + ms(1_000)));
        assert!(heartbeat_due(at, at + ms(60_000)));
    }

    /// Everything a request sent to `tx`, once it has finished.
    async fn drained(mut rx: mpsc::Receiver<StreamEvent>) -> Vec<StreamEvent> {
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event);
        }
        events
    }

    /// One SSE frame of an OpenAI-shaped delta.
    fn frame(field: &str, text: &str) -> Vec<u8> {
        format!("data: {{\"choices\":[{{\"delta\":{{\"{field}\":\"{text}\"}}}}]}}\n\n").into_bytes()
    }

    /// LM Studio, Ollama, DeepSeek and OpenRouter stream a reasoning model's thinking as
    /// `delta.reasoning_content` / `delta.reasoning` frames, which this surface does not draw, so
    /// nothing reached the panel while the model thought — and the panel cancels a turn it hears
    /// nothing from for three minutes. Any frame now says the turn is alive, at most once a second,
    /// and none of it is text.
    #[tokio::test]
    async fn a_model_that_thinks_for_seconds_is_heard_from_once_a_second_and_never_as_text() {
        struct Thinking;

        #[async_trait]
        impl HttpTransport for Thinking {
            async fn send_http_request(&self, _req: HttpRequestSpec) -> std::result::Result<HttpResponse, String> {
                let frames = futures_util::stream::unfold(0u32, |n| async move {
                    match n {
                        0..24 => {
                            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                            let field = if n % 2 == 0 { "reasoning_content" } else { "reasoning" };
                            Some((Ok(frame(field, "hmm")), n + 1))
                        }
                        24 => {
                            let mut last = frame("content", "the answer");
                            last.extend_from_slice(b"data: [DONE]\n\n");
                            Some((Ok(last), n + 1))
                        }
                        _ => None,
                    }
                });
                Ok(HttpResponse { status: 200, headers: Vec::new(), body: Box::pin(frames) })
            }
        }

        let (tx, rx) = mpsc::channel(64);
        stream_completion(
            Ask::start("compatible", "deepseek-r1"),
            &Thinking,
            spec(),
            Box::new(crate::ai::openai::OpenAiParser::new()),
            &tx,
        )
        .await
        .unwrap();
        drop(tx);
        let events = drained(rx).await;

        let alive = events.iter().filter(|e| **e == StreamEvent::Alive).count();
        assert!((2..=3).contains(&alive), "2.4 s of thinking is two or three heartbeats: {events:?}");
        assert_eq!(
            events.iter().filter(|e| **e != StreamEvent::Alive).cloned().collect::<Vec<_>>(),
            [StreamEvent::Delta("the answer".into()), StreamEvent::Done { usage: None }],
            "the thinking became text, or the answer was lost"
        );
    }

    /// A request refused for being busy is sent again, and a 400 sends the next stage down (Gemini's
    /// `thinkingConfig`) — each request waiting up to a minute for its headers, with the panel
    /// hearing nothing until one was accepted. A turn being asked again says so.
    #[tokio::test]
    async fn a_turn_being_asked_again_is_heard_from_before_its_answer() {
        struct SlowRefusal {
            status: u16,
            calls: std::sync::atomic::AtomicUsize,
        }

        #[async_trait]
        impl HttpTransport for SlowRefusal {
            async fn send_http_request(&self, _req: HttpRequestSpec) -> std::result::Result<HttpResponse, String> {
                let body = if self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
                    return Ok(HttpResponse {
                        status: self.status,
                        headers: Vec::new(),
                        body: Box::pin(futures_util::stream::iter(vec![Ok(
                            br#"{"error":{"message":"not now"}}"#.to_vec(),
                        )])),
                    });
                } else {
                    let mut answer = frame("content", "answered");
                    answer.extend_from_slice(b"data: [DONE]\n\n");
                    answer
                };
                Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: Box::pin(futures_util::stream::iter(vec![Ok(body)])),
                })
            }
        }

        for (status, model) in [(503, "heard-after-a-busy-retry"), (400, "heard-after-a-step-down")] {
            let transport = SlowRefusal { status, calls: std::sync::atomic::AtomicUsize::new(0) };
            let stages = vec![
                Stage { name: "thinkingLevel LOW", spec: spec(), drops_tools: false },
                Stage { name: "no thinkingConfig", spec: spec(), drops_tools: false },
            ];
            let (tx, rx) = mpsc::channel(64);
            stream_completion_in_stages(
                Ask::start("gemini", model),
                &transport,
                stages,
                Box::new(crate::ai::openai::OpenAiParser::new()),
                &tx,
            )
            .await
            .unwrap();
            drop(tx);
            let events = drained(rx).await;
            assert_eq!(
                events,
                [StreamEvent::Alive, StreamEvent::Delta("answered".into()), StreamEvent::Done { usage: None }],
                "{status}: the panel heard nothing while the ask was sent again"
            );
        }
    }

    #[tokio::test]
    async fn an_ask_dropped_mid_answer_is_still_timed_as_cancelled() {
        // `AiService` cancels by dropping this future, so nothing after an `.await` runs.
        // The asks a slow model made the user give up on are the ones the measurement most
        // needs, so the line has to survive the drop.
        use futures_util::StreamExt;

        struct Hanging;

        #[async_trait]
        impl HttpTransport for Hanging {
            async fn send_http_request(
                &self,
                _req: HttpRequestSpec,
            ) -> std::result::Result<HttpResponse, String> {
                let first = futures_util::stream::iter(vec![Ok(b"partial".to_vec())]);
                let body: ByteStream = Box::pin(first.chain(futures_util::stream::pending()));
                Ok(HttpResponse { status: 200, headers: Vec::new(), body })
            }
        }

        let (logs, _guard) =
            crate::diagnostics::test_logs::capture_until_dropped(tracing::Level::INFO);
        let (tx, mut rx) = mpsc::channel(8);
        {
            let ask = stream_completion(
                Ask::start("openai", "test-model"),
                &Hanging,
                spec(),
                Box::new(EchoParser { terminate: true }),
                &tx,
            );
            tokio::pin!(ask);
            tokio::select! {
                _ = &mut ask => panic!("a body that never ends cannot finish"),
                first = rx.recv() => assert_eq!(first, Some(StreamEvent::Delta("partial".into()))),
            }
        }

        let text = logs.text();
        let line = timing_line(&text);
        assert!(line.contains(r#"outcome="cancelled""#), "{line}");
        assert!(line.contains("chunks=1") && line.contains("first_text_ms="), "{line}");
    }

    // ── Value types ──────────────────────────────────────────────────────

    #[test]
    fn role_db_and_wire_representations_agree() {
        // `as_str` lands in messages.role and on the OpenAI/Anthropic wire;
        // serde lands in the IPC payload. A disagreement would reload a
        // conversation with the turns attributed to the wrong speaker.
        for role in Role::ALL {
            let via_serde = serde_json::to_value(role).unwrap();
            assert_eq!(via_serde.as_str().unwrap(), role.as_str(), "{role:?}");
            assert_eq!(Role::from_str_opt(role.as_str()), Some(*role));
        }
        assert_eq!(Role::from_str_opt("wizard"), None);
    }

    #[test]
    fn a_system_prompt_is_hoisted_out_of_the_message_list() {
        // Anthropic and Gemini reject a system turn inside the message list, so
        // three of the four request builders need it separated.
        let req = CompletionRequest {
            system: Some("Be terse.".into()),
            ..CompletionRequest::new(
                "c",
                "m",
                vec![
                    Message::system("Answer in French."),
                    Message::user("hello"),
                    Message::assistant("bonjour"),
                ],
            )
        };

        assert_eq!(
            req.effective_system().as_deref(),
            Some("Be terse.\n\nAnswer in French.")
        );
        let dialogue: Vec<Role> = req.dialogue().map(|m| m.role).collect();
        assert_eq!(dialogue, vec![Role::User, Role::Assistant]);
    }

    #[test]
    fn a_request_with_no_system_prompt_reports_none_rather_than_an_empty_string() {
        // An empty system string is not the same as no system field: some
        // providers reject the former.
        let req = CompletionRequest::new("c", "m", vec![Message::user("hi")]);
        assert_eq!(req.effective_system(), None);
        assert_eq!(req.max_tokens, DEFAULT_MAX_TOKENS);
    }

    #[test]
    fn only_done_and_error_end_a_stream() {
        assert!(!StreamEvent::Delta("x".into()).is_terminal());
        assert!(StreamEvent::Done { usage: None }.is_terminal());
        assert!(StreamEvent::Error {
            message: "x".into(),
            status: None
        }
        .is_terminal());
    }

    #[test]
    fn model_info_carries_the_local_flag_the_ui_badges() {
        // Spec §8.2: "nothing leaves this machine" is a property worth seeing.
        let model = ModelInfo {
            id: "llama3.2".into(),
            display_name: "llama3.2".into(),
            provider: "compatible".into(),
            local: true,
            context_window: Some(131_072),
        };
        let json = serde_json::to_value(&model).unwrap();

        assert_eq!(json["local"], true);
        assert_eq!(json["contextWindow"], 131_072);
        assert_eq!(json["displayName"], "llama3.2");
    }

    #[test]
    fn usage_serialises_camel_case_for_the_ipc_payload() {
        let json = serde_json::to_value(Usage {
            input_tokens: 12,
            output_tokens: 34,
        })
        .unwrap();

        assert_eq!(json["inputTokens"], 12);
        assert_eq!(json["outputTokens"], 34);
    }

    /// Properties over generated streams, run by every `cargo test`. The `ai_stream` and
    /// `json_scanner` fuzz targets in `src-tauri/fuzz/` hold the same claims for longer.
    mod properties {
        use super::*;
        use proptest::prelude::*;

        fn sse_frames(pieces: &[&[u8]]) -> Vec<SseFrame> {
            let mut sse = SseBuffer::new();
            let mut out: Vec<SseFrame> = pieces.iter().flat_map(|p| sse.push(p)).collect();
            out.extend(sse.finish());
            out
        }

        fn objects(pieces: &[&[u8]]) -> (Vec<String>, bool) {
            let mut scanner = JsonObjectScanner::new();
            let out = pieces.iter().flat_map(|p| scanner.push(p)).collect();
            (out, scanner.has_incomplete_object())
        }

        proptest! {
            #[test]
            fn sse_frames_do_not_depend_on_where_the_bytes_were_cut(bytes in proptest::collection::vec(any::<u8>(), 0..300)) {
                // One byte at a time is every boundary at once.
                let whole = sse_frames(&[&bytes]);
                prop_assert_eq!(&whole, &sse_frames(&bytes.chunks(1).collect::<Vec<_>>()));
                // Rewriting the line endings means the same only where the input has none but LF:
                // a `\r` already there is a line break of its own.
                if !bytes.contains(&b'\r') {
                    let crlf: Vec<u8> = bytes.iter().flat_map(|b| if *b == b'\n' { vec![b'\r', b'\n'] } else { vec![*b] }).collect();
                    prop_assert_eq!(&whole, &sse_frames(&crlf.chunks(1).collect::<Vec<_>>()), "CRLF framing is LF framing");
                    let cr: Vec<u8> = bytes.iter().map(|b| if *b == b'\n' { b'\r' } else { *b }).collect();
                    prop_assert_eq!(whole, sse_frames(&cr.chunks(1).collect::<Vec<_>>()), "CR framing is LF framing");
                }
            }

            #[test]
            fn json_scanner_output_does_not_depend_on_where_the_bytes_were_cut(bytes in proptest::collection::vec(any::<u8>(), 0..300)) {
                prop_assert_eq!(objects(&[&bytes]), objects(&bytes.chunks(1).collect::<Vec<_>>()));
            }

            #[test]
            fn json_scanner_hands_back_each_object_of_an_array_exactly(
                maps in proptest::collection::vec(
                    proptest::collection::btree_map("[a-z{}\"\\\\]{0,6}", "[a-z{}\"\\\\ \n]{0,8}", 0..4),
                    0..5,
                ),
            ) {
                // Gemini's stream: braces and quotes inside strings are where a brace counter breaks.
                let texts: Vec<String> = maps.iter().map(|m| serde_json::to_string(m).unwrap()).collect();
                let stream = format!("[{}]", texts.join(",\r\n"));
                let (found, open) = objects(&stream.as_bytes().chunks(3).collect::<Vec<_>>());
                prop_assert_eq!(found, texts);
                prop_assert!(!open);
            }

            #[test]
            fn a_logged_url_never_carries_its_password_or_its_query(
                user in "[a-z]{1,8}",
                secret in "[A-Z][0-9][A-Za-z0-9]{4,10}",
                // A port reqwest could connect to: one past 65535 is a URL nothing sends.
                host in "[a-z]{1,8}(\\.[a-z]{2,5})?(:[1-9][0-9]{1,3})?",
                path in "(/[a-z]{0,6}){0,3}",
                query in "[a-z]{1,6}=[A-Z0-9]{6,12}",
            ) {
                // `ai.compatibleBaseUrl` is free text and gets handed URLs carrying both.
                let url = format!("https://{user}:{secret}@{host}{path}?{query}#frag");
                let logged = redacted_url(&url);
                prop_assert!(!logged.contains(&secret), "{} → {}", url, logged);
                prop_assert!(!logged.contains(&query), "{} → {}", url, logged);
                // The host as the URL parser reads it, which is what the log should name: a default
                // port (`:443` on https) is dropped by the parser, so `a:443` is logged as `a`.
                let parsed = url::Url::parse(&url).expect("the generator makes parseable URLs");
                let shown = match parsed.port() {
                    Some(port) => format!("{}:{port}", parsed.host_str().unwrap_or_default()),
                    None => parsed.host_str().unwrap_or_default().to_owned(),
                };
                prop_assert!(logged.contains(&shown), "{} → {}", url, logged);
            }
        }
    }
}
