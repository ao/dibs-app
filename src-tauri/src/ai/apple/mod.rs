//! Apple's on-device model as an Ask provider — `ProviderId::Apple`, the one that needs no key,
//! no account and no network (DIBS-140), and the one Ask is on with by default where it can run
//! (the owner's decision, 2026-10-28; `ai::on_device` makes it).
//!
//! ## The pieces
//!
//! | Where | Holds |
//! |---|---|
//! | this file | availability and its reasons, the native seam ([`OnDeviceModel`], [`OnDeviceStream`]), the readable copy for every way it can fail, and the provider ([`Apple`]) |
//! | `apple/differ.rs` | FoundationModels' snapshots turned into Ask's deltas |
//! | `apple/budget.rs` | the question fitted into the model's ~4,096-token window |
//! | `apple/fake.rs` | a scripted model, for every availability reason and every chaos case |
//! | `platform/macos/native/fm.rs` | the real seam, over `swift/DibsNative/FoundationModels.swift` |
//!
//! ## What it does not do, on purpose
//!
//! - **No model-driven tools in v1.** The on-device model's tool calling would put a
//!   4,096-token model in charge of what is looked up. Instead `AiService` runs the offline
//!   calculators — and the look-ups, only with `ai.tools` on — *before* sending, shows them as
//!   tool cards, and puts what they found in the prompt ([`AiProvider::calls_tools`] is false
//!   here; `service::AiService::presend`).
//! - **Only the on-device model.** Apple's off-device server model is never named in Rust or
//!   in Swift (`tests/architecture.rs` refuses its name in the bridge), and no macOS 27-only API
//!   is used: everything the bridge calls is `@available(macOS 26.0, *)`.
//!
//! ## Cancel on drop
//!
//! `AiService` cancels a turn by dropping its future. The stream is held by a guard whose `Drop`
//! cancels it at the bridge ([`CancelOnDrop`]), so ⎋, a second question and a closing panel all
//! stop the model, and the bridge's slot for the stream is released however the turn ended.

pub mod budget;
pub mod differ;
pub mod fake;

use super::provider::{
    AiError, AiProvider, Ask, CompletionRequest, Message, ModelInfo, Result, StreamEvent, MAX_ANSWER_BYTES,
};
use async_trait::async_trait;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// The provider id: the `ai.defaultProvider` variant and the `conversations.provider` column. No
/// keychain account is ever read under it — the model needs no key.
pub const ID: &str = "apple";
/// What the provider is called in front of a human.
pub const DISPLAY_NAME: &str = "Apple on-device";
/// The one model it offers.
pub const MODEL_ID: &str = "apple-on-device";
pub const MODEL_NAME: &str = "Apple on-device model";

// ─── Availability ────────────────────────────────────────────────────────────

/// Whether the on-device model can answer on this Mac, and why not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Availability {
    Available,
    Unavailable(Reason),
}

/// Why the model cannot answer. The first three are Apple's own
/// (`SystemLanguageModel.Availability.UnavailableReason`); the rest are Dibs's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    /// An Intel Mac, or Apple silicon Apple Intelligence does not support.
    DeviceNotEligible,
    /// Apple Intelligence is switched off in System Settings.
    AppleIntelligenceNotEnabled,
    /// The model is still downloading, or being updated.
    ModelNotReady,
    /// Before macOS 26, which is where FoundationModels begins.
    OsTooOld,
    /// This build has no bridge to the model: a non-macOS build, or an SDK without FoundationModels.
    NotBuilt,
    /// A reason newer than this file, or the bridge could not be asked — its words.
    Other(String),
}

impl Availability {
    /// From the bridge's answer (`{"available":…,"reason":…}`).
    pub fn from_bridge(available: bool, reason: Option<&str>) -> Self {
        if available {
            return Availability::Available;
        }
        Availability::Unavailable(Reason::from_word(reason.unwrap_or("unknown")))
    }

    pub fn is_available(&self) -> bool {
        matches!(self, Availability::Available)
    }

    pub fn reason(&self) -> Option<&Reason> {
        match self {
            Availability::Available => None,
            Availability::Unavailable(reason) => Some(reason),
        }
    }
}

impl Reason {
    pub fn from_word(word: &str) -> Self {
        match word {
            "deviceNotEligible" => Reason::DeviceNotEligible,
            "appleIntelligenceNotEnabled" => Reason::AppleIntelligenceNotEnabled,
            "modelNotReady" => Reason::ModelNotReady,
            "osTooOld" => Reason::OsTooOld,
            "notBuilt" => Reason::NotBuilt,
            other => Reason::Other(other.to_owned()),
        }
    }

    /// The word the bridge and the webview use.
    pub fn word(&self) -> &str {
        match self {
            Reason::DeviceNotEligible => "deviceNotEligible",
            Reason::AppleIntelligenceNotEnabled => "appleIntelligenceNotEnabled",
            Reason::ModelNotReady => "modelNotReady",
            Reason::OsTooOld => "osTooOld",
            Reason::NotBuilt => "notBuilt",
            Reason::Other(_) => "unknown",
        }
    }

    /// Whether this can change while Dibs runs — the user turning Apple Intelligence on, a
    /// download finishing — and so is worth watching (`ai::on_device`). A Mac does not become
    /// eligible, and an OS does not update, under a running process.
    pub fn can_change(&self) -> bool {
        matches!(self, Reason::AppleIntelligenceNotEnabled | Reason::ModelNotReady | Reason::Other(_))
    }

    /// One sentence for a provider row and a refused question (`ProviderStatus::endpoint_objection`,
    /// [`AiError::Unavailable`]): what is wrong and, where the user can fix it, where.
    pub fn objection(&self) -> String {
        match self {
            Reason::AppleIntelligenceNotEnabled => {
                "Apple Intelligence is off. Turn it on in System Settings › Apple Intelligence & Siri.".to_owned()
            }
            Reason::ModelNotReady => {
                "Apple's model is still downloading; it answers when the download finishes.".to_owned()
            }
            Reason::DeviceNotEligible => "This Mac can't run Apple's on-device model.".to_owned(),
            Reason::OsTooOld => "Apple's on-device model needs macOS 26 or later.".to_owned(),
            Reason::NotBuilt => "This build of Dibs has no on-device model.".to_owned(),
            Reason::Other(words) => format!("Apple's on-device model isn't available (macOS said: {words})."),
        }
    }
}

// ─── The native seam ─────────────────────────────────────────────────────────

