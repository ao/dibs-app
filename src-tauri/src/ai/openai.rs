//! OpenAI, over the chat completions API — and the wire format the
//! `compatible` provider reuses.
//!
//! The request builder and the parser here are shared with `compatible`, because
//! Ollama, LM Studio, Groq and OpenRouter all speak this shape; that sharing is
//! what makes spec §8.3's "that last one covers four ecosystems for free"
//! actually free. What is *not* shared is captured in `ChatWireOptions`, and it
//! is a short but load-bearing list:
//!
//! - **`max_tokens` versus `max_completion_tokens`.** OpenAI deprecated the
//!   former and newer models reject it; almost every compatible server only
//!   understands it. Sending the wrong one is a 400, so the field name is a
//!   per-target decision rather than a constant.
//! - **`stream_options: {include_usage: true}`.** OpenAI needs this to report
//!   token counts at all, but several compatible servers reject unknown request
//!   fields outright. Token counts are worth less than the request succeeding,
//!   so it is sent only where it is known to work.
//! - **A key is mandatory here and optional there.** A local Ollama takes no
//!   credential, and demanding one would make the "nothing leaves this machine"
//!   path unreachable.

use super::provider::{
    self, AiError, AiProvider, ApiKey, ChunkParser, CompletionRequest, HeaderValue, HttpMethod,
    HttpRequestSpec, HttpTransport, ModelInfo, Result, Role, SseBuffer, SseFrame, StreamEvent,
    Usage,
};
use super::provider::Stage;
use super::tools::{self, PendingCall, ToolCall, ToolChoice};
use crate::secrets::Secrets;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::sync::mpsc;

/// Stable id: the `ai.defaultProvider` variant, and the keychain account.
pub const ID: &str = "openai";

// What each stage of an OpenAI request asks for, as the log names it (`provider::Stage`).
const OWN_EFFORT: &str = "the model's own reasoning effort";
const EFFORT_MEDIUM: &str = "reasoning_effort medium";
const NO_EFFORT: &str = "no reasoning_effort";
const NO_TOOLS: &str = "no tools";
const WITH_TOOLS: &str = "with tools";

/// OpenAI's stages, most wanted first (`provider::Stage`).
///
/// **Reasoning effort.** Nothing is sent by default: a model's own default is the quickest it
/// offers (GPT-5.1 and later default to no reasoning at all; GPT-5 to medium), and thinking is
/// not streamed, so asking for more only delays the first word. `ai.thinkHarder` asks for
/// `medium` — more output tokens billed, and a slower start. A model that does not reason
/// (`gpt-4.1`, `gpt-4o`) refuses the field with a 400, and the next stage leaves it out —
/// remembered per model, so that costs one round trip once.
///
/// **Tools.** Every OpenAI chat model takes them, so there is no stage without; see
/// [`compatible_stages`] for the endpoints where that is not so.
pub(crate) fn openai_stages(req: &CompletionRequest) -> Vec<(&'static str, Shape)> {
    if !req.think_harder {
        return vec![(OWN_EFFORT, Shape { effort: None, tools: true })];
    }
    vec![
        (EFFORT_MEDIUM, Shape { effort: Some("medium"), tools: true }),
        (NO_EFFORT, Shape { effort: None, tools: true }),
    ]
}

/// An OpenAI-compatible endpoint's stages: with tools, then — before any tool round — without,
/// for a local model that refuses them. No `reasoning_effort`: several servers reject fields
/// they do not know.
pub(crate) fn compatible_stages(req: &CompletionRequest) -> Vec<(&'static str, Shape)> {
    let mut stages = vec![(WITH_TOOLS, Shape { effort: None, tools: true })];
    if !req.tools.is_empty() && req.tool_rounds.is_empty() {
        stages.push((NO_TOOLS, Shape { effort: None, tools: false }));
    }
    stages
}

/// The stages as requests.
pub(crate) fn stages(
    base_url: &str,
    req: &CompletionRequest,
    key: Option<&ApiKey>,
    wire: ChatWireOptions,
    shapes: Vec<(&'static str, Shape)>,
) -> Vec<Stage> {
    shapes
        .into_iter()
        .map(|(name, shape)| Stage {
            name,
            spec: build_chat_request_as(base_url, req, key, wire, shape),
            drops_tools: !shape.tools && !req.tools.is_empty(),
        })
        .collect()
}

const API_BASE: &str = "https://api.openai.com/v1";

/// The sentinel OpenAI sends instead of JSON to close a stream.
const DONE_SENTINEL: &str = "[DONE]";

/// Where one target's chat wire format differs from another's. See the module
/// header for why each of these is not a constant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatWireOptions {
    /// Ask for token counts in a final usage-only chunk.
    pub include_usage: bool,
    /// The request field naming the output cap.
    pub max_tokens_field: &'static str,
}

/// What openai.com wants today.
pub const OPENAI_WIRE: ChatWireOptions = ChatWireOptions {
    include_usage: true,
    max_tokens_field: "max_completion_tokens",
};

/// The conservative dialect: the widely-implemented field name, and no request
/// fields a stricter server might reject.
pub const COMPATIBLE_WIRE: ChatWireOptions = ChatWireOptions {
    include_usage: false,
    max_tokens_field: "max_tokens",
};

/// OpenAI over HTTP. Holds no key — see `ApiKey::fetch`.
pub struct OpenAi {
    transport: Arc<dyn HttpTransport>,
    secrets: Arc<Secrets>,
    base_url: String,
}

