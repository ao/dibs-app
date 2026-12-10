//! Google Gemini, over `streamGenerateContent`.
//!
//! Gemini is the odd one out in three ways, and each is why this file cannot
//! reuse the OpenAI path:
//!
//! 1. **The stream is not SSE.** `streamGenerateContent` returns a JSON *array*
//!    that arrives incrementally, so framing means pulling complete top-level
//!    objects out of a byte stream rather than splitting on blank lines. That is
//!    `JsonObjectScanner`'s entire reason for existing.
//! 2. **The key belongs in a header, not the query string.** Google's own
//!    examples put `?key=...` in the URL. Dibs sends `x-goog-api-key` instead:
//!    a URL is the single most-logged string in any HTTP stack — access logs,
//!    proxy logs, error reports, `tracing` spans — and a credential in one is a
//!    credential in all of them.
//! 3. **Roles and the system prompt are named differently.** The assistant is
//!    `model`, and a system prompt is `systemInstruction`; sending `assistant`
//!    or a `system` turn is a 400.
//! 4. **The model thinks first, and the thinking is not streamed.** Left at its
//!    default a Flash model thinks long enough that the answer reads as slow, so
//!    Dibs asks it to think briefly unless `ai.thinkHarder` is on — see
//!    `thinking_ladder` for how, and for what happens when a model refuses.

use super::provider::{
    self, AiError, AiProvider, ApiKey, ChunkParser, CompletionRequest, HeaderValue, HttpMethod,
    HttpRequestSpec, HttpTransport, JsonObjectScanner, ModelInfo, Result, Role, Stage,
    StreamEvent, Usage,
};
use super::tools::{self, ToolCall, ToolChoice};
use crate::secrets::Secrets;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::mpsc;

/// Stable id: the `ai.defaultProvider` variant, and the keychain account.
pub const ID: &str = "gemini";

const API_BASE: &str = "https://generativelanguage.googleapis.com/v1beta";

/// Gemini over HTTP. Holds no key — see `ApiKey::fetch`.
pub struct Gemini {
    transport: Arc<dyn HttpTransport>,
    secrets: Arc<Secrets>,
    base_url: String,
}

impl Gemini {
    pub fn new(transport: Arc<dyn HttpTransport>, secrets: Arc<Secrets>) -> Self {
        Self {
            transport,
            secrets,
            base_url: API_BASE.to_owned(),
        }
    }

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }
}

/// Gemini's name for a role. The assistant is `model` here; sending `assistant`
/// is a 400.
fn wire_role(role: Role) -> &'static str {
    match role {
        Role::Assistant => "model",
        // System turns never reach this function — they are hoisted into
        // `systemInstruction` — but mapping it to `user` is the safe fallback if
        // one ever did, since Gemini would reject `system` outright.
        Role::System | Role::User => "user",
    }
}

// What each stage of a request asks of the model's thinking, as the log names it.
const THINKING_LEVEL_LOW: &str = "thinkingLevel LOW";
const THINKING_BUDGET_LOW: &str = "thinkingBudget 1024";

/// The token budget that means "low" on a 2.5 model — what Google's own OpenAI-compatible
/// endpoint sends for `reasoning_effort: low`, and inside every 2.5's range (Flash 0–24576,
/// Flash-Lite 512–24576, Pro 128–32768).
const LOW_BUDGET: u32 = 1024;
const NO_THINKING_CONFIG: &str = "no thinkingConfig";

/// Words in a model id that mark a variant with no thinking — image, speech, live,
/// embedding and computer-use models. They borrow a generation's name without its
/// thinking (`gemini-2.5-flash-image` reads as a 2.5 Flash), so the marker wins over the
/// version.
const CANNOT_THINK: &[&str] = &[
    "image",
    "tts",
    "live",
    "audio",
    "native-audio",
    "embedding",
    "computer-use",
];

/// Every `thinkingConfig` to ask `model` for, most wanted first, each with its stage name.
/// The last is always none: the request Dibs sent before any of this.
///
/// Thinking is not streamed, so the panel shows nothing until the model has finished,
/// and a Flash model left at its own default thinks at medium or high. That was the
/// user's report — "the responses are extremely slow" on `gemini-flash-latest`. The field
/// changed shape across generations and every wrong shape is a 400, so the first stage is
/// chosen per generation, from Google's v1beta discovery document and thinking-levels
/// table:
///
/// | Model | Stages | Why |
/// |---|---|---|
/// | an id with a `CANNOT_THINK` marker, any version | none | the field is an error on a model that does not think |
/// | `gemini-3…` and later | `thinkingLevel: LOW`, none | every current text model takes LOW; MINIMAL is missing from 3.8 Flash and the Pros |
/// | `gemini-2.5-flash…` and `gemini-2.5-pro…` | `thinkingBudget: 1024`, none | 2.5 rejects `thinkingLevel` and takes a budget; [`LOW_BUDGET`] is "low" |
/// | `gemini-1…`, `gemini-2.0…`, any other 2.5, and non-Gemini ids (`gemma-…`) | none | as for the markers |
/// | no version: an alias (`gemini-flash-latest`) or an id this cannot read (`gemini-exp-1206`) | LOW, then `thinkingBudget` 1024 if the id says flash or pro, then none | a guess: aliases point at current models, but one that points at a 2.5 refuses LOW and takes a budget |
///
/// **Low, not off.** This asked a 2.5 Flash for a budget of 0 — no thinking at all — and a 2.5
/// Pro for 128, its least. The answer started sooner and was worse: a model that cannot think
/// cannot check a date or a sum, which is half of what Ask is asked (research, 2026-10-27).
/// Low thinking on every generation is the trade the user asked for; `ai.thinkHarder` still
/// leaves the model at its own default.
///
/// Parsed from the id rather than asked of `/models` (whose entries do carry `thinking`),
/// because a wrong guess costs one refused round trip per stage, once: the driver sends
/// the next stage on a 400 and remembers the stage that was accepted
/// (`provider::Stage`).
pub(crate) fn thinking_ladder(model: &str) -> Vec<(&'static str, Option<Value>)> {
    let none = (NO_THINKING_CONFIG, None);
    let low = (THINKING_LEVEL_LOW, Some(json!({ "thinkingLevel": "LOW" })));
    let budget = (THINKING_BUDGET_LOW, Some(json!({ "thinkingBudget": LOW_BUDGET })));

    // Not `gemini-`, so not a Gemini thinking model: Gemma and the rest of this endpoint.
    let Some(rest) = model.strip_prefix("gemini-") else {
        return vec![none];
    };
    if CANNOT_THINK.iter().any(|marker| rest.contains(marker)) {
        return vec![none];
    }
    let (version, variant) = rest.split_once('-').unwrap_or((rest, ""));
    match parse_version(version) {
        None => {
            // No budget is known to suit a model that names neither.
            let budget = (rest.contains("flash") || rest.contains("pro")).then_some(budget);
            [Some(low), budget, Some(none)].into_iter().flatten().collect()
        }
        Some((major, _)) if major >= 3 => vec![low, none],
        Some((2, Some(5))) => match variant.split('-').next() {
            Some("flash" | "pro") => vec![budget, none],
            // A 2.5 that is neither. LOW is a certain 400 on 2.5 and no budget is known to
            // suit it, so it is asked as it always was.
            _ => vec![none],
        },
        Some(_) => vec![none],
    }
}