/// One generation, fitted (`budget::fit`): what crosses the bridge.
#[derive(Debug, Clone, PartialEq)]
pub struct Generation {
    pub instructions: String,
    pub prompt: String,
    /// `maximumResponseTokens`, or `None` for none: a Mac that cannot count tokens (before macOS
    /// 26.4) is given no cap, so that how the answer ended says whether it finished — a normal end,
    /// or the framework's error for running out of window ([`Apple::complete`]).
    pub max_response_tokens: Option<usize>,
    pub temperature: Option<f64>,
    /// Streamed (`streamResponse`), or answered whole (`respond(to:)`) — the one retry after
    /// macOS rate-limited a stream ([`FailureKind::RateLimited`]).
    pub stream: bool,
}

/// How a generation failed, in Apple's terms (`LanguageModelSession.GenerationError`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    /// The prompt did not fit after all (`exceededContextWindowSize`).
    ContextWindow,
    /// The model went away — Apple Intelligence switched off mid-answer, an update (`assetsUnavailable`).
    AssetsUnavailable,
    /// Apple's safety rules stopped it (`guardrailViolation`).
    Guardrail,
    /// The model declined (`refusal`).
    Refusal,
    /// `unsupportedLanguageOrLocale`.
    UnsupportedLanguage,
    /// macOS is limiting how often the model answers (`rateLimited`).
    RateLimited,
    /// Another answer is under way in the same session (`concurrentRequests`).
    ConcurrentRequests,
    /// The model is unavailable at start — the bridge re-checks.
    Unavailable,
    /// Cancelled at the bridge.
    Cancelled,
    /// Anything else, with the framework's words.
    Other,
}

impl FailureKind {
    pub fn from_word(word: &str) -> Self {
        match word {
            "exceededContextWindowSize" => FailureKind::ContextWindow,
            "assetsUnavailable" => FailureKind::AssetsUnavailable,
            "guardrailViolation" => FailureKind::Guardrail,
            "refusal" => FailureKind::Refusal,
            "unsupportedLanguageOrLocale" => FailureKind::UnsupportedLanguage,
            "rateLimited" => FailureKind::RateLimited,
            "concurrentRequests" => FailureKind::ConcurrentRequests,
            "unavailable" => FailureKind::Unavailable,
            "cancelled" => FailureKind::Cancelled,
            _ => FailureKind::Other,
        }
    }
}

/// A failure, with whatever the framework said (shown only for [`FailureKind::Other`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub kind: FailureKind,
    pub detail: String,
}

impl Failure {
    pub fn new(kind: FailureKind, detail: impl Into<String>) -> Self {
        Self { kind, detail: detail.into() }
    }

    /// What the user reads.
    pub fn sentence(&self) -> String {
        match self.kind {
            FailureKind::ContextWindow => "That was too long for Apple's on-device model, which reads about 4,000 \
                tokens at once. Ask about less text, or choose another provider in Settings › Ask."
                .to_owned(),
            FailureKind::AssetsUnavailable => "Apple's on-device model stopped being available while it answered — \
                Apple Intelligence may have been turned off, or its model is updating. Try again shortly."
                .to_owned(),
            FailureKind::Guardrail => "Apple's on-device model would not answer this: Apple's safety rules stopped \
                it. Rephrase it, or choose another provider in Settings › Ask."
                .to_owned(),
            FailureKind::Refusal => "Apple's on-device model declined to answer this. Rephrase it, or choose \
                another provider in Settings › Ask."
                .to_owned(),
            FailureKind::UnsupportedLanguage => "Apple's on-device model doesn't support this language yet. \
                Choose another provider in Settings › Ask for it."
                .to_owned(),
            FailureKind::RateLimited => "Apple's on-device model is busy — macOS limits how often it answers. \
                Try again in a moment."
                .to_owned(),
            FailureKind::ConcurrentRequests => "Apple's on-device model is already answering. Try again when it \
                has finished."
                .to_owned(),
            FailureKind::Unavailable => {
                if self.detail.is_empty() {
                    "Apple's on-device model isn't available right now.".to_owned()
                } else {
                    Reason::from_word(&self.detail).objection()
                }
            }
            FailureKind::Cancelled => "Apple's on-device model stopped before it finished.".to_owned(),
            FailureKind::Other => {
                let words = super::provider::readable(&self.detail, 300);
                if words.is_empty() {
                    "Apple's on-device model could not answer.".to_owned()
                } else {
                    format!("Apple's on-device model could not answer (macOS said: {words}).")
                }
            }
        }
    }
}

/// One step of a stream, as [`OnDeviceStream::next`] hands it over.
#[derive(Debug, Clone, PartialEq)]
pub enum Piece {
    /// Nothing new within the wait.
    Pending,
    /// The answer so far is the first `base` bytes of the last one, then `text` (`differ::encode`).
    Snapshot { base: usize, text: String },
    /// The model finished.
    Done,
    Failed(Failure),
}

/// Apple's on-device model — the real one in `platform::macos::native::fm`, a [`fake::FakeOnDevice`]
/// in tests, and [`NotBuilt`] wherever there is no bridge.
pub trait OnDeviceModel: Send + Sync {
    /// Asked fresh each time: a property read, no model loaded. Cheap, but a framework call, so
    /// async callers make it on the blocking pool.
    fn availability(&self) -> Availability;

    /// Start generating. Returns at once; the answer arrives through [`OnDeviceStream::next`].
    fn start(&self, generation: &Generation) -> std::result::Result<Arc<dyn OnDeviceStream>, Failure>;

    /// How many tokens `text` is to the model itself — `SystemLanguageModel.tokenCount(for:)`,
    /// macOS 26.4 and later — or `None` where it cannot be asked. Blocks; called on the blocking
    /// pool, and only for an answer the estimate puts at its cap (`Apple::read`).
    fn token_count(&self, _text: &str) -> Option<usize> {
        None
    }

    /// Whether [`Self::token_count`] can answer here at all — macOS 26.4 and later. Decides how an
    /// answer's end is read (`Apple::complete`). Must not block.
    fn counts_tokens(&self) -> bool {
        false
    }
}

/// One generation under way. Both methods take `&self` and are safe from any thread: a cancel
/// arrives from the turn's drop while a `next` may be waiting on the blocking pool.
pub trait OnDeviceStream: Send + Sync {
    /// The next piece, waiting at most `wait` for one. Blocks; called on the blocking pool.
    fn next(&self, wait: Duration) -> Piece;

    /// Stop generating and release the stream. Idempotent, and called once the turn is over
    /// however it ended — after a finished answer it only releases.
    fn cancel(&self);
}

/// The model wherever there is no bridge to it: always unavailable, never started.
pub struct NotBuilt;

impl OnDeviceModel for NotBuilt {
    fn availability(&self) -> Availability {
        Availability::Unavailable(Reason::NotBuilt)
    }

    fn start(&self, _generation: &Generation) -> std::result::Result<Arc<dyn OnDeviceStream>, Failure> {
        Err(Failure::new(FailureKind::Unavailable, "notBuilt"))
    }
}