impl OpenAi {
    pub fn new(transport: Arc<dyn HttpTransport>, secrets: Arc<Secrets>) -> Self {
        Self {
            transport,
            secrets,
            base_url: API_BASE.to_owned(),
        }
    }

    /// Point at a different origin — a test, or an enterprise proxy.
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }
}

/// Build a chat-completions request.
///
/// `key` is optional so the same builder serves a local server that wants no
/// credential; `None` omits the `Authorization` header entirely rather than
/// sending an empty one, which some servers treat as a malformed request.
#[cfg(test)]
pub(crate) fn build_chat_request(
    base_url: &str,
    req: &CompletionRequest,
    key: Option<&ApiKey>,
    wire: ChatWireOptions,
) -> HttpRequestSpec {
    build_chat_request_as(base_url, req, key, wire, Shape { effort: None, tools: true })
}

/// What one stage of an OpenAI-shaped request asks for, beyond the question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Shape {
    /// `reasoning_effort`, when this stage sends one.
    pub effort: Option<&'static str>,
    /// Whether this stage lists the request's tools. A stage without them exists for a model
    /// that refuses tools (a 400 from Ollama: "does not support tools") and is offered only
    /// before the first tool round, since a history of tool calls cannot be sent without them.
    pub tools: bool,
}

/// [`build_chat_request`], shaped by `shape`.
pub(crate) fn build_chat_request_as(
    base_url: &str,
    req: &CompletionRequest,
    key: Option<&ApiKey>,
    wire: ChatWireOptions,
    shape: Shape,
) -> HttpRequestSpec {
    let mut messages: Vec<Value> = Vec::new();
    // Unlike Anthropic and Gemini, this API takes the system prompt as the first
    // message — so the hoisted value goes back in, at the front.
    if let Some(system) = req.effective_system_for(shape.tools) {
        messages.push(json!({ "role": Role::System.as_str(), "content": system }));
    }
    messages.extend(
        req.dialogue()
            .map(|m| json!({ "role": m.role.as_str(), "content": m.content })),
    );
    // A tool round: the assistant's `tool_calls`, then one `tool` message per result.
    for round in &req.tool_rounds {
        let calls: Vec<Value> = round
            .calls
            .iter()
            .map(|call| {
                json!({
                    "id": call.id,
                    "type": "function",
                    "function": {
                        "name": call.name,
                        "arguments": tools::input_object(&call.input).to_string(),
                    },
                })
            })
            .collect();
        let text = if round.text.trim().is_empty() { Value::Null } else { json!(round.text) };
        messages.push(json!({ "role": "assistant", "content": text, "tool_calls": calls }));
        for result in &round.results {
            messages.push(json!({
                "role": "tool",
                "tool_call_id": result.call_id,
                "content": result.content_text(),
            }));
        }
    }

    let mut body = json!({
        "model": req.model,
        "messages": messages,
        "stream": true,
    });
    body[wire.max_tokens_field] = json!(req.max_tokens);
    if let Some(effort) = shape.effort {
        body["reasoning_effort"] = json!(effort);
    }
    if shape.tools && req.uses_tools() {
        body["tools"] = json!(req
            .tools
            .iter()
            .map(|tool| json!({
                "type": "function",
                "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.input_schema,
                },
            }))
            .collect::<Vec<_>>());
        if req.tool_choice == ToolChoice::None {
            body["tool_choice"] = json!("none");
        }
    }

    if wire.include_usage {
        body["stream_options"] = json!({ "include_usage": true });
    }
    if let Some(temperature) = req.temperature {
        body["temperature"] = json!(temperature);
    }

    HttpRequestSpec {
        method: HttpMethod::Post,
        url: super::join(base_url, "/chat/completions"),
        headers: auth_headers(
            key,
            vec![
                ("content-type".into(), HeaderValue::Plain("application/json".into())),
                ("accept".into(), HeaderValue::Plain("text/event-stream".into())),
            ],
        ),
        body: Some(body.to_string().into_bytes()),
    }
}

/// Build a `/models` request.
pub(crate) fn build_models_request(base_url: &str, key: Option<&ApiKey>) -> HttpRequestSpec {
    HttpRequestSpec {
        method: HttpMethod::Get,
        url: super::join(base_url, "/models"),
        headers: auth_headers(key, Vec::new()),
        body: None,
    }
}

/// Prepend a bearer `Authorization` header when there is a key to send.
fn auth_headers(
    key: Option<&ApiKey>,
    mut rest: Vec<(String, HeaderValue)>,
) -> Vec<(String, HeaderValue)> {
    let mut headers = Vec::with_capacity(rest.len() + 1);
    if let Some(key) = key {
        // Marked `Secret`, so the whole spec's Debug redacts it — the scheme
        // prefix is part of the value, so the value as a whole is sensitive.
        headers.push((
            "authorization".into(),
            HeaderValue::Secret(ApiKey::new(format!("Bearer {}", key.expose()))),
        ));
    }
    headers.append(&mut rest);
    headers
}