/// `"3"` is `(3, None)` and `"2.5"` is `(2, Some(5))`; anything else, such as the
/// `flash` of `gemini-flash-latest`, is `None`.
fn parse_version(version: &str) -> Option<(u32, Option<u32>)> {
    fn number(s: &str) -> Option<u32> {
        if s.bytes().all(|b| b.is_ascii_digit()) {
            s.parse().ok()
        } else {
            None
        }
    }
    match version.split_once('.') {
        Some((major, minor)) => Some((number(major)?, Some(number(minor)?))),
        None => Some((number(version)?, None)),
    }
}

/// The ladder this request is asked down: none but its last stage when the user turned
/// `ai.thinkHarder` on, which leaves the model at its own default — exactly the request
/// Dibs sent before the setting existed.
fn requested_ladder(req: &CompletionRequest) -> Vec<(&'static str, Option<Value>)> {
    if req.think_harder {
        vec![(NO_THINKING_CONFIG, None)]
    } else {
        thinking_ladder(&req.model)
    }
}

/// Every stage of the streaming `generateContent` request, built once, in order.
///
/// With tools and no tool round yet, one more stage after the ladder asks without them, for a
/// model that refuses function calling (Gemma: "Function calling is not enabled").
fn completion_stages(base_url: &str, req: &CompletionRequest, key: &ApiKey) -> Vec<Stage> {
    let mut stages: Vec<Stage> = requested_ladder(req)
        .into_iter()
        .map(|(name, thinking)| Stage {
            name,
            spec: build_request(base_url, req, key, thinking, true),
            drops_tools: false,
        })
        .collect();
    if !req.tools.is_empty() && req.tool_rounds.is_empty() {
        stages.push(Stage {
            name: NO_TOOLS,
            spec: build_request(base_url, req, key, None, false),
            drops_tools: true,
        });
    }
    stages
}

/// The stage that leaves the tools out.
const NO_TOOLS: &str = "no tools";

/// The prefix of an id Dibs made up for a call Gemini sent without one. Gemini matches a
/// response to its call by name and position, so such an id is never sent back.
const MADE_UP_ID: &str = "gemini-call-";

/// The first request `complete` sends, which is what most of the tests below read.
#[cfg(test)]
pub(crate) fn build_completion_request(
    base_url: &str,
    req: &CompletionRequest,
    key: &ApiKey,
) -> HttpRequestSpec {
    completion_stages(base_url, req, key).swap_remove(0).spec
}

/// The streaming `generateContent` request, asking `thinking` of the model's thinking.
fn build_request(
    base_url: &str,
    req: &CompletionRequest,
    key: &ApiKey,
    thinking: Option<Value>,
    with_tools: bool,
) -> HttpRequestSpec {
    let mut contents: Vec<Value> = req
        .dialogue()
        .map(|m| {
            json!({
                "role": wire_role(m.role),
                "parts": [{ "text": m.content }],
            })
        })
        .collect();
    // A tool round: the model's `functionCall` parts — each with the `thoughtSignature` it came
    // with, which Gemini 3 refuses the next request without — then the user's
    // `functionResponse`s.
    for round in &req.tool_rounds {
        let mut parts = Vec::new();
        if !round.text.trim().is_empty() {
            parts.push(json!({ "text": round.text }));
        }
        for call in &round.calls {
            let mut function_call = json!({ "name": call.name, "args": tools::input_object(&call.input) });
            if !call.invented {
                function_call["id"] = json!(call.id);
            }
            let mut part = json!({ "functionCall": function_call });
            if let Some(signature) = &call.echo {
                part["thoughtSignature"] = signature.clone();
            }
            parts.push(part);
        }
        contents.push(json!({ "role": "model", "parts": parts }));
        let responses: Vec<Value> = round
            .results
            .iter()
            .map(|result| {
                let mut response = json!({ "name": result.name, "response": result.content });
                let invented = round.calls.iter().any(|c| c.id == result.call_id && c.invented);
                if !invented {
                    response["id"] = json!(result.call_id);
                }
                json!({ "functionResponse": response })
            })
            .collect();
        contents.push(json!({ "role": "user", "parts": responses }));
    }

    // A 2.5 model spends its thinking budget out of `maxOutputTokens`: asked for 1,024 of thinking
    // with a verb's 600, it could finish with no answer at all. The budget comes on top of the
    // answer's own room, so the cap the caller chose is the answer's.
    let thinking_budget = thinking.as_ref().and_then(|t| t.get("thinkingBudget")).and_then(Value::as_u64).unwrap_or(0);
    let max_output = u64::from(req.max_tokens) + thinking_budget;
    let mut generation_config = json!({ "maxOutputTokens": max_output });
    if let Some(temperature) = req.temperature {
        generation_config["temperature"] = json!(temperature);
    }
    if let Some(thinking) = thinking {
        generation_config["thinkingConfig"] = thinking;
    }

    let mut body = json!({
        "contents": contents,
        "generationConfig": generation_config,
    });
    if let Some(system) = req.effective_system_for(with_tools) {
        // Its own top-level field; a `system` role inside `contents` is rejected.
        body["systemInstruction"] = json!({ "parts": [{ "text": system }] });
    }
    if with_tools && req.uses_tools() {
        body["tools"] = json!([{
            "functionDeclarations": req.tools.iter().map(|tool| json!({
                "name": tool.name,
                "description": tool.description,
                "parameters": tool.input_schema,
            })).collect::<Vec<_>>(),
        }]);
        if req.tool_choice == ToolChoice::None {
            body["toolConfig"] = json!({ "functionCallingConfig": { "mode": "NONE" } });
        }
    }

    HttpRequestSpec {
        method: HttpMethod::Post,
        url: super::join(
            base_url,
            &format!("/models/{}:streamGenerateContent", req.model),
        ),
        headers: vec![
            // Not `?key=` — see this module's header.
            ("x-goog-api-key".into(), HeaderValue::Secret(key.clone())),
            ("content-type".into(), HeaderValue::Plain("application/json".into())),
        ],
        body: Some(body.to_string().into_bytes()),
    }
}

/// Build the model-list request.
pub(crate) fn build_models_request(base_url: &str, key: &ApiKey) -> HttpRequestSpec {
    HttpRequestSpec {
        method: HttpMethod::Get,
        url: super::join(base_url, "/models"),
        headers: vec![("x-goog-api-key".into(), HeaderValue::Secret(key.clone()))],
        body: None,
    }
}