/// This Mac's model: the Swift bridge on macOS, [`NotBuilt`] elsewhere.
pub fn system_model() -> Arc<dyn OnDeviceModel> {
    #[cfg(target_os = "macos")]
    {
        Arc::new(crate::platform::macos::native::fm::MacOnDeviceModel)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Arc::new(NotBuilt)
    }
}

/// The model's availability, asked on the blocking pool.
pub async fn availability_of(model: &Arc<dyn OnDeviceModel>) -> Availability {
    let model = model.clone();
    tokio::task::spawn_blocking(move || model.availability())
        .await
        .unwrap_or_else(|e| Availability::Unavailable(Reason::Other(format!("the check did not finish: {e}"))))
}

/// What the model list shows for it.
pub fn model_info() -> ModelInfo {
    ModelInfo {
        id: MODEL_ID.to_owned(),
        display_name: MODEL_NAME.to_owned(),
        provider: ID.to_owned(),
        local: true,
        context_window: Some(budget::CONTEXT_TOKENS as u32),
    }
}

// ─── The provider ────────────────────────────────────────────────────────────

/// How long one wait at the bridge lasts, and how long the model may go without producing
/// anything before the turn is given up.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Each `next` waits this long. Short, so a cancel or a heartbeat is never far away.
    pub poll: Duration,
    /// No new text for this long ends the turn with a sentence. Generous: a cold model can take
    /// several seconds to start, and the panel's own watchdog is three minutes.
    pub stall: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self { poll: Duration::from_millis(250), stall: Duration::from_secs(90) }
    }
}

/// Apple's on-device model, as Ask sees it.
pub struct Apple {
    model: Arc<dyn OnDeviceModel>,
    limits: Limits,
}

impl Apple {
    pub fn new(model: Arc<dyn OnDeviceModel>) -> Self {
        Self { model, limits: Limits::default() }
    }

    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }
}

/// The sentence a question gets when the model is not there.
pub fn unavailable(reason: &Reason) -> AiError {
    AiError::Unavailable { provider: ID.to_owned(), message: reason.objection() }
}

/// Cancels the stream at the bridge when the turn is over — dropped, finished or failed.
struct CancelOnDrop(Arc<dyn OnDeviceStream>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// How one stream ended, for [`Apple::complete`]'s retries — each made at most once.
enum Ended {
    /// A terminal event went to the panel, or the receiver is gone (⎋).
    Over,
    /// The model said the prompt was too long before showing anything: worth one more try,
    /// fitted into less.
    TooLongBeforeAnyText,
    /// macOS rate-limited the stream before anything was shown: worth one more try, unstreamed.
    RateLimitedBeforeAnyText,
}

/// How close to its cap the model's own count may come before the answer is taken to have stopped
/// there: a cap's fiftieth and eight tokens, for the template `tokenCount(for:)` counts round a
/// prompt and for a text tokenized afresh coming out a little shorter than it was generated.
fn near_the_cap(count: usize, cap: usize) -> bool {
    count + cap / 50 + 8 >= cap
}

/// The card that says what Apple's model will not see of a question — earlier messages left out,
/// the end of the question, of what was attached or of the instructions — or `None` when all of
/// it fits. Made by `AiService` before sending, and again here when the model asks for less, so
/// the card is always about what was sent (`call_id` "pre/fit", which the panel replaces).
pub fn fit_card(fitted: &budget::Fitted, dialogue: &[Message], bare: bool) -> Option<super::tools::ToolCard> {
    use super::tools::{Policy, ToolCard, ToolPhase};
    if !fitted.cut && fitted.dropped_turns == 0 {
        return None;
    }
    let mut left_out: Vec<String> = Vec::new();
    match fitted.dropped_turns {
        0 => {}
        1 => left_out.push("1 earlier message".to_owned()),
        n => left_out.push(format!("{n} earlier messages")),
    }
    if fitted.cuts.question {
        left_out.push(if bare { "the end of the text" } else { "the end of the question" }.to_owned());
    }
    if fitted.cuts.attached {
        left_out.push("the end of what was attached".to_owned());
    }
    if fitted.cuts.instructions {
        left_out.push("the end of the instructions".to_owned());
    }
    // An earlier turn shortened to its share, with nothing left out whole.
    if left_out.is_empty() {
        left_out.push("the end of an earlier message".to_owned());
    }
    let parts = match left_out.as_slice() {
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
        [] => unreachable!("one part at least"),
    };
    let asked: usize = dialogue.iter().map(|m| m.content.chars().count()).sum();
    // The prompt can carry a frame of its own ("Earlier in this conversation:"), so what went is
    // never said to be more than what was asked.
    let went = fitted.prompt.chars().count().min(asked);
    let sentence = format!("Left out: {parts}. About {went} of {asked} characters went.");
    Some(ToolCard {
        call_id: "pre/fit".to_owned(),
        tool: "fit".to_owned(),
        policy: Policy::Auto,
        phase: ToolPhase::Done,
        summary: "Cut to fit Apple's on-device model, which reads about 4,000 tokens at once".to_owned(),
        outcome: Some(sentence),
        items: Vec::new(),
        preview: None,
        approval_id: None,
        sent: None,
    })
}

#[async_trait]
impl AiProvider for Apple {
    fn id(&self) -> &'static str {
        ID
    }

    /// No model-driven tools (the module comment): `AiService` runs them before sending.
    fn calls_tools(&self) -> bool {
        false
    }

    async fn models(&self) -> Result<Vec<ModelInfo>> {
        match availability_of(&self.model).await {
            Availability::Available => Ok(vec![model_info()]),
            Availability::Unavailable(reason) => Err(unavailable(&reason)),
        }
    }

    async fn complete_ai_request(&self, req: CompletionRequest, tx: mpsc::Sender<StreamEvent>) -> Result<()> {
        let mut ask = Ask::start(ID, &req.model);
        let result = self.answer(&req, &tx, &mut ask).await;
        ask.check(result)
    }
}