/// Read an OpenAI-shaped `/models` response.
///
/// `local` is passed in rather than inferred: this same function reads Ollama's
/// list, where every model *is* local, and only the caller knows which endpoint
/// the bytes came from.
pub(crate) fn parse_models(body: &Value, provider_id: &str, local: bool) -> Vec<ModelInfo> {
    body.get("data")
        .and_then(Value::as_array)
        .map(|models| {
            models
                .iter()
                .filter_map(|m| {
                    let id = m.get("id").and_then(Value::as_str)?;
                    Some(ModelInfo {
                        id: id.to_owned(),
                        // This API publishes no human-readable name, so the id
                        // is the best available label.
                        display_name: id.to_owned(),
                        provider: provider_id.to_owned(),
                        local,
                        context_window: None,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Map an OpenAI error `code` or `type` to an HTTP status.
///
/// Mid-stream errors arrive inside a 200, so as with Anthropic the string is the
/// only signal. `None` for anything unrecognised, rather than a number that
/// would send the user down the wrong path.
fn status_for_error_code(code: &str) -> Option<u16> {
    match code {
        "invalid_api_key" | "invalid_authentication" => Some(401),
        "insufficient_quota" | "rate_limit_exceeded" | "tokens_exceeded" => Some(429),
        "context_length_exceeded" | "invalid_request_error" | "string_above_max_length" => Some(400),
        "model_not_found" => Some(404),
        "server_error" | "internal_error" => Some(500),
        "engine_overloaded" | "service_unavailable" => Some(503),
        _ => None,
    }
}

/// Frames an OpenAI-shaped SSE stream.
///
/// Stateful for two reasons: the SSE buffer spans chunk boundaries, and usage
/// arrives in a final chunk that carries no content, after which `[DONE]` needs
/// to report it.
#[derive(Debug, Default)]
pub struct OpenAiParser {
    sse: SseBuffer,
    usage: Option<Usage>,
    /// Tool calls whose arguments are still arriving, by `index`. Handed on, in order, when a
    /// `finish_reason` arrives or the stream ends.
    calls: BTreeMap<u64, PendingCall>,
    /// Answer text has been handed on.
    wrote: bool,
    /// `finish_reason: "length"`: the model stopped at its cap, and the turn ends cut short
    /// (`provider::cut_short`) — at `[DONE]`, or at the end of a stream that never sent it.
    cut: bool,
    /// The turn's ending has been handed on.
    ended: bool,
}

impl OpenAiParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Turn one frame into events.
    pub fn on_frame(&mut self, frame: &SseFrame) -> Vec<StreamEvent> {
        let data = frame.data.trim();

        if data.is_empty() {
            return Vec::new();
        }
        // The stream terminator is not JSON, so it must be checked before parsing
        // — feeding it to serde would produce a spurious "malformed" error on
        // every single successful stream.
        if data == DONE_SENTINEL {
            self.ended = true;
            if self.cut {
                // A call the cap cut off is not whole; nothing of it is run.
                self.calls.clear();
                return vec![provider::cut_short(self.wrote)];
            }
            let mut events = self.flush_calls();
            events.push(StreamEvent::Done { usage: self.usage });
            return events;
        }

        let value: Value = match serde_json::from_str(data) {
            Ok(v) => v,
            Err(e) => {
                return vec![StreamEvent::Error {
                    message: format!("the provider sent a malformed stream chunk: {e}"),
                    status: None,
                }]
            }
        };

        // An error object can arrive in place of a chunk, inside a 200.
        if let Some(error) = value.get("error") {
            return vec![stream_error(error)];
        }

        // Usage-only chunks have an empty `choices`, so this is recorded before
        // looking for content.
        if let Some(usage) = value.get("usage").filter(|u| !u.is_null()) {
            self.usage = read_usage(usage);
        }

        let mut events = match value
            .pointer("/choices/0/delta/content")
            .and_then(Value::as_str)
        {
            Some(text) if !text.is_empty() => {
                self.wrote = true;
                vec![StreamEvent::Delta(text.to_owned())]
            }
            // A chunk with a `finish_reason` and no content is the model
            // stopping; `[DONE]` is what actually ends the stream. `refusal` is
            // not rendered.
            _ => Vec::new(),
        };

        // A tool call's pieces: the first carries its `id` and name, later ones more of its
        // `arguments`, all keyed by `index`. Some servers (Ollama) send the whole call at once,
        // and a few send `arguments` as an object rather than a string.
        if let Some(deltas) = value.pointer("/choices/0/delta/tool_calls").and_then(Value::as_array) {
            for delta in deltas {
                let index = delta.get("index").and_then(Value::as_u64).unwrap_or(0);
                let call = self.calls.entry(index).or_default();
                if let Some(id) = delta.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()) {
                    call.id = id.to_owned();
                }
                if let Some(name) = delta.pointer("/function/name").and_then(Value::as_str).filter(|n| !n.is_empty()) {
                    call.name = name.to_owned();
                }
                match delta.pointer("/function/arguments") {
                    Some(Value::String(fragment)) => call.push(fragment),
                    Some(object @ Value::Object(_)) => call.push(&object.to_string()),
                    _ => {}
                }
            }
        }

        // The model has stopped: whatever calls it made are whole — unless it stopped at its cap.
        match value.pointer("/choices/0/finish_reason") {
            Some(Value::String(reason)) if reason == "length" => self.cut = true,
            Some(reason) if !reason.is_null() => events.extend(self.flush_calls()),
            _ => {}
        }
        events
    }

    /// Every pending tool call, in index order, as events — once.
    fn flush_calls(&mut self) -> Vec<StreamEvent> {
        std::mem::take(&mut self.calls)
            .into_iter()
            .filter(|(_, call)| !call.name.is_empty())
            .map(|(index, mut call)| {
                let invented = call.id.is_empty();
                if invented {
                    call.id = format!("call_{index}");
                }
                StreamEvent::ToolCall(ToolCall { invented, ..call.finish() })
            })
            .collect()
    }
}

/// Build an error event from an OpenAI-shaped error object.
fn stream_error(error: &Value) -> StreamEvent {
    let message = error
        .get("message")
        .and_then(Value::as_str)
        // Ollama and some proxies send `"error": "text"` rather than an object.
        .or_else(|| error.as_str())
        .unwrap_or("the provider reported an unspecified error")
        .to_owned();

    let status = error
        .get("code")
        .and_then(Value::as_str)
        .or_else(|| error.get("type").and_then(Value::as_str))
        .and_then(status_for_error_code)
        // Some servers put a numeric HTTP status in `code`, which is better than
        // any mapping.
        .or_else(|| {
            error
                .get("code")
                .and_then(Value::as_u64)
                .and_then(|c| u16::try_from(c).ok())
        });

    StreamEvent::Error { message, status }
}

/// Read the usage block. Absent fields count as zero rather than failing the
/// whole read, because a partial usage report is still useful.
fn read_usage(usage: &Value) -> Option<Usage> {
    let input = usage.get("prompt_tokens").and_then(Value::as_u64);
    let output = usage.get("completion_tokens").and_then(Value::as_u64);
    if input.is_none() && output.is_none() {
        return None;
    }
    Some(Usage {
        input_tokens: input.unwrap_or(0) as u32,
        output_tokens: output.unwrap_or(0) as u32,
    })
}

impl ChunkParser for OpenAiParser {
    fn push(&mut self, chunk: &[u8]) -> Vec<StreamEvent> {
        let frames = self.sse.push(chunk);
        let mut events = Vec::new();
        for frame in &frames {
            events.extend(self.on_frame(frame));
        }
        events
    }

    fn finish(&mut self) -> Vec<StreamEvent> {
        let frames = self.sse.finish();
        let mut events = Vec::new();
        for frame in &frames {
            events.extend(self.on_frame(frame));
        }
        if self.cut && !self.ended {
            // Stopped at the cap and never said `[DONE]`: cut short all the same.
            self.ended = true;
            self.calls.clear();
            events.push(provider::cut_short(self.wrote));
            return events;
        }
        // A stream that ended with no `[DONE]` and no `finish_reason` still made its calls.
        events.extend(self.flush_calls());
        events
    }

    /// This parser also serves `compatible`, whose endpoint is whatever the user
    /// typed into `ai.compatibleBaseUrl` — so the buffer ceiling here is the one
    /// most likely to actually fire, and the reason it has to be reported rather
    /// than silently truncate the answer.
    fn decode_failure(&self) -> Option<String> {
        self.sse.overflow_message()
    }
}

#[async_trait]
impl AiProvider for OpenAi {
    fn id(&self) -> &'static str {
        ID
    }

    async fn models(&self) -> Result<Vec<ModelInfo>> {
        let key = ApiKey::fetch(&self.secrets, ID)?;
        let spec = build_models_request(&self.base_url, Some(&key));
        let body = provider::fetch_json(ID, self.transport.as_ref(), spec).await?;

        let models = parse_models(&body, ID, false);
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
        let stages = stages(&self.base_url, &req, Some(&key), OPENAI_WIRE, openai_stages(&req));
        provider::stream_completion_in_stages(
            ask,
            self.transport.as_ref(),
            stages,
            Box::new(OpenAiParser::new()),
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
        ApiKey::new("sk-openai-test")
    }

    fn request() -> CompletionRequest {
        CompletionRequest::new("conv-1", "gpt-test", vec![Message::user("hello")])
    }

    fn events(parser: &mut OpenAiParser, chunks: &[&str]) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        for chunk in chunks {
            out.extend(parser.push(chunk.as_bytes()));
        }
        out.extend(parser.finish());
        out
    }

    // ── Request shape ────────────────────────────────────────────────────

    #[test]
    fn the_key_is_sent_as_a_bearer_header_and_never_in_the_url() {
        let spec = build_chat_request(API_BASE, &request(), Some(&key()), OPENAI_WIRE);

        assert_eq!(
            spec.header("authorization").unwrap().expose(),
            "Bearer sk-openai-test"
        );
        assert!(spec.header("authorization").unwrap().is_secret());
        assert!(!spec.url.contains("sk-openai"), "{}", spec.url);
        assert_eq!(spec.url, "https://api.openai.com/v1/chat/completions");
    }

    #[test]
    fn the_bearer_header_is_redacted_in_debug_output() {
        // The scheme prefix means the whole value is sensitive, not just a
        // substring of it.
        let spec = build_chat_request(API_BASE, &request(), Some(&key()), OPENAI_WIRE);
        let rendered = format!("{spec:?}");
        assert!(!rendered.contains("sk-openai-test"), "{rendered}");
    }

    #[test]
    fn no_authorization_header_is_sent_when_there_is_no_key() {
        // An empty Authorization header is a malformed request to some servers,
        // and a local Ollama wants none at all.
        let spec = build_chat_request("http://localhost:11434/v1", &request(), None, COMPATIBLE_WIRE);
        assert!(spec.header("authorization").is_none());
    }

    #[test]
    fn openai_gets_the_modern_token_field_and_compatible_gets_the_portable_one() {
        // Sending the wrong one is a 400: newer OpenAI models reject `max_tokens`,
        // and most compatible servers only understand it.
        let openai = build_chat_request(API_BASE, &request(), Some(&key()), OPENAI_WIRE);
        let body: Value = serde_json::from_str(&openai.body_str()).unwrap();
        assert_eq!(body["max_completion_tokens"], 4096);
        assert!(body.get("max_tokens").is_none());

        let compatible = build_chat_request("http://localhost:11434/v1", &request(), None, COMPATIBLE_WIRE);
        let body: Value = serde_json::from_str(&compatible.body_str()).unwrap();
        assert_eq!(body["max_tokens"], 4096);
        assert!(body.get("max_completion_tokens").is_none());
    }

    #[test]
    fn usage_is_requested_only_where_the_field_is_known_to_be_accepted() {
        // Several compatible servers reject unknown request fields outright, and
        // the request succeeding matters more than the token count.
        let openai = build_chat_request(API_BASE, &request(), Some(&key()), OPENAI_WIRE);
        let body: Value = serde_json::from_str(&openai.body_str()).unwrap();
        assert_eq!(body["stream_options"]["include_usage"], true);

        let compatible = build_chat_request("http://x.test/v1", &request(), None, COMPATIBLE_WIRE);
        let body: Value = serde_json::from_str(&compatible.body_str()).unwrap();
        assert!(body.get("stream_options").is_none());
    }

    #[test]
    fn a_system_prompt_becomes_the_first_message_for_this_api() {
        // The opposite of Anthropic and Gemini, which take it as its own field.
        let req = CompletionRequest {
            system: Some("Be terse.".into()),
            ..request()
        };
        let spec = build_chat_request(API_BASE, &req, Some(&key()), OPENAI_WIRE);
        let body: Value = serde_json::from_str(&spec.body_str()).unwrap();

        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][0]["content"], "Be terse.");
        assert_eq!(body["messages"][1]["role"], "user");
        assert_eq!(body["stream"], true);
    }

    #[test]
    fn a_base_url_with_a_trailing_slash_does_not_produce_a_double_slash() {
        let spec = build_chat_request("http://localhost:1234/v1/", &request(), None, COMPATIBLE_WIRE);
        assert_eq!(spec.url, "http://localhost:1234/v1/chat/completions");
    }

    // ── Stream framing ───────────────────────────────────────────────────

    #[test]
    fn a_normal_stream_yields_deltas_then_done_with_usage() {
        let mut parser = OpenAiParser::new();
        let out = events(
            &mut parser,
            &[
                "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\", world\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":7,\"completion_tokens\":3}}\n\n",
                "data: [DONE]\n\n",
            ],
        );

        assert_eq!(
            out,
            vec![
                StreamEvent::Delta("Hello".into()),
                StreamEvent::Delta(", world".into()),
                StreamEvent::Done {
                    usage: Some(Usage {
                        input_tokens: 7,
                        output_tokens: 3
                    })
                },
            ]
        );
    }

    /// The bug hunt's #1, for OpenAI and every OpenAI-compatible endpoint: `finish_reason:
    /// "length"` is the model stopped at `max_completion_tokens` / `max_tokens`, mid-answer.
    #[test]
    fn a_stream_stopped_at_the_output_cap_ends_cut_short_not_finished() {
        let mut parser = OpenAiParser::new();
        let out = events(
            &mut parser,
            &[
                "data: {\"choices\":[{\"delta\":{\"content\":\"The first half of a rew\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
                "data: [DONE]\n\n",
            ],
        );
        assert_eq!(out.first(), Some(&StreamEvent::Delta("The first half of a rew".into())));
        assert!(!out.iter().any(|e| matches!(e, StreamEvent::Done { .. })), "never finished: {out:?}");
        match out.last() {
            Some(StreamEvent::Error { message, .. }) => assert!(message.contains("cut short"), "{message}"),
            other => panic!("{other:?}"),
        }
        // And a stream that ends without `[DONE]` after the same stop says so too.
        let mut parser = OpenAiParser::new();
        let out = events(
            &mut parser,
            &[
                "data: {\"choices\":[{\"delta\":{\"content\":\"Half\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
            ],
        );
        assert!(matches!(out.last(), Some(StreamEvent::Error { .. })), "{out:?}");
    }

    #[test]
    fn the_done_sentinel_is_recognised_and_not_parsed_as_json() {
        // Parsing it would produce a spurious malformed-chunk error on every
        // successful stream.
        let mut parser = OpenAiParser::new();
        assert_eq!(
            parser.push(b"data: [DONE]\n\n"),
            vec![StreamEvent::Done { usage: None }]
        );
    }

    #[test]
    fn a_chunk_split_mid_json_across_two_reads_still_produces_its_delta() {
        let mut parser = OpenAiParser::new();

        assert!(parser.push(b"data: {\"choices\":[{\"delta\":{\"cont").is_empty());
        assert_eq!(
            parser.push(b"ent\":\"split\"}}]}\n\n"),
            vec![StreamEvent::Delta("split".into())]
        );
    }

    #[test]
    fn a_done_sentinel_split_across_two_reads_still_terminates_the_stream() {
        let mut parser = OpenAiParser::new();
        assert!(parser.push(b"data: [DO").is_empty());
        assert_eq!(
            parser.push(b"NE]\n\n"),
            vec![StreamEvent::Done { usage: None }]
        );
    }

    #[test]
    fn an_error_object_mid_stream_becomes_an_error_event_with_a_mapped_status() {
        let mut parser = OpenAiParser::new();
        let out = events(
            &mut parser,
            &[
                "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
                "data: {\"error\":{\"message\":\"Rate limit reached\",\"type\":\"rate_limit_exceeded\"}}\n\n",
            ],
        );

        assert_eq!(out[0], StreamEvent::Delta("partial".into()));
        assert_eq!(
            out[1],
            StreamEvent::Error {
                message: "Rate limit reached".into(),
                status: Some(429)
            }
        );
    }

    #[test]
    fn a_numeric_error_code_is_preferred_over_the_string_mapping() {
        // Some compatible servers report the real HTTP status in `code`, which
        // beats any table lookup.
        let mut parser = OpenAiParser::new();
        let out = parser.push(b"data: {\"error\":{\"message\":\"nope\",\"code\":503}}\n\n");

        assert_eq!(
            out[0],
            StreamEvent::Error {
                message: "nope".into(),
                status: Some(503)
            }
        );
    }

    #[test]
    fn an_ollama_style_bare_string_error_still_produces_a_message() {
        let mut parser = OpenAiParser::new();
        let out = parser.push(b"data: {\"error\":\"model 'llama9' not found\"}\n\n");

        assert_eq!(
            out[0],
            StreamEvent::Error {
                message: "model 'llama9' not found".into(),
                status: None
            }
        );
    }

    #[test]
    fn error_codes_that_need_different_user_responses_stay_distinguishable() {
        // Spec §10.
        assert_eq!(status_for_error_code("invalid_api_key"), Some(401));
        assert_eq!(status_for_error_code("rate_limit_exceeded"), Some(429));
        assert_eq!(status_for_error_code("context_length_exceeded"), Some(400));
        assert_eq!(status_for_error_code("model_not_found"), Some(404));
        assert_eq!(status_for_error_code("something_new"), None);
    }

    #[test]
    fn malformed_json_produces_an_error_event_and_never_panics() {
        let mut parser = OpenAiParser::new();
        let out = parser.push(b"data: {\"choices\":[{\"delta\":\n\n");

        assert_eq!(out.len(), 1);
        match &out[0] {
            StreamEvent::Error { message, .. } => assert!(message.contains("malformed"), "{message}"),
            other => panic!("expected an Error event, got {other:?}"),
        }
    }

    #[test]
    fn a_tool_call_delta_is_never_rendered_as_text_and_one_with_no_name_is_no_call() {
        let mut parser = OpenAiParser::new();
        assert!(parser
            .push(b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0}]}}]}\n\n")
            .is_empty());
        assert_eq!(parser.push(b"data: [DONE]\n\n"), vec![StreamEvent::Done { usage: None }]);
    }

    #[test]
    fn a_null_usage_field_is_not_mistaken_for_a_report() {
        // Every content chunk carries `"usage": null` when include_usage is on.
        let mut parser = OpenAiParser::new();
        let out = events(
            &mut parser,
            &[
                "data: {\"choices\":[{\"delta\":{\"content\":\"x\"}}],\"usage\":null}\n\n",
                "data: [DONE]\n\n",
            ],
        );
        assert_eq!(out.last(), Some(&StreamEvent::Done { usage: None }));
    }

    // ── Reasoning effort ─────────────────────────────────────────────────

    fn body_of(spec: &HttpRequestSpec) -> Value {
        serde_json::from_str(&spec.body_str()).unwrap()
    }

    #[test]
    fn openai_is_left_at_its_own_effort_and_think_harder_asks_for_medium_then_steps_down() {
        // A model's own default is the quickest it offers — GPT-5.1 and later default to no
        // reasoning at all — so nothing is sent unless the user asked for harder thinking.
        let shipped = stages(API_BASE, &request(), Some(&key()), OPENAI_WIRE, openai_stages(&request()));
        assert_eq!(shipped.len(), 1, "nothing to step down from");
        assert!(body_of(&shipped[0].spec).get("reasoning_effort").is_none());

        let harder = CompletionRequest { think_harder: true, ..request() };
        let harder = stages(API_BASE, &harder, Some(&key()), OPENAI_WIRE, openai_stages(&harder));
        assert_eq!(harder.iter().map(|s| s.name).collect::<Vec<_>>(), [EFFORT_MEDIUM, NO_EFFORT]);
        assert_eq!(body_of(&harder[0].spec)["reasoning_effort"], "medium");
        assert!(body_of(&harder[1].spec).get("reasoning_effort").is_none());
    }

    #[test]
    fn a_compatible_endpoint_is_never_sent_reasoning_effort() {
        let plain = stages("http://localhost:11434/v1", &request(), None, COMPATIBLE_WIRE, compatible_stages(&request()));
        assert_eq!(plain.len(), 1, "nothing to step down to without tools");
        assert!(body_of(&plain[0].spec).get("reasoning_effort").is_none());
    }

    #[tokio::test]
    async fn a_model_that_does_not_reason_refuses_the_effort_once_and_is_asked_without_it() {
        let transport = FakeTransport::new();
        transport.push(FakeHttpResponse::error(
            400,
            r#"{"error":{"message":"Unrecognized request argument supplied: reasoning_effort","type":"invalid_request_error"}}"#,
        ));
        transport.push(FakeHttpResponse::ok(vec![
            "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
            "data: [DONE]\n\n",
        ]));
        let req = CompletionRequest { think_harder: true, ..CompletionRequest::new("c", "gpt-4.1-effort-test", vec![Message::user("hello")]) };
        let (tx, mut rx) = mpsc::channel(16);
        provider::stream_completion_in_stages(
            provider::Ask::start(ID, "gpt-4.1-effort-test"),
            &transport,
            stages(API_BASE, &req, Some(&key()), OPENAI_WIRE, openai_stages(&req)),
            Box::new(OpenAiParser::new()),
            &tx,
        )
        .await
        .unwrap();
        drop(tx);
        let mut text = String::new();
        while let Some(event) = rx.recv().await {
            if let StreamEvent::Delta(t) = event {
                text.push_str(&t);
            }
        }
        assert_eq!(text, "hi");
        let sent = transport.sent();
        assert_eq!(body_of(&sent[0])["reasoning_effort"], "medium");
        assert!(body_of(&sent[1]).get("reasoning_effort").is_none());
    }

    // ── Tools ────────────────────────────────────────────────────────────

    use crate::ai::tools::{Policy, ToolCall, ToolResult, ToolRound, ToolSpec};

    fn search_spec() -> ToolSpec {
        ToolSpec {
            name: "search_clips".into(),
            description: "Search the clipboard history.".into(),
            input_schema: json!({"type": "object", "properties": {"query": {"type": "string"}}}),
            policy: Policy::Auto,
        }
    }

    fn round() -> ToolRound {
        ToolRound {
            text: String::new(),
            calls: vec![ToolCall { id: "call_abc".into(), name: "search_clips".into(), input: json!({"query": "tracking"}), echo: None, invented: false }],
            results: vec![ToolResult {
                call_id: "call_abc".into(),
                name: "search_clips".into(),
                content: json!({"data": {"count": 1}}),
                is_error: false,
                source_clips: Vec::new(),
            }],
            replay: None,
        }
    }

    #[test]
    fn tools_are_functions_and_a_round_is_tool_calls_then_tool_messages() {
        let req = CompletionRequest { tools: vec![search_spec()], tool_rounds: vec![round()], ..request() };
        let body = body_of(&build_chat_request(API_BASE, &req, Some(&key()), OPENAI_WIRE));
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["tools"][0]["function"]["name"], "search_clips");
        assert_eq!(body["tools"][0]["function"]["parameters"]["type"], "object");
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages[1]["role"], "assistant");
        assert_eq!(messages[1]["content"], Value::Null);
        assert_eq!(messages[1]["tool_calls"][0]["id"], "call_abc");
        let arguments: Value = serde_json::from_str(messages[1]["tool_calls"][0]["function"]["arguments"].as_str().unwrap()).unwrap();
        assert_eq!(arguments, json!({"query": "tracking"}));
        assert_eq!(messages[2], json!({"role": "tool", "tool_call_id": "call_abc", "content": "{\"data\":{\"count\":1}}"}));

        let last = CompletionRequest { tool_choice: ToolChoice::None, ..req };
        assert_eq!(body_of(&build_chat_request(API_BASE, &last, Some(&key()), OPENAI_WIRE))["tool_choice"], "none");
    }

    #[test]
    fn a_local_model_that_refuses_tools_is_asked_without_them_but_only_before_any_tool_round() {
        let first = CompletionRequest { tools: vec![search_spec()], ..request() };
        let shapes = compatible_stages(&first);
        assert_eq!(shapes.iter().map(|(n, _)| *n).collect::<Vec<_>>(), [WITH_TOOLS, NO_TOOLS]);
        let built = stages("http://localhost:11434/v1", &first, None, COMPATIBLE_WIRE, shapes);
        assert!(body_of(&built[0].spec).get("tools").is_some());
        assert!(body_of(&built[1].spec).get("tools").is_none());

        let later = CompletionRequest { tool_rounds: vec![round()], ..first };
        assert_eq!(compatible_stages(&later).len(), 1, "a tool history cannot be sent without its tools");
    }

    /// Two calls, their fragments interleaved and cut mid-string, as OpenAI streams parallel calls.
    const PARALLEL_CALLS: &[&str] = &[
        "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":null,\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"search_clips\",\"arguments\":\"\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"query\\\":\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":1,\"id\":\"call_2\",\"type\":\"function\",\"function\":{\"name\":\"search_notes\",\"arguments\":\"{\\\"query\\\": \\\"lease\\\"}\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\" \\\"tracking\\\"}\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n",
    ];

    #[test]
    fn parallel_tool_calls_streamed_in_fragments_arrive_whole_and_in_order_however_cut() {
        let joined: String = PARALLEL_CALLS.concat();
        let expected = vec![
            StreamEvent::ToolCall(ToolCall { id: "call_1".into(), name: "search_clips".into(), input: json!({"query": "tracking"}), echo: None, invented: false }),
            StreamEvent::ToolCall(ToolCall { id: "call_2".into(), name: "search_notes".into(), input: json!({"query": "lease"}), echo: None, invented: false }),
            StreamEvent::Done { usage: None },
        ];
        for cut in [1usize, 5, 50, joined.len()] {
            let mut parser = OpenAiParser::new();
            let mut out = Vec::new();
            for chunk in joined.as_bytes().chunks(cut) {
                out.extend(parser.push(chunk));
            }
            out.extend(parser.finish());
            assert_eq!(out, expected, "cut every {cut} bytes");
        }
    }

    #[test]
    fn a_whole_call_in_one_chunk_with_object_arguments_and_no_id_is_read_too() {
        // Ollama's OpenAI-compatible endpoint: one chunk, `arguments` sometimes an object.
        let mut parser = OpenAiParser::new();
        let out = events(
            &mut parser,
            &[
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"name\":\"recent_clips\",\"arguments\":{\"limit\":3}}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
                "data: [DONE]\n\n",
            ],
        );
        assert_eq!(
            out,
            vec![
                StreamEvent::ToolCall(ToolCall { id: "call_0".into(), name: "recent_clips".into(), input: json!({"limit": 3}), echo: None, invented: true }),
                StreamEvent::Done { usage: None },
            ]
        );
    }

    // ── Model list ───────────────────────────────────────────────────────

    #[test]
    fn models_are_read_from_the_api_and_flagged_with_the_callers_locality() {
        let body: Value = serde_json::from_str(
            r#"{"object":"list","data":[{"id":"gpt-test","object":"model"},{"id":"o-test"}]}"#,
        )
        .unwrap();

        let hosted = parse_models(&body, ID, false);
        assert_eq!(hosted.len(), 2);
        assert_eq!(hosted[0].id, "gpt-test");
        assert_eq!(hosted[0].display_name, "gpt-test");
        assert!(hosted.iter().all(|m| !m.local));

        // The same function reads Ollama's list, where everything is local.
        let local = parse_models(&body, "compatible", true);
        assert!(local.iter().all(|m| m.local && m.provider == "compatible"));
    }

    #[test]
    fn a_model_list_of_the_wrong_shape_yields_no_models() {
        assert!(parse_models(&json!({"models": []}), ID, false).is_empty());
    }

    // ── End to end, through the transport seam ───────────────────────────

    #[tokio::test]
    async fn a_429_surfaces_the_status_and_message_rather_than_a_generic_failure() {
        let transport = FakeTransport::new();
        // Twice, because a 429 is retried once — `provider::is_retryable`. The
        // *second* rejection is the one the user is told about, and it must still
        // carry the provider's own status and words rather than "AI failed".
        for _ in 0..2 {
            transport.push(FakeHttpResponse::error(
                429,
                r#"{"error":{"message":"Rate limit reached for gpt-test","type":"tokens"}}"#,
            ));
        }

        let (tx, _rx) = mpsc::channel(4);
        let err = provider::stream_completion(
            provider::Ask::start(ID, "gpt-test"),
            &transport,
            build_chat_request(API_BASE, &request(), Some(&key()), OPENAI_WIRE),
            Box::new(OpenAiParser::new()),
            &tx,
        )
        .await
        .unwrap_err();

        assert_eq!(err.status(), Some(429));
        assert!(err.to_string().contains("Rate limit reached"), "{err}");
    }

    #[tokio::test]
    async fn a_busy_provider_is_retried_once_and_the_answer_arrives() {
        // The user's report: Gemini answered 503 for a model that had worked minutes
        // earlier, and Dibs surfaced it as a failed request. Google's own remedy for
        // that status is "try again", so the app should try before saying no.
        let transport = FakeTransport::new();
        transport.push(FakeHttpResponse::error(
            503,
            r#"{"error":{"message":"The model is overloaded. Please try again later.","code":503}}"#,
        ));
        transport.push(FakeHttpResponse::ok(vec![
            "data: {\"choices\":[{\"delta\":{\"content\":\"recovered\"}}]}\n\n",
            "data: [DONE]\n\n",
        ]));

        let (tx, mut rx) = mpsc::channel(8);
        provider::stream_completion(
            provider::Ask::start(ID, "gpt-test"),
            &transport,
            build_chat_request(API_BASE, &request(), Some(&key()), OPENAI_WIRE),
            Box::new(OpenAiParser::new()),
            &tx,
        )
        .await
        .expect("the retry should have succeeded");

        let mut text = String::new();
        while let Ok(event) = rx.try_recv() {
            if let provider::StreamEvent::Delta(chunk) = event {
                text.push_str(&chunk);
            }
        }
        assert_eq!(text, "recovered");
    }

    #[tokio::test]
    async fn a_rejected_key_is_not_retried() {
        // Only one response is queued. A 401 needs a different key, not a second
        // attempt, so retrying would double the wait before the user reads the one
        // message that helps — and would exhaust the queue, which is how this test
        // detects the mistake.
        let transport = FakeTransport::new();
        transport.push(FakeHttpResponse::error(
            401,
            r#"{"error":{"message":"Incorrect API key provided"}}"#,
        ));

        let (tx, _rx) = mpsc::channel(4);
        let err = provider::stream_completion(
            provider::Ask::start(ID, "gpt-test"),
            &transport,
            build_chat_request(API_BASE, &request(), Some(&key()), OPENAI_WIRE),
            Box::new(OpenAiParser::new()),
            &tx,
        )
        .await
        .unwrap_err();

        assert_eq!(err.status(), Some(401));
        assert!(err.to_string().contains("Incorrect API key"), "{err}");
    }

    #[tokio::test]
    async fn a_full_stream_arrives_as_events_in_order() {
        let transport = FakeTransport::new();
        transport.push(FakeHttpResponse::ok(vec![
            "data: {\"choices\":[{\"delta\":{\"content\":\"one\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\" two\"}}]}\n\n",
            "data: [DONE]\n\n",
        ]));

        let (tx, mut rx) = mpsc::channel(16);
        provider::stream_completion(
            provider::Ask::start(ID, "gpt-test"),
            &transport,
            build_chat_request(API_BASE, &request(), Some(&key()), OPENAI_WIRE),
            Box::new(OpenAiParser::new()),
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
                StreamEvent::Done { usage: None },
            ]
        );
    }
}