/// Read a `/models` response.
///
/// Filters to models that actually support `generateContent`: the same endpoint
/// lists embedding models, and offering one in the `⌘M` picker would produce a
/// confusing 400 rather than an answer.
pub(crate) fn parse_models(body: &Value) -> Vec<ModelInfo> {
    body.get("models")
        .and_then(Value::as_array)
        .map(|models| {
            models
                .iter()
                .filter(|m| {
                    m.get("supportedGenerationMethods")
                        .and_then(Value::as_array)
                        // Absent means the field was not returned, not that the
                        // model is unusable — keep it rather than hiding it.
                        .is_none_or(|methods| {
                            methods
                                .iter()
                                .any(|method| method.as_str() == Some("generateContent"))
                        })
                })
                .filter_map(|m| {
                    let name = m.get("name").and_then(Value::as_str)?;
                    // The API returns `models/gemini-x`, but a request wants the
                    // bare id.
                    let id = name.strip_prefix("models/").unwrap_or(name);
                    Some(ModelInfo {
                        id: id.to_owned(),
                        display_name: m
                            .get("displayName")
                            .and_then(Value::as_str)
                            .unwrap_or(id)
                            .to_owned(),
                        provider: ID.to_owned(),
                        local: false,
                        context_window: m
                            .get("inputTokenLimit")
                            .and_then(Value::as_u64)
                            .and_then(|n| u32::try_from(n).ok()),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Frames Gemini's JSON-array stream.
#[derive(Debug, Default)]
pub struct GeminiParser {
    scanner: JsonObjectScanner,
    usage: Option<Usage>,
    /// Text or a function call arrived, so the end of the body is the end of an answer.
    saw_delta: bool,
    /// How many function calls arrived without an id, for the ids made up for them.
    unnamed_calls: usize,
    /// Answer text arrived (a function call is not answer text).
    wrote: bool,
    /// `finishReason: "MAX_TOKENS"`: stopped at `maxOutputTokens`, so the end of the body ends the
    /// turn cut short (`provider::cut_short`) — for a 2.5 or 3 model, possibly before any answer,
    /// its thinking having taken the whole allowance.
    cut: bool,
}

impl GeminiParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Turn one complete top-level object into events.
    fn on_object(&mut self, text: &str) -> Vec<StreamEvent> {
        let value: Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) => {
                // Reachable in practice: the scanner emits anything
                // brace-balanced, so a truncated-then-resumed body can hand us
                // something that is not valid JSON. An error event, never a panic.
                return vec![StreamEvent::Error {
                    message: format!("Gemini sent a malformed stream chunk: {e}"),
                    status: None,
                }];
            }
        };

        // An error object can arrive in place of a chunk, inside a 200.
        if let Some(error) = value.get("error") {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Gemini reported an unspecified error")
                .to_owned();
            // Gemini reports the real HTTP status in `error.code`, which is
            // better than any mapping from a string.
            let status = error
                .get("code")
                .and_then(Value::as_u64)
                .and_then(|c| u16::try_from(c).ok());
            return vec![StreamEvent::Error { message, status }];
        }

        if let Some(usage) = value.get("usageMetadata") {
            self.usage = read_usage(usage);
        }

        // Every part of the first candidate, concatenated: a chunk can carry
        // several parts, and dropping any but the first would silently lose text.
        let parts: &[Value] = value
            .pointer("/candidates/0/content/parts")
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice);
        let text: String = parts
            .iter()
            // A thought is the model's working, not its answer. None are asked
            // for (`includeThoughts` is never sent), and one that arrives anyway
            // must not be read as the reply.
            .filter(|p| p.get("thought").and_then(Value::as_bool) != Some(true))
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect();

        if value.pointer("/candidates/0/finishReason").and_then(Value::as_str) == Some("MAX_TOKENS") {
            self.cut = true;
        }
        let mut events = Vec::new();
        if !text.is_empty() {
            self.saw_delta = true;
            self.wrote = true;
            events.push(StreamEvent::Delta(text));
        }
        // A function call arrives whole, in one part, with its arguments as an object.
        for part in parts {
            let Some(call) = part.get("functionCall") else { continue };
            let name = call.get("name").and_then(Value::as_str).unwrap_or_default();
            if name.is_empty() {
                continue;
            }
            let (id, invented) = match call.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()) {
                Some(id) => (id.to_owned(), false),
                None => {
                    self.unnamed_calls += 1;
                    (format!("{MADE_UP_ID}{}", self.unnamed_calls), true)
                }
            };
            self.saw_delta = true;
            events.push(StreamEvent::ToolCall(ToolCall {
                id,
                name: name.to_owned(),
                input: call.get("args").map_or_else(|| json!({}), tools::input_object),
                echo: part.get("thoughtSignature").cloned(),
                invented,
            }));
        }
        // A final chunk often carries only `finishReason` and usage.
        events
    }
}

/// Read `usageMetadata`.
fn read_usage(usage: &Value) -> Option<Usage> {
    let input = usage.get("promptTokenCount").and_then(Value::as_u64);
    let output = usage.get("candidatesTokenCount").and_then(Value::as_u64);
    if input.is_none() && output.is_none() {
        return None;
    }
    Some(Usage {
        input_tokens: input.unwrap_or(0) as u32,
        output_tokens: output.unwrap_or(0) as u32,
    })
}

impl ChunkParser for GeminiParser {
    fn push(&mut self, chunk: &[u8]) -> Vec<StreamEvent> {
        let objects = self.scanner.push(chunk);
        let mut events = Vec::new();
        for object in &objects {
            events.extend(self.on_object(object));
        }
        events
    }

    /// The array has no per-chunk terminator, so `Done` is emitted when the body
    /// ends — which is also the only place the accumulated usage can be reported.
    fn finish(&mut self) -> Vec<StreamEvent> {
        if self.scanner.has_incomplete_object() {
            // Distinguished from a clean end: the answer the user is reading is
            // provably incomplete, and saying so beats silently stopping.
            return vec![StreamEvent::Error {
                message: "Gemini's response ended mid-chunk; the answer is incomplete".to_owned(),
                status: None,
            }];
        }
        if self.cut {
            return vec![provider::cut_short(self.wrote)];
        }
        if self.saw_delta {
            vec![StreamEvent::Done { usage: self.usage }]
        } else {
            // Nothing arrived. Left to the shared driver, which reports "closed
            // without sending any content" rather than showing a blank answer.
            Vec::new()
        }
    }

    /// The scanner's ceiling. Distinct from `has_incomplete_object` above, which
    /// is "the connection ended in the middle of a chunk": that is the peer being
    /// cut off, this is the peer sending something that is not a JSON array at
    /// all, and only the second is unrecoverable.
    fn decode_failure(&self) -> Option<String> {
        self.scanner.overflow_message()
    }
}

#[async_trait]
impl AiProvider for Gemini {
    fn id(&self) -> &'static str {
        ID
    }

    async fn models(&self) -> Result<Vec<ModelInfo>> {
        let key = ApiKey::fetch(&self.secrets, ID)?;
        let spec = build_models_request(&self.base_url, &key);
        let body = provider::fetch_json(ID, self.transport.as_ref(), spec).await?;

        let models = parse_models(&body);
        if models.is_empty() {
            return Err(AiError::Decode {
                provider: ID.to_owned(),
                message: "the model list contained no usable entries".to_owned(),
            });
        }
        Ok(models)
    }

    async fn complete_ai_request(&self, req: CompletionRequest, tx: mpsc::Sender<StreamEvent>) -> Result<()> {
        let mut ask = provider::Ask::start(ID, &req.model);
        let key = ask.check(ApiKey::fetch(&self.secrets, ID))?;
        let stages = completion_stages(&self.base_url, &req, &key);
        provider::stream_completion_in_stages(
            ask,
            self.transport.as_ref(),
            stages,
            Box::new(GeminiParser::new()),
            &tx,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::fake::{FakeHttpResponse, FakeTransport};
    use crate::ai::provider::Message;

    fn key() -> ApiKey {
        ApiKey::new("AIza-test-key")
    }

    fn request() -> CompletionRequest {
        CompletionRequest::new("conv-1", "gemini-test", vec![Message::user("hello")])
    }

    fn events(parser: &mut GeminiParser, chunks: &[&str]) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        for chunk in chunks {
            out.extend(parser.push(chunk.as_bytes()));
        }
        out.extend(parser.finish());
        out
    }

    // ── Request shape ────────────────────────────────────────────────────

    #[test]
    fn the_key_goes_in_a_header_and_never_in_the_query_string() {
        // Google's own examples use `?key=`. A URL is the most-logged string in
        // any HTTP stack, so Dibs does not.
        let spec = build_completion_request(API_BASE, &request(), &key());

        assert_eq!(spec.header("x-goog-api-key").unwrap().expose(), "AIza-test-key");
        assert!(spec.header("x-goog-api-key").unwrap().is_secret());
        assert!(!spec.url.contains("key="), "{}", spec.url);
        assert!(!spec.url.contains("AIza"), "{}", spec.url);
        assert_eq!(
            spec.url,
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-test:streamGenerateContent"
        );
    }

    #[test]
    fn debug_output_for_a_gemini_request_leaks_nothing() {
        let spec = build_completion_request(API_BASE, &request(), &key());
        let rendered = format!("{spec:?}");
        assert!(!rendered.contains("AIza-test-key"), "{rendered}");
    }

    #[test]
    fn the_assistant_role_is_renamed_to_model_on_the_wire() {
        // Sending `assistant` is a 400 from this API.
        let req = CompletionRequest::new(
            "c",
            "gemini-test",
            vec![
                Message::user("hi"),
                Message::assistant("hello"),
                Message::user("more"),
            ],
        );
        let spec = build_completion_request(API_BASE, &req, &key());
        let body: Value = serde_json::from_str(&spec.body_str()).unwrap();

        assert_eq!(body["contents"][0]["role"], "user");
        assert_eq!(body["contents"][1]["role"], "model");
        assert_eq!(body["contents"][2]["role"], "user");
        assert_eq!(body["contents"][1]["parts"][0]["text"], "hello");
    }

    #[test]
    fn a_system_prompt_becomes_system_instruction_not_a_content_turn() {
        let req = CompletionRequest {
            system: Some("Be terse.".into()),
            ..request()
        };
        let spec = build_completion_request(API_BASE, &req, &key());
        let body: Value = serde_json::from_str(&spec.body_str()).unwrap();

        assert_eq!(body["systemInstruction"]["parts"][0]["text"], "Be terse.");
        // And it is not duplicated into contents, which would be a 400.
        assert_eq!(body["contents"].as_array().unwrap().len(), 1);
        assert_eq!(body["contents"][0]["role"], "user");
    }

    #[test]
    fn the_token_cap_goes_in_generation_config() {
        let spec = build_completion_request(API_BASE, &request(), &key());
        let body: Value = serde_json::from_str(&spec.body_str()).unwrap();

        assert_eq!(body["generationConfig"]["maxOutputTokens"], 4096);
        assert!(body["generationConfig"].get("temperature").is_none());
    }

    // ── How long the model thinks ────────────────────────────────────────

    /// What `generationConfig.thinkingConfig` holds for `model`, with `ai.thinkHarder` as
    /// given.
    fn thinking_sent(model: &str, think_harder: bool) -> Option<Value> {
        let req = CompletionRequest {
            think_harder,
            ..CompletionRequest::new("c", model, vec![Message::user("hi")])
        };
        thinking_of(&build_completion_request(API_BASE, &req, &key()))
    }

    fn thinking_of(spec: &HttpRequestSpec) -> Option<Value> {
        let body: Value = serde_json::from_str(&spec.body_str()).unwrap();
        body["generationConfig"].get("thinkingConfig").cloned()
    }

    #[test]
    fn gemini_3_and_later_are_asked_for_a_low_thinking_level() {
        // The user's report was "the responses are extremely slow": a Flash model left at
        // its default thinks at medium or high, and none of the thinking is streamed, so
        // the panel sat empty until it ended. LOW and never MINIMAL, because Google's
        // thinking-levels table lists LOW for every current text model while MINIMAL is
        // missing from 3.8 Flash and both Pros — it would be a 400 on every ask.
        for model in [
            "gemini-3-flash-preview",
            "gemini-3-pro-preview",
            "gemini-3.1-pro-preview",
            "gemini-3.5-flash-lite",
            "gemini-3.6-flash",
            "gemini-3.8-flash",
            "gemini-4-argon",
        ] {
            assert_eq!(
                thinking_sent(model, false),
                Some(json!({ "thinkingLevel": "LOW" })),
                "{model}"
            );
        }
    }

    #[test]
    fn gemini_2_5_thinks_low_rather_than_not_at_all() {
        // 2.5 refuses `thinkingLevel` ("use with earlier models results in an error") and
        // takes a token budget instead. 1024 is "low" — never 0, which is off, and which made
        // a 2.5 Flash answer sooner and worse.
        for model in [
            "gemini-2.5-flash",
            "gemini-2.5-flash-lite",
            "gemini-2.5-flash-preview-09-2025",
            "gemini-2.5-flash-lite-preview-06-17",
            "gemini-2.5-pro",
            "gemini-2.5-pro-preview-05-06",
        ] {
            assert_eq!(
                thinking_sent(model, false),
                Some(json!({ "thinkingBudget": 1024 })),
                "{model}"
            );
        }
    }

    #[test]
    fn a_model_that_cannot_think_is_sent_no_thinking_config() {
        // "An error will be returned if this field is set for models that don't support
        // thinking": 1.x and 2.0 never thought, and Gemma is served from this endpoint but
        // is not Gemini.
        for model in [
            "gemini-2.0-flash",
            "gemini-2.0-flash-lite",
            "gemini-1.5-pro",
            "gemini-1.5-flash-8b",
            "gemma-3-27b-it",
        ] {
            assert_eq!(thinking_sent(model, false), None, "{model}");
        }
    }

    #[test]
    fn a_model_variant_that_cannot_think_is_sent_no_thinking_config_whatever_its_version() {
        // Image, speech, live, embedding and computer-use models share a generation's name
        // without its thinking: `gemini-2.5-flash-image` reads as a 2.5 Flash, and a
        // `thinkingBudget` it cannot take is a 400 on every ask. The marker wins over the
        // version, so a 3.x or a version-less id carrying one is left alone too.
        for model in [
            "gemini-2.5-flash-image",
            "gemini-2.5-flash-image-preview",
            "gemini-2.5-flash-preview-tts",
            "gemini-2.5-pro-preview-tts",
            "gemini-2.5-flash-native-audio-preview-09-2025",
            "gemini-2.5-flash-preview-native-audio-dialog",
            "gemini-live-2.5-flash-preview",
            "gemini-2.0-flash-live-001",
            "gemini-embedding-001",
            "gemini-2.5-computer-use-preview-10-2025",
            "gemini-3-pro-image-preview",
            "gemini-flash-image-latest",
        ] {
            assert_eq!(thinking_sent(model, false), None, "{model}");
            assert_eq!(ladder(model), [NO_THINKING_CONFIG], "{model}: nothing to step down to");
        }
    }

    #[test]
    fn an_alias_that_names_no_version_is_asked_for_low_first() {
        // The user's own model is `gemini-flash-latest`, which names no generation. Google
        // points these aliases at current models, which all take LOW; one that points at a
        // 2.5 refuses it, and is then asked for a budget before being asked for nothing
        // (`each_kind_of_id_steps_down_its_own_ladder`, and the ladder tests below).
        for model in [
            "gemini-flash-latest",
            "gemini-pro-latest",
            "gemini-flash-lite-latest",
        ] {
            assert_eq!(
                thinking_sent(model, false),
                Some(json!({ "thinkingLevel": "LOW" })),
                "{model}"
            );
        }
    }

    /// The stages `model` would be asked in, by name.
    fn ladder(model: &str) -> Vec<&'static str> {
        thinking_ladder(model).into_iter().map(|(stage, _)| stage).collect()
    }

    #[test]
    fn each_kind_of_id_steps_down_its_own_ladder() {
        // A versioned id is known, so it has its own setting and then nothing. A
        // version-less one is a guess: LOW for a current model, then the budget a 2.5
        // takes, then nothing — so an alias that resolves to a 2.5 still thinks briefly
        // rather than falling straight back to the slow request the user reported. A
        // budget is only guessed where the id says flash or pro, because only those
        // budgets are known; `gemini-exp-1206` names neither, and is not an alias but an
        // id this cannot read, which the same ladder handles.
        const LOW: &str = THINKING_LEVEL_LOW;
        const NONE: &str = NO_THINKING_CONFIG;
        assert_eq!(ladder("gemini-flash-latest"), [LOW, THINKING_BUDGET_LOW, NONE]);
        assert_eq!(ladder("gemini-flash-lite-latest"), [LOW, THINKING_BUDGET_LOW, NONE]);
        assert_eq!(ladder("gemini-pro-latest"), [LOW, THINKING_BUDGET_LOW, NONE]);
        assert_eq!(ladder("gemini-exp-1206"), [LOW, NONE]);
        assert_eq!(ladder("gemini-3-flash-preview"), [LOW, NONE]);
        assert_eq!(ladder("gemini-2.5-flash"), [THINKING_BUDGET_LOW, NONE]);
        assert_eq!(ladder("gemini-2.5-pro"), [THINKING_BUDGET_LOW, NONE]);
        assert_eq!(ladder("gemini-2.0-flash"), [NONE]);
        assert_eq!(ladder("gemma-3-27b-it"), [NONE]);
    }

    #[test]
    fn thinking_harder_sends_exactly_the_request_dibs_sent_before_the_setting() {
        // On means "the model's own default", and the way to get that is to say nothing.
        for model in [
            "gemini-flash-latest",
            "gemini-3-flash-preview",
            "gemini-2.5-flash",
            "gemini-2.5-pro",
        ] {
            assert_eq!(thinking_sent(model, true), None, "{model}");
        }
    }

    // ── Stream framing ───────────────────────────────────────────────────

    #[test]
    fn a_streamed_json_array_yields_deltas_then_done_with_usage() {
        let mut parser = GeminiParser::new();
        let out = events(
            &mut parser,
            &[
                "[{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Mag\"}],\"role\":\"model\"}}]}\n",
                ",\n{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"pies.\"}],\"role\":\"model\"},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":6,\"candidatesTokenCount\":4}}\n]",
            ],
        );

        assert_eq!(
            out,
            vec![
                StreamEvent::Delta("Mag".into()),
                StreamEvent::Delta("pies.".into()),
                StreamEvent::Done {
                    usage: Some(Usage {
                        input_tokens: 6,
                        output_tokens: 4
                    })
                },
            ]
        );
    }

    /// The bug hunt's #1 and #3: `finishReason: "MAX_TOKENS"` is the model stopped at
    /// `maxOutputTokens` — mid-answer, or, for a model that thinks first, before any answer at all.
    #[test]
    fn a_stream_stopped_at_the_output_cap_ends_cut_short_not_finished() {
        let mut parser = GeminiParser::new();
        let out = events(
            &mut parser,
            &[
                "[{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"The first half of a rew\"}],\"role\":\"model\"}}]}\n",
                ",\n{\"candidates\":[{\"content\":{\"parts\":[],\"role\":\"model\"},\"finishReason\":\"MAX_TOKENS\"}]}\n]",
            ],
        );
        assert_eq!(out.first(), Some(&StreamEvent::Delta("The first half of a rew".into())));
        assert!(!out.iter().any(|e| matches!(e, StreamEvent::Done { .. })), "never finished: {out:?}");
        match out.last() {
            Some(StreamEvent::Error { message, .. }) => assert!(message.contains("cut short"), "{message}"),
            other => panic!("{other:?}"),
        }
        // All of it spent thinking: no text, and a sentence that says why rather than "no content".
        let mut parser = GeminiParser::new();
        let out = events(&mut parser, &["[{\"candidates\":[{\"content\":{\"role\":\"model\"},\"finishReason\":\"MAX_TOKENS\"}]}]"]);
        match out.last() {
            Some(StreamEvent::Error { message, .. }) => assert!(message.contains("before it wrote any answer"), "{message}"),
            other => panic!("{other:?}"),
        }
    }

    /// The bug hunt's #3: a 2.5 model asked for `thinkingBudget: 1024` spends that budget out of
    /// `maxOutputTokens`, and a verb's 256–600 left it no room to answer at all.
    #[test]
    fn a_2_5_model_is_never_asked_for_less_output_than_its_thinking_budget_and_room_to_answer() {
        for max in [256, 600, 1024] {
            let req = CompletionRequest { max_tokens: max, ..CompletionRequest::new("c", "gemini-2.5-flash", vec![Message::user("hi")]) };
            let body: Value = serde_json::from_str(&build_completion_request(API_BASE, &req, &key()).body_str()).unwrap();
            let output = body["generationConfig"]["maxOutputTokens"].as_u64().unwrap();
            let thinking = body["generationConfig"]["thinkingConfig"]["thinkingBudget"].as_u64().expect("a 2.5 Flash is asked for a budget");
            assert!(output >= thinking + u64::from(max), "{max}: maxOutputTokens {output} with a thinking budget of {thinking}");
        }
    }

    #[test]
    fn a_chunk_split_mid_json_across_two_reads_still_produces_its_delta() {
        let mut parser = GeminiParser::new();

        assert!(parser
            .push(b"[{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"hel")
            .is_empty());
        assert_eq!(
            parser.push(b"lo\"}]}}]}]"),
            vec![StreamEvent::Delta("hello".into())]
        );
    }

    #[test]
    fn several_parts_in_one_chunk_are_concatenated_rather_than_truncated() {
        let mut parser = GeminiParser::new();
        let out = parser.push(
            b"[{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"a\"},{\"text\":\"b\"}]}}]}]",
        );
        assert_eq!(out, vec![StreamEvent::Delta("ab".into())]);
    }

    #[test]
    fn braces_inside_the_answer_do_not_end_the_chunk_early() {
        // Ask a model about code and the answer contains braces; a brace counter
        // that ignored strings would split the object in the wrong place.
        let mut parser = GeminiParser::new();
        let out = parser.push(
            br#"[{"candidates":[{"content":{"parts":[{"text":"fn main() { }"}]}}]}]"#,
        );
        assert_eq!(out, vec![StreamEvent::Delta("fn main() { }".into())]);
    }

    #[test]
    fn an_error_object_mid_stream_carries_googles_real_status_code() {
        let mut parser = GeminiParser::new();
        let out = events(
            &mut parser,
            &[
                "[{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"partial\"}]}}]}",
                ",{\"error\":{\"code\":429,\"message\":\"Resource has been exhausted\",\"status\":\"RESOURCE_EXHAUSTED\"}}]",
            ],
        );

        assert_eq!(out[0], StreamEvent::Delta("partial".into()));
        assert_eq!(
            out[1],
            StreamEvent::Error {
                message: "Resource has been exhausted".into(),
                status: Some(429)
            }
        );
    }

    #[test]
    fn malformed_json_produces_an_error_event_and_never_panics() {
        // Brace-balanced but not valid JSON, which is exactly what the scanner
        // can hand the parser.
        let mut parser = GeminiParser::new();
        let out = parser.push(b"[{not json at all}]");

        assert_eq!(out.len(), 1);
        match &out[0] {
            StreamEvent::Error { message, status } => {
                assert!(message.contains("malformed"), "{message}");
                assert_eq!(*status, None);
            }
            other => panic!("expected an Error event, got {other:?}"),
        }
    }

    #[test]
    fn a_body_that_ends_mid_chunk_is_reported_as_incomplete() {
        // The answer on screen is provably truncated, so saying nothing would be
        // a silent short answer.
        let mut parser = GeminiParser::new();
        parser.push(b"[{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"cut o");

        let out = parser.finish();
        assert_eq!(out.len(), 1);
        match &out[0] {
            StreamEvent::Error { message, .. } => assert!(message.contains("incomplete"), "{message}"),
            other => panic!("expected an Error event, got {other:?}"),
        }
    }

    #[test]
    fn an_empty_array_emits_nothing_and_leaves_the_verdict_to_the_driver() {
        let mut parser = GeminiParser::new();
        assert!(parser.push(b"[]").is_empty());
        assert!(parser.finish().is_empty());
    }

    // ── Function calling ─────────────────────────────────────────────────

    use crate::ai::tools::{Policy, ToolResult, ToolRound, ToolSpec};

    fn search_spec() -> ToolSpec {
        ToolSpec {
            name: "search_clips".into(),
            description: "Search the clipboard history.".into(),
            input_schema: json!({"type": "object", "properties": {"query": {"type": "string"}}}),
            policy: Policy::Auto,
        }
    }

    #[test]
    fn a_function_call_arrives_whole_with_the_signature_gemini_3_needs_back() {
        let mut parser = GeminiParser::new();
        let out = events(
            &mut parser,
            &[
                r#"[{"candidates":[{"content":{"role":"model","parts":[{"functionCall":{"name":"search_clips","args":{"query":"tracking"}},"thoughtSignature":"c2lnbmF0dXJl"}]}}]}"#,
                r#",{"candidates":[{"content":{"parts":[{"functionCall":{"name":"recent_clips","args":{}}}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":50,"candidatesTokenCount":12}}]"#,
            ],
        );
        assert_eq!(
            out,
            vec![
                StreamEvent::ToolCall(ToolCall {
                    id: "gemini-call-1".into(),
                    name: "search_clips".into(),
                    input: json!({"query": "tracking"}),
                    echo: Some(json!("c2lnbmF0dXJl")),
                    invented: true,
                }),
                StreamEvent::ToolCall(ToolCall { id: "gemini-call-2".into(), name: "recent_clips".into(), input: json!({}), echo: None, invented: true }),
                StreamEvent::Done { usage: Some(Usage { input_tokens: 50, output_tokens: 12 }) },
            ]
        );
    }

    #[test]
    fn tools_are_function_declarations_and_a_round_echoes_the_call_and_its_signature() {
        let round = ToolRound {
            text: String::new(),
            calls: vec![ToolCall {
                id: "gemini-call-1".into(),
                name: "search_clips".into(),
                input: json!({"query": "tracking"}),
                echo: Some(json!("c2ln")),
                invented: true,
            }],
            results: vec![ToolResult {
                call_id: "gemini-call-1".into(),
                name: "search_clips".into(),
                content: json!({"data": {"count": 0}}),
                is_error: false,
                source_clips: Vec::new(),
            }],
            replay: None,
        };
        let req = CompletionRequest { tools: vec![search_spec()], tool_rounds: vec![round], ..request() };
        let body: Value = serde_json::from_str(&build_completion_request(API_BASE, &req, &key()).body_str()).unwrap();
        assert_eq!(body["tools"][0]["functionDeclarations"][0]["name"], "search_clips");
        let contents = body["contents"].as_array().unwrap();
        assert_eq!(contents[1]["role"], "model");
        assert_eq!(contents[1]["parts"][0]["functionCall"], json!({"name": "search_clips", "args": {"query": "tracking"}}), "a made-up id is not sent");
        assert_eq!(contents[1]["parts"][0]["thoughtSignature"], "c2ln");
        assert_eq!(contents[2]["role"], "user");
        assert_eq!(contents[2]["parts"][0]["functionResponse"], json!({"name": "search_clips", "response": {"data": {"count": 0}}}));

        let last = CompletionRequest { tool_choice: ToolChoice::None, ..req };
        let body: Value = serde_json::from_str(&build_completion_request(API_BASE, &last, &key()).body_str()).unwrap();
        assert_eq!(body["toolConfig"]["functionCallingConfig"]["mode"], "NONE");
    }

    #[test]
    fn a_model_that_cannot_call_functions_is_asked_without_tools_last() {
        let req = CompletionRequest { tools: vec![search_spec()], ..CompletionRequest::new("c", "gemma-3-27b-it", vec![Message::user("hi")]) };
        let stages = completion_stages(API_BASE, &req, &key());
        assert_eq!(stages.iter().map(|s| s.name).collect::<Vec<_>>(), [NO_THINKING_CONFIG, NO_TOOLS]);
        let last: Value = serde_json::from_str(&stages[1].spec.body_str()).unwrap();
        assert!(last.get("tools").is_none());
    }

    #[test]
    fn a_thought_is_never_shown_as_answer_text() {
        // Thoughts are not asked for (`includeThoughts` is never sent), but a part marked
        // `thought` is the model's working rather than its answer, and showing one would
        // put a draft of its reasoning into the reply. A part with a `thoughtSignature`
        // and no `thought` flag is answer text: Gemini 3 signs ordinary parts too.
        let mut parser = GeminiParser::new();
        let out = events(
            &mut parser,
            &[
                r#"[{"candidates":[{"content":{"parts":[{"text":"Considering jackdaws...","thought":true}]}}]}"#,
                r#",{"candidates":[{"content":{"parts":[{"text":"Still thinking","thought":true},{"text":"Shiny ","thought":false},{"text":"things.","thoughtSignature":"c2ln"}]}}]}]"#,
            ],
        );

        assert_eq!(
            out,
            vec![
                StreamEvent::Delta("Shiny things.".into()),
                StreamEvent::Done { usage: None },
            ]
        );
    }

    #[test]
    fn a_stream_of_nothing_but_thoughts_is_not_a_finished_answer() {
        // Left to the driver, which says the stream sent no content — rather than `Done`
        // over an empty bubble, which reads as the model answering with nothing.
        let mut parser = GeminiParser::new();
        let out = events(
            &mut parser,
            &[r#"[{"candidates":[{"content":{"parts":[{"text":"Hmm.","thought":true}]}}]}]"#],
        );
        assert!(out.is_empty(), "{out:?}");
    }

    // ── Model list ───────────────────────────────────────────────────────

    #[test]
    fn model_names_are_stripped_of_their_prefix_and_carry_the_context_window() {
        let body: Value = serde_json::from_str(
            r#"{"models":[
                 {"name":"models/gemini-test","displayName":"Gemini Test",
                  "inputTokenLimit":1048576,
                  "supportedGenerationMethods":["generateContent","countTokens"]}
               ]}"#,
        )
        .unwrap();

        let models = parse_models(&body);
        assert_eq!(models.len(), 1);
        // A request wants the bare id, not `models/gemini-test`.
        assert_eq!(models[0].id, "gemini-test");
        assert_eq!(models[0].display_name, "Gemini Test");
        assert_eq!(models[0].context_window, Some(1_048_576));
        assert!(!models[0].local);
    }

    #[test]
    fn embedding_models_are_filtered_out_of_the_picker() {
        // Offering one would produce a confusing 400 instead of an answer.
        let body: Value = serde_json::from_str(
            r#"{"models":[
                 {"name":"models/text-embedding-test","supportedGenerationMethods":["embedContent"]},
                 {"name":"models/gemini-test","supportedGenerationMethods":["generateContent"]}
               ]}"#,
        )
        .unwrap();

        let models = parse_models(&body);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "gemini-test");
    }

    #[test]
    fn a_model_with_no_method_list_is_kept_rather_than_hidden() {
        // An absent field means the API did not say, not that the model is
        // unusable.
        let body: Value = serde_json::from_str(r#"{"models":[{"name":"models/gemini-x"}]}"#).unwrap();
        assert_eq!(parse_models(&body).len(), 1);
    }

    // ── End to end, through the transport seam ───────────────────────────

    #[tokio::test]
    async fn a_400_surfaces_googles_own_message() {
        let transport = FakeTransport::new();
        transport.push(FakeHttpResponse::error(
            400,
            r#"{"error":{"code":400,"message":"API key not valid","status":"INVALID_ARGUMENT"}}"#,
        ));

        let (tx, _rx) = mpsc::channel(4);
        let err = provider::stream_completion(
            provider::Ask::start(ID, "gemini-test"),
            &transport,
            build_completion_request(API_BASE, &request(), &key()),
            Box::new(GeminiParser::new()),
            &tx,
        )
        .await
        .unwrap_err();

        assert_eq!(err.status(), Some(400));
        assert!(err.to_string().contains("API key not valid"), "{err}");
    }

    #[tokio::test]
    async fn a_full_stream_arrives_as_events_in_order() {
        let transport = FakeTransport::new();
        transport.push(FakeHttpResponse::ok(vec![
            "[{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"one\"}]}}]}",
            ",{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\" two\"}]}}],\"usageMetadata\":{\"promptTokenCount\":3,\"candidatesTokenCount\":2}}]",
        ]));

        let (tx, mut rx) = mpsc::channel(16);
        provider::stream_completion(
            provider::Ask::start(ID, "gemini-test"),
            &transport,
            build_completion_request(API_BASE, &request(), &key()),
            Box::new(GeminiParser::new()),
            &tx,
        )
        .await
        .unwrap();
        drop(tx);

        let mut got = Vec::new();
        while let Some(e) = rx.recv().await {
            got.push(e);
        }
        assert_eq!(
            got,
            vec![
                StreamEvent::Delta("one".into()),
                StreamEvent::Delta(" two".into()),
                StreamEvent::Done {
                    usage: Some(Usage {
                        input_tokens: 3,
                        output_tokens: 2
                    })
                },
            ]
        );
    }

    // ── A model that refuses a thinking setting: the ladder ──────────────

    /// What Google says, more often than not, to a request it will not take: the field it
    /// objects to is named only in `details[].fieldViolations`. Why any 400 steps down a
    /// stage, rather than one whose message mentions thinking.
    const INVALID_ARGUMENT: &str = r#"{"error":{"code":400,"message":"Request contains an invalid argument.","status":"INVALID_ARGUMENT"}}"#;
    const BAD_KEY: &str = r#"{"error":{"code":400,"message":"API key not valid. Please pass a valid API key.","status":"INVALID_ARGUMENT"}}"#;
    const BUSY: &str = r#"{"error":{"code":429,"message":"Resource has been exhausted","status":"RESOURCE_EXHAUSTED"}}"#;

    fn low() -> Option<Value> {
        Some(json!({ "thinkingLevel": "LOW" }))
    }

    fn budget(tokens: u32) -> Option<Value> {
        Some(json!({ "thinkingBudget": tokens }))
    }

    /// The `thinkingConfig` of every request sent so far, in order.
    fn configs_sent(transport: &FakeTransport) -> Vec<Option<Value>> {
        transport.sent().iter().map(thinking_of).collect()
    }

    fn an_answer() -> FakeHttpResponse {
        FakeHttpResponse::ok(vec![
            "[{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"an answer\"}]}}]}]",
        ])
    }

    /// Gemini over `transport`, with a key stored — the provider `AiService` builds for
    /// each ask.
    fn gemini(transport: &Arc<FakeTransport>) -> Gemini {
        let secrets = Secrets::in_memory();
        secrets.set(ID, "AIza-test-key").unwrap();
        Gemini::new(transport.clone(), Arc::new(secrets))
    }

    /// One ask of `model`, through `complete` — the path that builds the ladder.
    ///
    /// Each test names its own model, because the stage a model accepted is remembered
    /// for the whole process and the tests share one.
    async fn ask(provider: &Gemini, model: &str) -> (Result<()>, Vec<StreamEvent>) {
        let (tx, mut rx) = mpsc::channel(16);
        let req = CompletionRequest::new("c", model, vec![Message::user("hi")]);
        let result = provider.complete_ai_request(req, tx).await;
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event);
        }
        (result, events)
    }

    #[tokio::test]
    async fn a_versioned_model_that_refuses_its_setting_is_asked_once_more_without_it() {
        // The refusal is a 400 that arrives before any of the answer, so asking again
        // cannot duplicate text, and the user gets the answer instead of an error about a
        // setting they never touched. A generic 400, because that is what Google sends.
        let transport = Arc::new(FakeTransport::new());
        transport.push(FakeHttpResponse::error(400, INVALID_ARGUMENT));
        transport.push(an_answer());
        let (logs, _guard) =
            crate::diagnostics::test_logs::capture_until_dropped(tracing::Level::INFO);

        let (result, events) = ask(&gemini(&transport), "gemini-3-refuses-once").await;

        result.expect("the request without the setting was answered");
        assert_eq!(
            events,
            vec![
                StreamEvent::Delta("an answer".into()),
                StreamEvent::Done { usage: None },
            ]
        );
        assert_eq!(configs_sent(&transport), [low(), None]);
        let sent = transport.sent();
        assert_eq!(sent[0].url, sent[1].url, "the same model, asked the same way");

        // Each step at info — model, stage, status — and never the provider's words.
        let text = logs.text();
        let step = text
            .lines()
            .find(|l| l.contains(r#"stage="thinkingLevel LOW""#))
            .unwrap_or_else(|| panic!("no line for the refused stage:\n{text}"));
        assert!(step.contains("INFO") && step.contains("status=400"), "{step}");
        assert!(step.contains(r#"model="gemini-3-refuses-once""#), "{step}");
        assert!(!text.contains("invalid argument"), "a body reached the log:\n{text}");
        let timing = text.lines().find(|l| l.contains("ask finished")).unwrap();
        assert!(timing.contains(r#"stage="no thinkingConfig""#), "{timing}");
        assert!(timing.contains("step_downs=1"), "{timing}");
    }

    #[tokio::test]
    async fn an_alias_that_refuses_low_is_asked_for_a_budget_and_starts_there_next_time() {
        // An alias that resolves to a 2.5 Flash refuses `thinkingLevel` but takes a budget.
        // Falling straight back to no config would be exactly the slow request the user
        // reported; and asking LOW again every time would pay the refusal on every
        // question, so the stage that worked is where the next ask starts.
        let transport = Arc::new(FakeTransport::new());
        transport.push(FakeHttpResponse::error(400, INVALID_ARGUMENT));
        transport.push(an_answer());
        transport.push(an_answer());
        let model = "gemini-flash-ladder-budget-latest";

        let (first, _) = ask(&gemini(&transport), model).await;
        let (second, _) = ask(&gemini(&transport), model).await;

        first.unwrap();
        second.unwrap();
        assert_eq!(configs_sent(&transport), [low(), budget(1024), budget(1024)]);
    }

    #[tokio::test]
    async fn an_alias_that_refuses_low_and_a_budget_is_asked_for_nothing() {
        // The last stage is the request Dibs sent before any of this, so the worst an
        // alias can do is end up where every ask used to be — once, then remembered.
        let transport = Arc::new(FakeTransport::new());
        transport.push(FakeHttpResponse::error(400, INVALID_ARGUMENT));
        transport.push(FakeHttpResponse::error(400, INVALID_ARGUMENT));
        transport.push(an_answer());
        transport.push(an_answer());
        let model = "gemini-pro-ladder-none-latest";

        let (first, _) = ask(&gemini(&transport), model).await;
        let (second, _) = ask(&gemini(&transport), model).await;

        first.unwrap();
        second.unwrap();
        assert_eq!(configs_sent(&transport), [low(), budget(1024), None, None]);
    }

    #[tokio::test]
    async fn a_400_at_every_stage_is_reported_as_it_always_was_and_nothing_is_remembered() {
        // A bad key is a 400 too. It costs the extra stages — the price of not trusting
        // Google's wording — but what the user reads is the last answer, exactly as
        // before, and since no stage succeeded none is remembered: fixing the key brings
        // brief thinking back with it.
        let transport = Arc::new(FakeTransport::new());
        for _ in 0..3 {
            transport.push(FakeHttpResponse::error(400, BAD_KEY));
        }
        transport.push(an_answer());
        let model = "gemini-flash-ladder-bad-key-latest";

        let (refused, events) = ask(&gemini(&transport), model).await;

        let err = refused.unwrap_err();
        assert_eq!(err.status(), Some(400));
        assert!(err.to_string().contains("API key not valid"), "{err}");
        assert!(events.is_empty(), "{events:?}");
        assert_eq!(configs_sent(&transport), [low(), budget(1024), None]);

        let (fixed, _) = ask(&gemini(&transport), model).await;
        fixed.unwrap();
        assert_eq!(configs_sent(&transport)[3], low(), "the next ask starts at the top");
    }

    #[tokio::test]
    async fn an_unparseable_gemini_id_is_asked_for_low_and_then_for_nothing() {
        // Not an alias: an id this cannot read. It names neither flash nor pro, so no
        // budget is known for it, and the ladder goes from LOW straight to nothing.
        let transport = Arc::new(FakeTransport::new());
        transport.push(FakeHttpResponse::error(400, INVALID_ARGUMENT));
        transport.push(an_answer());

        let (result, _) = ask(&gemini(&transport), "gemini-exp-1206").await;

        result.unwrap();
        assert_eq!(configs_sent(&transport), [low(), None]);
    }

    #[tokio::test]
    async fn a_400_for_a_request_with_no_thinking_config_is_never_re_sent() {
        // Nothing was asked of the model's thinking, so there is no stage to step down to
        // and the 400 is the user's to read, as it always was.
        let transport = Arc::new(FakeTransport::new());
        transport.push(FakeHttpResponse::error(400, INVALID_ARGUMENT));
        transport.push(an_answer());

        let (result, _) = ask(&gemini(&transport), "gemini-2.0-flash").await;

        assert_eq!(result.unwrap_err().status(), Some(400));
        assert_eq!(configs_sent(&transport), [None]);
    }

    #[tokio::test]
    async fn a_busy_gemini_is_still_retried_once_with_the_same_request() {
        // The retry the user's 503s needed (`provider::is_retryable`) predates the ladder
        // and must not be swallowed by it: busy is not a refused setting.
        let transport = Arc::new(FakeTransport::new());
        transport.push(FakeHttpResponse::error(429, BUSY));
        transport.push(an_answer());

        let (result, _) = ask(&gemini(&transport), "gemini-3-busy").await;

        result.expect("the retry was answered");
        let sent = transport.sent();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].body_str(), sent[1].body_str(), "a retry, not a step down");
        assert!(thinking_of(&sent[1]).is_some());
    }

    #[tokio::test]
    async fn a_busy_retry_and_a_step_down_each_happen_once_and_no_more() {
        // Busy, then refused, then busy again is three requests for a versioned model,
        // and the second 429 is reported rather than retried: the busy retry is one per
        // ask, not one per stage.
        let transport = Arc::new(FakeTransport::new());
        transport.push(FakeHttpResponse::error(429, BUSY));
        transport.push(FakeHttpResponse::error(400, INVALID_ARGUMENT));
        transport.push(FakeHttpResponse::error(429, BUSY));
        transport.push(an_answer());

        let (result, _) = ask(&gemini(&transport), "gemini-3-busy-and-refused").await;

        assert_eq!(result.unwrap_err().status(), Some(429));
        assert_eq!(configs_sent(&transport), [low(), low(), None]);
    }

    #[tokio::test]
    async fn a_staged_ask_is_never_more_than_four_requests() {
        // The ceiling: one busy retry plus at most two step-downs. A fifth response is
        // queued and must never be asked for.
        let transport = Arc::new(FakeTransport::new());
        transport.push(FakeHttpResponse::error(429, BUSY));
        for _ in 0..3 {
            transport.push(FakeHttpResponse::error(400, INVALID_ARGUMENT));
        }
        transport.push(an_answer());

        let (result, _) = ask(&gemini(&transport), "gemini-flash-ladder-ceiling-latest").await;

        assert_eq!(result.unwrap_err().status(), Some(400));
        assert_eq!(configs_sent(&transport), [low(), low(), budget(1024), None]);
    }

    #[tokio::test]
    async fn the_stage_a_model_accepted_is_where_its_next_ask_starts() {
        // Otherwise every question to that model pays a rejected round trip first, which
        // hands back the latency this setting exists to save. Per model: another model is
        // still asked to think briefly.
        let transport = Arc::new(FakeTransport::new());
        transport.push(FakeHttpResponse::error(400, INVALID_ARGUMENT));
        transport.push(an_answer());
        transport.push(an_answer());
        transport.push(an_answer());

        // A new provider per ask, as `AiService` builds them.
        let (first, _) = ask(&gemini(&transport), "gemini-3-refuses-always").await;
        first.unwrap();
        let (logs, guard) =
            crate::diagnostics::test_logs::capture_until_dropped(tracing::Level::INFO);
        let (second, _) = ask(&gemini(&transport), "gemini-3-refuses-always").await;
        second.unwrap();
        drop(guard);
        let (other, _) = ask(&gemini(&transport), "gemini-3-takes-it").await;
        other.unwrap();

        assert_eq!(configs_sent(&transport), [low(), None, None, low()]);
        let text = logs.text();
        let timing = text.lines().find(|l| l.contains("ask finished")).unwrap();
        assert!(
            timing.contains(r#"stage="no thinkingConfig""#) && timing.contains("step_downs=0"),
            "{timing}"
        );
    }

    #[tokio::test]
    async fn an_ask_that_fails_at_the_keychain_is_still_timed_from_its_start() {
        // `total_ms` is the whole ask, so the timer starts before the keychain read — and
        // an ask that ends there is an error on the line, not a missing line.
        let transport = Arc::new(FakeTransport::new());
        let keyless = Gemini::new(transport.clone(), Arc::new(Secrets::in_memory()));
        let (logs, _guard) =
            crate::diagnostics::test_logs::capture_until_dropped(tracing::Level::INFO);

        let (result, _) = ask(&keyless, "gemini-3-no-key").await;

        assert!(result.unwrap_err().is_missing_key());
        assert!(transport.sent().is_empty());
        let text = logs.text();
        let timing = text
            .lines()
            .find(|l| l.contains("ask finished"))
            .unwrap_or_else(|| panic!("no timing line:\n{text}"));
        assert!(timing.contains(r#"outcome="error""#), "{timing}");
        assert!(timing.contains("total_ms=") && !timing.contains("headers_ms"), "{timing}");
    }
}