impl Apple {
    async fn answer(&self, req: &CompletionRequest, tx: &mpsc::Sender<StreamEvent>, ask: &mut Ask<'_>) -> Result<()> {
        // Asked per question, so a model that has gone away since the catalogue was read is a
        // sentence now rather than a stream that never starts.
        if let Availability::Unavailable(reason) = availability_of(&self.model).await {
            return Err(unavailable(&reason));
        }
        let system = req.effective_system();
        let dialogue: Vec<Message> = req.dialogue().cloned().collect();
        let mut scale = 1.0;
        let mut stream = true;
        // How an answer's end is read. FoundationModels stops an answer at `maximumResponseTokens`
        // without a word, as if it had finished; given no cap, it runs to its natural end or throws
        // `exceededContextWindowSize` when the window is full. So where the model's own count can
        // tell an answer stopped at the cap from one that finished there (macOS 26.4,
        // `reached_the_cap`), the cap is set; where it cannot, none is, and the end itself is the
        // answer: normal is finished, the error is cut short. The trade-off, on macOS 26.0–26.3: an
        // answer is not held to the room the fit left it, and a long one may run on to the end of
        // the window (about 4,000 tokens with the question) before it says so.
        let counts = self.model.counts_tokens();
        // Set when the model asked for less: the card `AiService` drew described the first fit.
        let mut refitted = false;
        loop {
            let fitted = if req.bare {
                budget::fit_bare(system.as_deref(), &dialogue, req.max_tokens, scale)
            } else {
                budget::fit(system.as_deref(), &dialogue, req.max_tokens, scale)
            };
            if fitted.cut || fitted.dropped_turns > 0 {
                tracing::info!(
                    dropped_turns = fitted.dropped_turns,
                    estimated_tokens = fitted.total_tokens(),
                    "the question was fitted to the on-device model's window"
                );
            }
            if std::mem::take(&mut refitted) {
                if let Some(card) = fit_card(&fitted, &dialogue, req.bare) {
                    ask.forward(tx, StreamEvent::Card(card)).await;
                }
            }
            let answer_room = counts.then_some(fitted.response_tokens);
            let generation = Generation {
                instructions: fitted.instructions,
                prompt: fitted.prompt,
                max_response_tokens: answer_room,
                temperature: req.temperature,
                stream,
            };
            let model = self.model.clone();
            // The guard is made on the blocking thread, the moment the stream exists: a turn
            // stopped while the start is under way drops this future, and tokio then drops the
            // finished task's output — the guard — which cancels the stream at the bridge. Made
            // here, after the await, a stop in that gap left the model generating, and its slot in
            // the bridge's table held, for good (found by `tests/chaos_on_device.rs`).
            let started = tokio::task::spawn_blocking(move || model.start(&generation).map(CancelOnDrop))
                .await
                .map_err(|e| Failure::new(FailureKind::Other, format!("the bridge did not start: {e}")))
                .and_then(|started| started);
            let started_stream = match started {
                Ok(stream) => stream,
                Err(failure) => {
                    return Err(AiError::Unavailable { provider: ID.to_owned(), message: failure.sentence() });
                }
            };
            ask.accepted();
            match self.read(started_stream, answer_room, tx, ask).await? {
                Ended::Over => return Ok(()),
                // Once: the estimate was low for this text, so the next fit takes less of it.
                Ended::TooLongBeforeAnyText if scale >= 1.0 => {
                    scale = 0.6;
                    refitted = true;
                    ask.heartbeat(tx).await;
                }
                Ended::TooLongBeforeAnyText => {
                    let failure = Failure::new(FailureKind::ContextWindow, "");
                    return Err(failed(failure, tx, ask).await);
                }
                // Once: FoundationModels limits a background app's streams and suggests
                // `respond(to:)`. Unmeasured — Apple Intelligence is off on the Mac this was
                // written on — so the log says when it happens.
                Ended::RateLimitedBeforeAnyText if stream => {
                    tracing::info!(provider = ID, "macOS rate-limited the stream; asking once more, unstreamed");
                    stream = false;
                    ask.heartbeat(tx).await;
                }
                Ended::RateLimitedBeforeAnyText => {
                    tracing::info!(provider = ID, "macOS rate-limited the unstreamed retry too");
                    let failure = Failure::new(FailureKind::RateLimited, "");
                    return Err(failed(failure, tx, ask).await);
                }
            }
        }
    }

    /// Pull the stream to its end, forwarding every new piece of text. `guard` — held until this
    /// returns — cancels the stream at the bridge however it returns, or when the future is
    /// dropped mid-wait.
    async fn read(&self, guard: CancelOnDrop, answer_room: Option<usize>, tx: &mpsc::Sender<StreamEvent>, ask: &mut Ask<'_>) -> Result<Ended> {
        let stream = guard.0.clone();
        let mut differ = differ::SnapshotDiffer::new();
        let mut progress = Instant::now();
        loop {
            let waiting = stream.clone();
            let wait = self.limits.poll;
            let piece = tokio::task::spawn_blocking(move || waiting.next(wait))
                .await
                .unwrap_or_else(|e| Piece::Failed(Failure::new(FailureKind::Other, format!("the bridge's reader stopped: {e}"))));
            match piece {
                Piece::Pending => {
                    if progress.elapsed() >= self.limits.stall {
                        let message = format!(
                            "Apple's on-device model stopped answering — nothing new in {} seconds. Try again.",
                            self.limits.stall.as_secs()
                        );
                        return Err(stop(message, "the model went silent past the stall limit", tx, ask).await);
                    }
                    // The model is thinking or loading: the panel hears the turn is alive.
                    if !ask.heartbeat(tx).await {
                        return Ok(Ended::Over);
                    }
                }
                Piece::Snapshot { base, text } => {
                    progress = Instant::now();
                    let delta = match differ.push(base, &text) {
                        Ok(delta) => delta,
                        Err(e) => {
                            let message = format!("Apple's on-device model sent an answer Dibs could not read ({e}).");
                            return Err(stop(message, "the bridge sent an edit that does not apply", tx, ask).await);
                        }
                    };
                    if differ.shown().len() > MAX_ANSWER_BYTES {
                        let message = format!(
                            "Apple's on-device model kept answering past {} MiB — far more than Dibs asked for — so \
                             Dibs stopped it; the answer so far is kept",
                            MAX_ANSWER_BYTES / (1024 * 1024)
                        );
                        return Err(stop(message, "the answer passed the ceiling", tx, ask).await);
                    }
                    let sent = if delta.is_empty() {
                        ask.heartbeat(tx).await
                    } else {
                        ask.forward(tx, StreamEvent::Delta(delta)).await
                    };
                    if !sent {
                        return Ok(Ended::Over);
                    }
                }
                Piece::Done => {
                    if differ.shown().trim().is_empty() {
                        let message = "Apple's on-device model finished without any text.".to_owned();
                        return Err(stop(message, "the model finished with no text", tx, ask).await);
                    }
                    if !differ.all_shown() {
                        // Shown text is never taken back (`differ`), so a model whose final answer
                        // rewrote it ends with the screen saying so rather than passing for whole.
                        let message = "Apple's on-device model revised its answer after part of it was shown, so \
                                       what is shown may not be its final answer. Ask again for a clean copy."
                            .to_owned();
                        return Err(stop(message, "the model rewrote text already shown", tx, ask).await);
                    }
                    // FoundationModels ends an answer that reaches `maximumResponseTokens` as if it
                    // had finished. An answer at the cap is taken to have been cut there, and said
                    // so — as a failure, so ↵ cannot paste half a rewrite over the text it was made
                    // from (`reached_the_cap`). With no cap set (`answer_room` `None`, a Mac that
                    // cannot count), a normal end is a finished answer.
                    let capped = match answer_room {
                        Some(room) => self.reached_the_cap(differ.shown(), room).await,
                        None => false,
                    };
                    if capped {
                        let message = "Apple's on-device model reached the most it writes at once, so the answer \
                                       may be cut short. ⌘C copies what is here; ask about less text for the rest."
                            .to_owned();
                        return Err(stop(message, "the answer reached the output cap", tx, ask).await);
                    }
                    ask.forward(tx, StreamEvent::Done { usage: None }).await;
                    return Ok(Ended::Over);
                }
                Piece::Failed(failure) => {
                    if failure.kind == FailureKind::ContextWindow && differ.shown().is_empty() {
                        return Ok(Ended::TooLongBeforeAnyText);
                    }
                    if failure.kind == FailureKind::RateLimited && differ.shown().is_empty() {
                        return Ok(Ended::RateLimitedBeforeAnyText);
                    }
                    // The window filled while the answer was being written — with no cap set, how a
                    // long answer ends: cut short, and said so, never passed off as finished.
                    if failure.kind == FailureKind::ContextWindow {
                        let message = "Apple's on-device model ran out of room before the answer finished, so it is \
                                       cut short. ⌘C copies what is here; ask about less text for the rest."
                            .to_owned();
                        return Err(stop(message, "the window filled while answering", tx, ask).await);
                    }
                    return Err(failed(failure, tx, ask).await);
                }
            }
        }
    }

    /// Whether `answer` reached `cap` tokens — where FoundationModels stops it without a word.
    ///
    /// Asked only where a cap was set, which is a Mac that counts tokens (`Apple::complete`). The
    /// estimate leans high for every script, so an answer it puts under the cap was under it, and
    /// nothing more is asked. At or over, the estimate cannot tell a long finished answer from a
    /// cut one — English runs about four characters a token, and it counts three — so the model's
    /// own count decides (macOS 26.4's `tokenCount(for:)`); a count that does not come (five
    /// seconds) leaves the estimate standing, erring towards "cut short" rather than a paste of
    /// half a text.
    async fn reached_the_cap(&self, answer: &str, cap: usize) -> bool {
        if budget::estimate_tokens(answer) < cap {
            return false;
        }
        let model = self.model.clone();
        let text = answer.to_owned();
        match tokio::task::spawn_blocking(move || model.token_count(&text)).await.ok().flatten() {
            Some(count) => near_the_cap(count, cap),
            None => true,
        }
    }
}

/// End the turn with `message`, both ways — an event beside whatever is on screen, and the error
/// `complete` returns — as `provider::decode_failed` does for the HTTP providers.
///
/// The log gets `why`, a fixed phrase, and never `message`: a failure's sentence can carry the
/// framework's own words ([`Failure::sentence`] for [`FailureKind::Other`]), which can quote the
/// prompt, and the log is a file a user attaches to a bug report (AGENTS.md §1.4).
async fn stop(message: String, why: &'static str, tx: &mpsc::Sender<StreamEvent>, ask: &mut Ask<'_>) -> AiError {
    tracing::warn!(provider = ID, "the on-device answer ended: {why}");
    ask.forward(tx, StreamEvent::Error { message: message.clone(), status: None }).await;
    AiError::Unavailable { provider: ID.to_owned(), message }
}

async fn failed(failure: Failure, tx: &mpsc::Sender<StreamEvent>, ask: &mut Ask<'_>) -> AiError {
    tracing::warn!(provider = ID, kind = ?failure.kind, "the on-device model failed");
    stop(failure.sentence(), "the framework reported a failure", tx, ask).await
}

#[cfg(test)]
mod tests {
    use super::fake::{FakeOnDevice, Script};
    use super::*;
    use crate::ai::provider::CompletionRequest;

    fn fast() -> Limits {
        Limits { poll: Duration::from_millis(5), stall: Duration::from_secs(30) }
    }

    fn request(question: &str) -> CompletionRequest {
        CompletionRequest::new("conv", MODEL_ID, vec![Message::user(question)])
    }

    /// Run one turn, collecting every event, and say how it ended.
    async fn run(apple: &Apple, question: &str) -> (Vec<StreamEvent>, Result<()>) {
        let (tx, mut rx) = mpsc::channel(64);
        let collect = async {
            let mut events = Vec::new();
            while let Some(event) = rx.recv().await {
                events.push(event);
            }
            events
        };
        let (result, events) = tokio::join!(apple.complete_ai_request(request(question), tx), collect);
        (events, result)
    }

    fn text_of(events: &[StreamEvent]) -> String {
        events
            .iter()
            .filter_map(|e| match e {
                StreamEvent::Delta(d) => Some(d.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn every_reason_apple_gives_reads_as_a_sentence_with_its_fix() {
        // The three reasons `SystemLanguageModel` reports and Dibs's own, each to copy a person
        // can act on — the switch's place for the one they can fix, the wait for the download.
        let cases = [
            ("appleIntelligenceNotEnabled", "System Settings › Apple Intelligence & Siri"),
            ("modelNotReady", "downloading"),
            ("deviceNotEligible", "can't run"),
            ("osTooOld", "macOS 26"),
            ("notBuilt", "no on-device model"),
            ("somethingNew", "somethingNew"),
        ];
        for (word, says) in cases {
            let availability = Availability::from_bridge(false, Some(word));
            let reason = availability.reason().expect("unavailable");
            assert!(reason.objection().contains(says), "{word}: {}", reason.objection());
            assert_eq!(Reason::from_word(reason.word()).word(), reason.word(), "{word} round-trips");
        }
        assert!(Availability::from_bridge(true, None).is_available());
        // Only what can change while Dibs runs is worth watching.
        assert!(Reason::AppleIntelligenceNotEnabled.can_change());
        assert!(Reason::ModelNotReady.can_change());
        assert!(!Reason::DeviceNotEligible.can_change());
        assert!(!Reason::OsTooOld.can_change());
        assert!(!Reason::NotBuilt.can_change());
    }

    #[test]
    fn every_way_a_generation_fails_reads_as_a_sentence() {
        for word in [
            "exceededContextWindowSize",
            "assetsUnavailable",
            "guardrailViolation",
            "refusal",
            "unsupportedLanguageOrLocale",
            "rateLimited",
            "concurrentRequests",
            "unavailable",
            "cancelled",
            "decodingFailure",
        ] {
            let sentence = Failure::new(FailureKind::from_word(word), "").sentence();
            assert!(sentence.starts_with("Apple's on-device model") || sentence.starts_with("That was too long"), "{word}: {sentence}");
            assert!(!sentence.contains(word), "{word} is Apple's identifier, not a sentence: {sentence}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_answer_streams_as_deltas_and_ends_done() {
        let model = Arc::new(FakeOnDevice::answering(&["The", "The capital", "The capital is Paris."]));
        let apple = Apple::new(model.clone()).with_limits(fast());
        let (events, result) = run(&apple, "capital of France?").await;
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(text_of(&events), "The capital is Paris.");
        assert!(matches!(events.last(), Some(StreamEvent::Done { .. })), "{events:?}");
        // Deltas, not snapshots: the first words are not repeated.
        let deltas: Vec<_> = events.iter().filter(|e| matches!(e, StreamEvent::Delta(_))).collect();
        assert_eq!(deltas.len(), 3);
        assert_eq!(model.cancels(), 1, "the stream is released once the turn is over");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_question_crosses_the_bridge_fitted_with_its_instructions() {
        let model = Arc::new(FakeOnDevice::answering(&["ok"]));
        let apple = Apple::new(model.clone()).with_limits(fast());
        let mut req = request("hello");
        req.system = Some("Be brief.".into());
        let (tx, mut rx) = mpsc::channel(64);
        let drain = async { while rx.recv().await.is_some() {} };
        let (result, ()) = tokio::join!(apple.complete_ai_request(req, tx), drain);
        assert!(result.is_ok());
        let sent = model.generations();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].instructions, "Be brief.");
        assert_eq!(sent[0].prompt, "hello");
        // A fake that cannot count tokens is a Mac before macOS 26.4: no cap is sent
        // (`a_mac_that_cannot_count_sets_no_cap_and_reads_the_end_the_framework_gives`).
        assert_eq!(sent[0].max_response_tokens, None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn each_unavailable_reason_refuses_before_anything_starts() {
        for reason in [
            Reason::DeviceNotEligible,
            Reason::AppleIntelligenceNotEnabled,
            Reason::ModelNotReady,
            Reason::OsTooOld,
            Reason::NotBuilt,
            Reason::Other("new".into()),
        ] {
            let model = Arc::new(FakeOnDevice::unavailable(reason.clone()));
            let apple = Apple::new(model.clone()).with_limits(fast());
            let (events, result) = run(&apple, "hi").await;
            let err = result.expect_err("refused");
            assert_eq!(err.to_string(), reason.objection(), "{reason:?}");
            assert!(events.is_empty(), "{reason:?}: nothing streamed: {events:?}");
            assert_eq!(model.starts(), 0, "{reason:?}: no generation was started");
            assert!(apple.models().await.is_err(), "{reason:?}: no model is listed");
        }
    }

    // ── Chaos ────────────────────────────────────────────────────────────

    #[tokio::test(flavor = "multi_thread")]
    async fn a_model_that_never_answers_keeps_the_turn_alive_and_a_cancel_stops_it() {
        // The model loads and says nothing. The panel must hear the turn is alive (its watchdog
        // gives up after three minutes of silence), and ⎋ — the future dropped — must reach the
        // bridge as a cancel.
        let model = Arc::new(FakeOnDevice::scripted(Script::silent()));
        let apple = Apple::new(model.clone()).with_limits(Limits { poll: Duration::from_millis(5), stall: Duration::from_secs(600) });
        let (tx, mut rx) = mpsc::channel(64);
        let turn = tokio::spawn(async move { apple.complete_ai_request(request("hi"), tx).await });
        let mut alive = 0;
        while alive < 2 {
            match rx.recv().await {
                Some(StreamEvent::Alive) => alive += 1,
                Some(other) => panic!("only heartbeats from a silent model, got {other:?}"),
                None => panic!("the turn ended on its own"),
            }
        }
        turn.abort();
        let _ = turn.await;
        // The guard's drop ran: the bridge was told, exactly once.
        for _ in 0..200 {
            if model.cancels() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(model.cancels(), 1);
        assert!(model.stream_cancelled());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_stopped_while_the_generation_starts_still_stops_it() {
        // ⎋ while a cold model is still starting: the future is dropped mid-start, and the stream
        // that start goes on to return must still be cancelled at the bridge — a stream nobody
        // holds would generate, and keep its slot in the bridge's table, for good.
        let model = Arc::new(FakeOnDevice::scripted(Script::silent()));
        model.slow_start(Duration::from_millis(150));
        let apple = Apple::new(model.clone()).with_limits(fast());
        let (tx, _rx) = mpsc::channel(64);
        let turn = tokio::spawn(async move { apple.complete_ai_request(request("q"), tx).await });
        for _ in 0..400 {
            if model.starts_begun() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert_eq!(model.starts_begun(), 1, "the start began");
        turn.abort();
        let _ = turn.await;
        for _ in 0..400 {
            if model.starts() == 1 && model.cancels() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!((model.starts(), model.cancels()), (1, 1), "started after the stop, and cancelled");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_model_that_stays_silent_past_the_stall_limit_ends_with_a_sentence() {
        let model = Arc::new(FakeOnDevice::scripted(Script::silent()));
        let apple = Apple::new(model.clone()).with_limits(Limits { poll: Duration::from_millis(5), stall: Duration::from_millis(60) });
        let (events, result) = run(&apple, "hi").await;
        assert!(result.is_err());
        match events.last() {
            Some(StreamEvent::Error { message, .. }) => assert!(message.contains("stopped answering"), "{message}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(model.cancels(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ten_megabytes_of_answer_is_stopped_at_the_ceiling_and_the_rest_kept() {
        // A model that will not stop. The answer is capped where every provider's is
        // (`MAX_ANSWER_BYTES`), the model is cancelled, and what arrived stays on screen.
        let chunk = "x".repeat(64 * 1024);
        let model = Arc::new(FakeOnDevice::scripted(Script::endless(&chunk, 10 * 1024 * 1024)));
        let apple = Apple::new(model.clone()).with_limits(fast());
        let (events, result) = run(&apple, "go on forever").await;
        assert!(result.is_err());
        let shown = text_of(&events);
        assert!(shown.len() <= MAX_ANSWER_BYTES, "{} bytes shown", shown.len());
        assert!(shown.len() >= MAX_ANSWER_BYTES - chunk.len(), "what arrived is kept: {}", shown.len());
        match events.last() {
            Some(StreamEvent::Error { message, .. }) => assert!(message.contains("MiB"), "{message}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(model.cancels(), 1, "the model is stopped, not left generating");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_error_mid_answer_keeps_the_text_and_says_what_happened() {
        let model = Arc::new(FakeOnDevice::scripted(Script::then_fails(
            &["Here is", "Here is the start"],
            Failure::new(FailureKind::Guardrail, "detail"),
        )));
        let apple = Apple::new(model.clone()).with_limits(fast());
        let (events, result) = run(&apple, "q").await;
        assert!(result.is_err());
        assert_eq!(text_of(&events), "Here is the start");
        match events.last() {
            Some(StreamEvent::Error { message, .. }) => assert!(message.contains("safety rules"), "{message}"),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn availability_lost_mid_answer_ends_the_turn_with_why() {
        // Apple Intelligence switched off while the model answers: the framework fails the
        // stream with `assetsUnavailable`, and the next question is refused before it starts.
        let model = Arc::new(FakeOnDevice::scripted(Script::then_fails(
            &["Partly"],
            Failure::new(FailureKind::AssetsUnavailable, ""),
        )));
        let apple = Apple::new(model.clone()).with_limits(fast());
        model.flip_after_start(Availability::Unavailable(Reason::AppleIntelligenceNotEnabled));
        let (events, result) = run(&apple, "q").await;
        assert!(result.is_err());
        assert_eq!(text_of(&events), "Partly");
        match events.last() {
            Some(StreamEvent::Error { message, .. }) => assert!(message.contains("stopped being available"), "{message}"),
            other => panic!("{other:?}"),
        }
        let (events, result) = run(&apple, "again").await;
        assert_eq!(result.unwrap_err().to_string(), Reason::AppleIntelligenceNotEnabled.objection());
        assert!(events.is_empty());
        assert_eq!(model.starts(), 1, "the second question never started");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_prompt_the_model_finds_too_long_is_tried_once_more_in_less() {
        let model = Arc::new(FakeOnDevice::scripted_each(vec![
            Script::fails_at_once(Failure::new(FailureKind::ContextWindow, "")),
            Script::answering(&["fits now"]),
        ]));
        let apple = Apple::new(model.clone()).with_limits(fast());
        let long = format!("q\n\nContext:\n\"\"\"\n{}\n\"\"\"", "word ".repeat(3_000));
        let (events, result) = run(&apple, &long).await;
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(text_of(&events), "fits now");
        let sent = model.generations();
        assert_eq!(sent.len(), 2);
        assert!(sent[1].prompt.len() < sent[0].prompt.len(), "the retry sent less");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_answer_that_reaches_the_output_cap_says_it_may_be_cut() {
        // The framework stops at `maximumResponseTokens` without an error; the turn must not end
        // as a finished answer ↵ would paste. A Mac that counts tokens (macOS 26.4), where the cap
        // is set: one that cannot sets none.
        let full = "word ".repeat(3 * budget::MAX_RESPONSE_TOKENS);
        let model = Arc::new(FakeOnDevice::answering(&[full.as_str()]));
        model.counting(|text| text.len() / 4);
        let apple = Apple::new(model).with_limits(fast());
        let (events, result) = run(&apple, "write a lot").await;
        assert!(result.is_err());
        match events.last() {
            Some(StreamEvent::Error { message, .. }) => assert!(message.contains("cut short"), "{message}"),
            other => panic!("{other:?}"),
        }
        // Its control: an ordinary answer is a finished one.
        let model = Arc::new(FakeOnDevice::answering(&["A short answer."]));
        let (events, _) = run(&Apple::new(model).with_limits(fast()), "q").await;
        assert!(matches!(events.last(), Some(StreamEvent::Done { .. })));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_finish_with_no_text_is_a_failure_not_an_empty_answer() {
        let model = Arc::new(FakeOnDevice::scripted(Script::answering(&[])));
        let apple = Apple::new(model).with_limits(fast());
        let (events, result) = run(&apple, "q").await;
        assert!(result.is_err());
        assert!(matches!(events.last(), Some(StreamEvent::Error { .. })), "{events:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_rewrite_of_shown_text_ends_with_the_screen_saying_so() {
        let model = Arc::new(FakeOnDevice::answering(&["It is 4", "It is four."]));
        let apple = Apple::new(model).with_limits(fast());
        let (events, result) = run(&apple, "q").await;
        assert!(result.is_err());
        assert_eq!(text_of(&events), "It is 4");
        match events.last() {
            Some(StreamEvent::Error { message, .. }) => assert!(message.contains("revised"), "{message}"),
            other => panic!("{other:?}"),
        }
    }

    /// A verb's request as `ask_verb_turn` builds it: its instructions, the framed text, its cap,
    /// sent bare.
    fn verb_request(text: &str, verb: crate::ai::presets::Verb) -> CompletionRequest {
        let mut req = CompletionRequest::new("conv", MODEL_ID, vec![Message::user(crate::ai::presets::prompt(text))]);
        req.system = Some(verb.instructions(None));
        req.max_tokens = verb.max_tokens(text);
        req.bare = true;
        req
    }

    async fn run_request(apple: &Apple, req: CompletionRequest) -> (Vec<StreamEvent>, Result<()>) {
        let (tx, mut rx) = mpsc::channel(64);
        let collect = async {
            let mut events = Vec::new();
            while let Some(event) = rx.recv().await {
                events.push(event);
            }
            events
        };
        let (result, events) = tokio::join!(apple.complete_ai_request(req, tx), collect);
        (events, result)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_japanese_rewrite_as_long_as_its_text_is_a_finished_answer_and_pasteable() {
        // The bug hunt's #1: a 150-character Japanese text was given a cap of 275 tokens, and its
        // 156-character rewrite — 312 by the estimate, two a character — read as cut short, so ↵
        // refused to paste a finished answer.
        let source: String = "これは元の文章です。".chars().cycle().take(150).collect();
        let answer = "これは書き直した文です。".repeat(13);
        let model = Arc::new(FakeOnDevice::answering(&[answer.as_str()]));
        let apple = Apple::new(model).with_limits(fast());
        let (events, result) = run_request(&apple, verb_request(&source, crate::ai::presets::Verb::Rewrite)).await;
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(text_of(&events), answer);
        assert!(matches!(events.last(), Some(StreamEvent::Done { .. })), "{:?}", events.last());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_long_english_answer_the_model_counts_under_its_cap_is_finished_and_one_at_its_cap_is_not() {
        // ~5,000 characters of English: the estimate (three characters a token, on purpose high)
        // puts it past the 1,536-token cap, and a finished answer read as cut short. The model's own
        // count (macOS 26.4's `tokenCount(for:)`) is what decides when the estimate is at the cap.
        let answer = "The quick brown fox jumps over the lazy dog. ".repeat(110);
        assert!(budget::estimate_tokens(&answer) >= budget::MAX_RESPONSE_TOKENS, "the premise: the estimate is at the cap");
        let model = Arc::new(FakeOnDevice::answering(&[answer.as_str()]));
        model.counting(|text| text.len() / 4);
        let (events, result) = run(&Apple::new(model.clone()).with_limits(fast()), "write a lot").await;
        assert!(result.is_ok(), "{result:?}");
        assert!(matches!(events.last(), Some(StreamEvent::Done { .. })), "{:?}", events.last());
        assert_eq!(model.counts_asked(), 1);

        // Counted at the cap: the model was stopped there, and the answer says it may be cut.
        let model = Arc::new(FakeOnDevice::answering(&[answer.as_str()]));
        model.counting(|_| budget::MAX_RESPONSE_TOKENS);
        let (events, result) = run(&Apple::new(model).with_limits(fast()), "write a lot").await;
        assert!(result.is_err());
        match events.last() {
            Some(StreamEvent::Error { message, .. }) => assert!(message.contains("cut short"), "{message}"),
            other => panic!("{other:?}"),
        }

        // An answer the estimate puts well under the cap is never counted: no round trip for it.
        let model = Arc::new(FakeOnDevice::answering(&["A short answer."]));
        model.counting(|_| 0);
        let (events, _) = run(&Apple::new(model.clone()).with_limits(fast()), "q").await;
        assert!(matches!(events.last(), Some(StreamEvent::Done { .. })));
        assert_eq!(model.counts_asked(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_mac_that_cannot_count_sets_no_cap_and_reads_the_end_the_framework_gives() {
        // The re-check, for macOS 26.0–26.3, which has no `tokenCount(for:)`: the estimate (three
        // characters a token, on purpose high) put a long *finished* English answer past the cap,
        // and with nothing to ask it stood — the answer was called cut short, and ↵ refused it.
        // FoundationModels ends an answer at `maximumResponseTokens` without a word, but with no
        // cap it ends it itself: normally when it is finished, with `exceededContextWindowSize`
        // when the window filled first. So where it cannot count, no cap is set, and the end is read.
        let answer = "The quick brown fox jumps over the lazy dog. ".repeat(110);
        assert!(budget::estimate_tokens(&answer) >= budget::MAX_RESPONSE_TOKENS, "the premise: the estimate is past the cap");
        let model = Arc::new(FakeOnDevice::answering(&[answer.as_str()]));
        let (events, result) = run(&Apple::new(model.clone()).with_limits(fast()), "write a lot").await;
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(text_of(&events), answer);
        assert!(matches!(events.last(), Some(StreamEvent::Done { .. })), "{:?}", events.last());
        assert_eq!(model.generations()[0].max_response_tokens, None, "no cap where the end cannot be told from it");
        assert_eq!(model.counts_asked(), 0);

        // The window filled while it answered: cut short, never finished.
        let model = Arc::new(FakeOnDevice::scripted(Script::then_fails(
            &["The first half of a long answer"],
            Failure::new(FailureKind::ContextWindow, ""),
        )));
        let (events, result) = run(&Apple::new(model).with_limits(fast()), "write a lot").await;
        assert!(result.is_err());
        match events.last() {
            Some(StreamEvent::Error { message, .. }) => assert!(message.contains("cut short"), "{message}"),
            other => panic!("{other:?}"),
        }

        // Its control: a Mac that counts is given the cap the fit left the answer.
        let model = Arc::new(FakeOnDevice::answering(&["ok"]));
        model.counting(|text| text.len() / 4);
        let (_, result) = run(&Apple::new(model.clone()).with_limits(fast()), "q").await;
        assert!(result.is_ok());
        assert!(
            matches!(model.generations()[0].max_response_tokens, Some(n) if n >= budget::MIN_RESPONSE_TOKENS),
            "{:?}",
            model.generations()[0].max_response_tokens
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_rate_limited_stream_is_asked_once_more_whole_and_never_a_third_time() {
        // FoundationModels rate-limits an app "running in the background" — an accessory app like
        // Dibs may count — and suggests `respond(to:)`. Unmeasured on a Mac (Apple Intelligence
        // is off on the one this was written on); the retry is what the SDK documents.
        let model = Arc::new(FakeOnDevice::scripted_each(vec![
            Script::fails_at_once(Failure::new(FailureKind::RateLimited, "")),
            Script::answering(&["Answered whole."]),
        ]));
        let apple = Apple::new(model.clone()).with_limits(fast());
        let (events, result) = run(&apple, "q").await;
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(text_of(&events), "Answered whole.");
        let sent = model.generations();
        assert_eq!(sent.len(), 2);
        assert!(sent[0].stream, "streamed first");
        assert!(!sent[1].stream, "then asked whole");
        assert_eq!(sent[0].prompt, sent[1].prompt, "the same question");

        let model = Arc::new(FakeOnDevice::scripted_each(vec![
            Script::fails_at_once(Failure::new(FailureKind::RateLimited, "")),
            Script::fails_at_once(Failure::new(FailureKind::RateLimited, "")),
        ]));
        let (events, result) = run(&Apple::new(model.clone()).with_limits(fast()), "q").await;
        assert!(result.is_err());
        match events.last() {
            Some(StreamEvent::Error { message, .. }) => assert!(message.contains("busy"), "{message}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(model.generations().len(), 2, "one retry, not a loop");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_verb_the_model_finds_too_long_is_cut_inside_its_markers_with_no_marker_to_rewrite() {
        // The bug hunt's #12: the retry re-cut a verb's text from the end, losing its closing
        // marker and adding "[… cut to fit …]" — which a rewrite can copy into the answer ↵ pastes.
        let model = Arc::new(FakeOnDevice::scripted_each(vec![
            Script::fails_at_once(Failure::new(FailureKind::ContextWindow, "")),
            Script::answering(&["Shorter."]),
        ]));
        let apple = Apple::new(model.clone()).with_limits(fast());
        let text = "A sentence of the email, as written. ".repeat(100);
        let (_, result) = run_request(&apple, verb_request(&text, crate::ai::presets::Verb::Rewrite)).await;
        assert!(result.is_ok(), "{result:?}");
        let sent = model.generations();
        assert_eq!(sent.len(), 2);
        assert!(sent[1].prompt.len() < sent[0].prompt.len(), "the retry sent less");
        assert!(sent[1].prompt.starts_with("<<<TEXT\n") && sent[1].prompt.ends_with("\nTEXT>>>"), "{:?}", &sent[1].prompt[sent[1].prompt.len() - 40..]);
        assert!(!sent[1].prompt.contains("cut to fit"), "no marker the model could rewrite");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_dropped_receiver_cancels_the_model() {
        // The panel closed mid-answer: the next send fails, the turn ends, the model is stopped.
        let chunk = "y".repeat(1024);
        let model = Arc::new(FakeOnDevice::scripted(Script::endless(&chunk, 1 << 30)));
        let apple = Apple::new(model.clone()).with_limits(fast());
        let (tx, mut rx) = mpsc::channel(1);
        let turn = tokio::spawn(async move { apple.complete_ai_request(request("q"), tx).await });
        let _ = rx.recv().await;
        drop(rx);
        assert!(turn.await.unwrap().is_ok(), "a cancel is not an error");
        assert_eq!(model.cancels(), 1);
    }
}
