//! Anthropic, over the Messages API.
//!
//! Four things about this provider are not obvious and are why the request
//! builder and the frame parser are separate pure functions rather than inlined
//! into one `complete`:
//!
//! 1. **The system prompt is a top-level field.** The Messages API rejects a
//!    `system` role inside `messages` with a 400, so `CompletionRequest`'s
//!    system turns have to be hoisted out. That is a transformation worth
//!    asserting rather than hoping about.
//! 2. **Usage arrives in two halves.** `input_tokens` comes in `message_start`
//!    and the final `output_tokens` in `message_delta`, so the parser has to
//!    accumulate across frames to report a complete `Usage` at the end.
//! 3. **A tool round's assistant turn goes back exactly as it came.** Current Claude models
//!    think without being asked, and a turn that ends in `tool_use` carries signed `thinking`
//!    (and sometimes `redacted_thinking`) blocks that the next request must repeat unchanged,
//!    in order. The parser keeps every block and hands the turn over as a
//!    `StreamEvent::Replay`; the builder sends it back verbatim.
//! 4. **Errors arrive mid-stream with no HTTP status**, as an `event: error`
//!    frame inside a 200 response. Spec §10 wants a status the UI can branch
//!    on, so the error *type* is mapped to the status the same failure would
//!    have produced pre-stream.

use super::provider::{
    self, AiError, AiProvider, ApiKey, ChunkParser, CompletionRequest, HeaderValue, HttpMethod,
    HttpRequestSpec, HttpTransport, ModelInfo, Result, SseBuffer, SseFrame, StreamEvent,
    Usage,
};
use super::tools::{self, PendingCall, ToolChoice};
use crate::secrets::Secrets;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::sync::mpsc;

/// Stable id: the `ai.defaultProvider` variant, and the keychain account the key
/// is stored under.
pub const ID: &str = "anthropic";

const API_BASE: &str = "https://api.anthropic.com";

/// Pinned rather than tracking "latest". The Messages API's response shape is
/// versioned by this header, and the SSE event names this module parses are the
/// ones this version emits — letting it float would let a server-side change
/// break streaming with no code change on our side.
const API_VERSION: &str = "2023-06-01";

/// Anthropic over HTTP.
///
/// Holds a transport and a keychain handle, and deliberately no key: the key is
/// read per call so it cannot go stale, cannot outlive the request, and cannot
/// appear in a future derived `Debug`.
pub struct Anthropic {
    transport: Arc<dyn HttpTransport>,
    secrets: Arc<Secrets>,
    base_url: String,
}

impl Anthropic {
    pub fn new(transport: Arc<dyn HttpTransport>, secrets: Arc<Secrets>) -> Self {
        Self {
            transport,
            secrets,
            base_url: API_BASE.to_owned(),
        }
    }

    /// Point at a different origin. Exists for tests and for users behind an
    /// enterprise gateway that proxies the Anthropic API.
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }
}

/// Trim one trailing slash so a base URL works whether or not the user's
/// setting ends in one. Shared with the other providers via `super::join`.
fn url(base: &str, path: &str) -> String {
    super::join(base, path)
}

/// Build the streaming Messages request. Pure, so the exact wire format is
/// assertable without a socket.
pub(crate) fn build_completion_request(
    base_url: &str,
    req: &CompletionRequest,
    key: &ApiKey,
) -> HttpRequestSpec {
    let mut messages: Vec<Value> = req
        .dialogue()
        .map(|m| json!({ "role": m.role.as_str(), "content": m.content }))
        .collect();
    // Each tool round is an assistant turn of `tool_use` blocks and a user turn of their
    // `tool_result`s, after the question — the order the Messages API requires.
    for round in &req.tool_rounds {
        // The turn exactly as it streamed when there is one: its `thinking` and
        // `redacted_thinking` blocks must come back unchanged, signatures and all, or the API
        // refuses the round (`tools::Replay`). Rebuilt from text and calls otherwise.
        let content = match &round.replay {
            Some(replay) if replay.provider == ID => replay.content.clone(),
            _ => {
                let mut content = Vec::new();
                if !round.text.trim().is_empty() {
                    content.push(json!({ "type": "text", "text": round.text }));
                }
                for call in &round.calls {
                    content.push(json!({
                        "type": "tool_use",
                        "id": call.id,
                        "name": call.name,
                        "input": tools::input_object(&call.input),
                    }));
                }
                Value::Array(content)
            }
        };
        messages.push(json!({ "role": "assistant", "content": content }));
        let results: Vec<Value> = round
            .results
            .iter()
            .map(|result| {
                let mut block = json!({
                    "type": "tool_result",
                    "tool_use_id": result.call_id,
                    "content": result.content_text(),
                });
                if result.is_error {
                    block["is_error"] = json!(true);
                }
                block
            })
            .collect();
        messages.push(json!({ "role": "user", "content": results }));
    }

    let mut body = json!({
        "model": req.model,
        "max_tokens": req.max_tokens,
        "stream": true,
        "messages": messages,
    });

    // Hoisted out of `messages`, because a `system` role in the list is a 400.
    if let Some(system) = req.effective_system() {
        body["system"] = json!(system);
    }
    // Omitted rather than defaulted when the user did not choose one: the
    // provider's own default is a better guess than any number Dibs invents.
    if let Some(temperature) = req.temperature {
        body["temperature"] = json!(temperature);
    }
    // Listed whenever the history holds a tool call: a request with `tool_use` blocks and no
    // `tools` is refused. On the round after the last, the model may not call one.
    if req.uses_tools() {
        body["tools"] = json!(req
            .tools
            .iter()
            .map(|tool| json!({
                "name": tool.name,
                "description": tool.description,
                "input_schema": tool.input_schema,
            }))
            .collect::<Vec<_>>());
        if req.tool_choice == ToolChoice::None {
            body["tool_choice"] = json!({ "type": "none" });
        }
    }

    HttpRequestSpec {
        method: HttpMethod::Post,
        url: url(base_url, "/v1/messages"),
        headers: vec![
            ("x-api-key".into(), HeaderValue::Secret(key.clone())),
            ("anthropic-version".into(), HeaderValue::Plain(API_VERSION.into())),
            ("content-type".into(), HeaderValue::Plain("application/json".into())),
            ("accept".into(), HeaderValue::Plain("text/event-stream".into())),
        ],
        body: Some(body.to_string().into_bytes()),
    }
}

/// Build the model-list request.
pub(crate) fn build_models_request(base_url: &str, key: &ApiKey) -> HttpRequestSpec {
    HttpRequestSpec {
        method: HttpMethod::Get,
        url: url(base_url, "/v1/models"),
        headers: vec![
            ("x-api-key".into(), HeaderValue::Secret(key.clone())),
            ("anthropic-version".into(), HeaderValue::Plain(API_VERSION.into())),
        ],
        body: None,
    }
}

/// Read a `/v1/models` response.
pub(crate) fn parse_models(body: &Value) -> Vec<ModelInfo> {
    body.get("data")
        .and_then(Value::as_array)
        .map(|models| {
            models
                .iter()
                .filter_map(|m| {
                    let id = m.get("id").and_then(Value::as_str)?;
                    Some(ModelInfo {
                        id: id.to_owned(),
                        display_name: m
                            .get("display_name")
                            .and_then(Value::as_str)
                            .unwrap_or(id)
                            .to_owned(),
                        provider: ID.to_owned(),
                        // Anthropic is a hosted API; nothing here runs locally.
                        local: false,
                        // Not published by this endpoint. `None` rather than a
                        // guessed number, so the UI can omit it instead of
                        // showing something wrong.
                        context_window: None,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Map an Anthropic error *type* to the HTTP status the same failure carries
/// when it happens before the stream opens.
///
/// Mid-stream errors arrive inside a 200 response, so there is no real status to
/// report — but spec §10 needs the UI to tell "your key is wrong" from "you are
/// being throttled", and these type strings are the only signal available.
/// Best-effort by nature: an unrecognised type yields `None` rather than a
/// misleading number.
fn status_for_error_type(error_type: &str) -> Option<u16> {
    match error_type {
        "invalid_request_error" => Some(400),
        "authentication_error" => Some(401),
        "permission_error" => Some(403),
        "not_found_error" => Some(404),
        "request_too_large" => Some(413),
        "rate_limit_error" => Some(429),
        "api_error" => Some(500),
        "overloaded_error" => Some(529),
        _ => None,
    }
}

/// Frames Anthropic's SSE stream into `StreamEvent`s.
///
/// Stateful because usage accumulates across frames — see this module's header.
#[derive(Debug, Default)]
pub struct AnthropicParser {
    sse: SseBuffer,
    input_tokens: u32,
    output_tokens: u32,
    /// Every content block of the turn, by index, as it streams — for the [`StreamEvent::Replay`]
    /// a tool round has to send back unchanged.
    blocks: BTreeMap<u64, Block>,
    /// Bytes held in `blocks`. Past [`MAX_REPLAY_BYTES`] the turn is not kept for replay: a
    /// partial one would be refused anyway, and the round is rebuilt from its text and calls.
    held: usize,
    /// Answer text has been handed on.
    wrote: bool,
    /// `message_delta` said the model stopped at `max_tokens` (or the context window): the turn
    /// ends cut short, not done (`provider::cut_short`).
    cut: bool,
}

/// The most a turn may hold for replay. Thinking under the default `display: "omitted"` is
/// empty and its signature a few hundred bytes; a summarized one is a few kilobytes.
const MAX_REPLAY_BYTES: usize = 1024 * 1024;

/// One content block of a streaming turn.
#[derive(Debug)]
enum Block {
    /// `thinking`, with its text and its signature — both sent back unchanged.
    Thinking { thinking: String, signature: String },
    Text(String),
    Tool(PendingCall),
    /// The call, finished at `content_block_stop`, as the replay sends it.
    ToolDone(Value),
    /// `redacted_thinking`, or a block type this parser does not know: replayed exactly as it
    /// started, since neither streams deltas Dibs reads.
    Whole(Value),
}

impl AnthropicParser {
    pub fn new() -> Self {
        Self::default()
    }

    fn usage(&self) -> Option<Usage> {
        // All-zero means the provider told us nothing, which is different from
        // "this answer was free".
        if self.input_tokens == 0 && self.output_tokens == 0 {
            None
        } else {
            Some(Usage {
                input_tokens: self.input_tokens,
                output_tokens: self.output_tokens,
            })
        }
    }

    /// Turn one frame into events. Pure apart from the accumulated usage.
    pub fn on_frame(&mut self, frame: &SseFrame) -> Vec<StreamEvent> {
        // `event: ping` with no data, and blank keep-alives.
        if frame.data.is_empty() {
            return Vec::new();
        }

        let value: Value = match serde_json::from_str(&frame.data) {
            Ok(v) => v,
            // Never a panic: a provider or proxy that emits one bad frame must
            // produce a visible error, not take the app down (spec §10).
            Err(e) => {
                return vec![StreamEvent::Error {
                    message: format!("Anthropic sent a malformed stream event: {e}"),
                    status: None,
                }]
            }
        };

        // The `type` inside data is authoritative; the `event:` field duplicates
        // it. Trusting data means the parser still works if a proxy strips the
        // SSE event names, which some do.
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .or(frame.event.as_deref())
            .unwrap_or_default();

        match kind {
            "message_start" => {
                if let Some(usage) = value.pointer("/message/usage") {
                    self.record_usage(usage);
                }
                Vec::new()
            }
            "content_block_start" => {
                // Every block is kept, in order, for a tool round's replay. A `tool_use` opens with
                // its id and name and is whole at `content_block_stop`; `thinking` fills from
                // `thinking_delta`s and its `signature_delta`; `redacted_thinking` arrives whole.
                let index = value.get("index").and_then(Value::as_u64).unwrap_or(0);
                let start = value.get("content_block").cloned().unwrap_or(Value::Null);
                let field = |name: &str| start.get(name).and_then(Value::as_str).unwrap_or_default().to_owned();
                let block = match start.get("type").and_then(Value::as_str) {
                    Some("tool_use") => Block::Tool(PendingCall::new(field("id"), field("name"))),
                    Some("thinking") => Block::Thinking { thinking: field("thinking"), signature: field("signature") },
                    Some("text") => Block::Text(field("text")),
                    _ => Block::Whole(start.clone()),
                };
                self.hold(start.to_string().len());
                self.blocks.insert(index, block);
                Vec::new()
            }
            "content_block_delta" => {
                // `text_delta` is the answer; the rest is kept for the replay and never rendered —
                // showing the model's thinking, or raw tool JSON, as prose would be worse than
                // showing nothing.
                let index = value.get("index").and_then(Value::as_u64).unwrap_or(0);
                let piece = |name: &str| value.pointer(&format!("/delta/{name}")).and_then(Value::as_str);
                match value.pointer("/delta/type").and_then(Value::as_str) {
                    Some("input_json_delta") => {
                        if let (Some(Block::Tool(call)), Some(fragment)) = (self.blocks.get_mut(&index), piece("partial_json")) {
                            call.push(fragment);
                        }
                        Vec::new()
                    }
                    Some("thinking_delta") => {
                        let text = piece("thinking").unwrap_or_default();
                        self.hold(text.len());
                        if let Some(Block::Thinking { thinking, .. }) = self.blocks.get_mut(&index) {
                            thinking.push_str(text);
                        }
                        Vec::new()
                    }
                    Some("signature_delta") => {
                        let text = piece("signature").unwrap_or_default();
                        self.hold(text.len());
                        if let Some(Block::Thinking { signature, .. }) = self.blocks.get_mut(&index) {
                            signature.push_str(text);
                        }
                        Vec::new()
                    }
                    _ => match piece("text") {
                        Some(text) if !text.is_empty() => {
                            self.hold(text.len());
                            match self.blocks.entry(index).or_insert_with(|| Block::Text(String::new())) {
                                Block::Text(kept) => kept.push_str(text),
                                // Text arriving in a block that is not text is not Messages-API
                                // shaped; the replay is abandoned rather than sent wrong.
                                _ => self.held = MAX_REPLAY_BYTES + 1,
                            }
                            self.wrote = true;
                            vec![StreamEvent::Delta(text.to_owned())]
                        }
                        _ => Vec::new(),
                    },
                }
            }
            "content_block_stop" => {
                let index = value.get("index").and_then(Value::as_u64).unwrap_or(0);
                match self.blocks.remove(&index) {
                    Some(Block::Tool(call)) => {
                        let call = call.finish();
                        self.blocks.insert(
                            index,
                            Block::ToolDone(json!({
                                "type": "tool_use",
                                "id": call.id,
                                "name": call.name,
                                "input": tools::input_object(&call.input),
                            })),
                        );
                        vec![StreamEvent::ToolCall(call)]
                    }
                    Some(other) => {
                        self.blocks.insert(index, other);
                        Vec::new()
                    }
                    None => Vec::new(),
                }
            }
            "message_delta" => {
                if let Some(usage) = value.get("usage") {
                    self.record_usage(usage);
                }
                let reason = value.pointer("/delta/stop_reason").and_then(Value::as_str);
                self.cut |= matches!(reason, Some("max_tokens" | "model_context_window_exceeded"));
                Vec::new()
            }
            // Stopped at the cap: whatever call was being written is broken, and the turn is over.
            "message_stop" if self.cut => vec![provider::cut_short(self.wrote)],
            "message_stop" => {
                let mut events = Vec::new();
                if let Some(turn) = self.replay() {
                    events.push(StreamEvent::Replay(turn));
                }
                events.push(StreamEvent::Done { usage: self.usage() });
                events
            }
            "error" => {
                let error = value.get("error");
                let message = error
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("Anthropic reported an unspecified error")
                    .to_owned();
                let status = error
                    .and_then(|e| e.get("type"))
                    .and_then(Value::as_str)
                    .and_then(status_for_error_type);
                vec![StreamEvent::Error { message, status }]
            }
            // `ping`, and anything added later. Ignored rather than treated as an
            // error, so a new event type is a no-op instead of a broken stream.
            _ => Vec::new(),
        }
    }

    fn hold(&mut self, bytes: usize) {
        self.held = self.held.saturating_add(bytes);
    }

    /// The turn's blocks, in order, as the next round must send them — or `None` when there is
    /// nothing to replay, or more than [`MAX_REPLAY_BYTES`] of it.
    fn replay(&mut self) -> Option<Value> {
        let blocks = std::mem::take(&mut self.blocks);
        // Only a tool round is ever sent back; an answer is the end of the question.
        let calls = blocks.values().any(|b| matches!(b, Block::Tool(_) | Block::ToolDone(_)));
        if !calls || self.held > MAX_REPLAY_BYTES {
            return None;
        }
        let content: Vec<Value> = blocks
            .into_values()
            .map(|block| match block {
                Block::Thinking { thinking, signature } => {
                    json!({ "type": "thinking", "thinking": thinking, "signature": signature })
                }
                Block::Text(text) => json!({ "type": "text", "text": text }),
                // A call whose block never stopped: as far as it got.
                Block::Tool(call) => {
                    let call = call.finish();
                    json!({ "type": "tool_use", "id": call.id, "name": call.name, "input": tools::input_object(&call.input) })
                }
                Block::ToolDone(value) | Block::Whole(value) => value,
            })
            .collect();
        Some(Value::Array(content))
    }

    /// Usage fields are reported incrementally and only some are present in any
    /// given frame, so each is taken only when it actually appears.
    fn record_usage(&mut self, usage: &Value) {
        if let Some(n) = usage.get("input_tokens").and_then(Value::as_u64) {
            self.input_tokens = n as u32;
        }
        if let Some(n) = usage.get("output_tokens").and_then(Value::as_u64) {
            self.output_tokens = n as u32;
        }
    }
}

impl ChunkParser for AnthropicParser {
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
        events
    }

    /// Anthropic's stream is SSE, so the only unrecoverable framing failure is
    /// the buffer ceiling — reachable from a proxy or gateway in front of the
    /// real API that answers 200 and then streams something else.
    fn decode_failure(&self) -> Option<String> {
        self.sse.overflow_message()
    }
}

#[async_trait]
impl AiProvider for Anthropic {
    fn id(&self) -> &'static str {
        ID
    }

    async fn models(&self) -> Result<Vec<ModelInfo>> {
        let key = ApiKey::fetch(&self.secrets, ID)?;
        let spec = build_models_request(&self.base_url, &key);
        let body = provider::fetch_json(ID, self.transport.as_ref(), spec).await?;

        let models = parse_models(&body);
        if models.is_empty() {
            // An empty list would render as "no models" and read as a bug in
            // Dibs. Saying the response was unreadable points at the real cause.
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
        let spec = build_completion_request(&self.base_url, &req, &key);
        provider::stream_completion(
            ask,
            self.transport.as_ref(),
            spec,
            Box::new(AnthropicParser::new()),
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
        ApiKey::new("sk-ant-test-key")
    }

    fn request() -> CompletionRequest {
        CompletionRequest::new(
            "conv-1",
            "claude-opus-5",
            vec![Message::user("why do jackdaws collect things?")],
        )
    }

    fn events(parser: &mut AnthropicParser, chunks: &[&str]) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        for chunk in chunks {
            out.extend(parser.push(chunk.as_bytes()));
        }
        out.extend(parser.finish());
        out
    }

    // ── Request shape ────────────────────────────────────────────────────

    #[test]
    fn the_key_goes_in_the_x_api_key_header_and_never_in_the_url() {
        // A key in a query string ends up in proxy logs and browser history; the
        // header is the only acceptable channel.
        let spec = build_completion_request(API_BASE, &request(), &key());

        assert_eq!(spec.header("x-api-key").unwrap().expose(), "sk-ant-test-key");
        assert!(spec.header("x-api-key").unwrap().is_secret());
        assert!(!spec.url.contains("sk-ant"), "{}", spec.url);
        assert_eq!(spec.url, "https://api.anthropic.com/v1/messages");
        assert_eq!(spec.method, HttpMethod::Post);
    }

    #[test]
    fn the_pinned_api_version_header_is_always_sent() {
        // Without it the API returns 400; with a floating value the response
        // shape could change under us.
        let spec = build_completion_request(API_BASE, &request(), &key());
        assert_eq!(spec.header("anthropic-version").unwrap().expose(), "2023-06-01");
    }

    #[test]
    fn streaming_is_requested_and_max_tokens_is_always_present() {
        // The Messages API rejects a request with no max_tokens.
        let spec = build_completion_request(API_BASE, &request(), &key());
        let body: Value = serde_json::from_str(&spec.body_str()).unwrap();

        assert_eq!(body["stream"], true);
        assert_eq!(body["max_tokens"], 4096);
        assert_eq!(body["model"], "claude-opus-5");
        assert_eq!(body["messages"][0]["role"], "user");
    }

    #[test]
    fn a_system_prompt_becomes_a_top_level_field_not_a_message() {
        // A `system` role inside `messages` is a 400 from this API.
        let req = CompletionRequest {
            system: Some("Answer in one sentence.".into()),
            ..CompletionRequest::new(
                "c",
                "claude-opus-5",
                vec![Message::system("Be terse."), Message::user("hi")],
            )
        };
        let spec = build_completion_request(API_BASE, &req, &key());
        let body: Value = serde_json::from_str(&spec.body_str()).unwrap();

        assert_eq!(body["system"], "Answer in one sentence.\n\nBe terse.");
        assert_eq!(body["messages"].as_array().unwrap().len(), 1);
        assert_eq!(body["messages"][0]["content"], "hi");
    }

    #[test]
    fn temperature_is_omitted_unless_the_user_chose_one() {
        let spec = build_completion_request(API_BASE, &request(), &key());
        let body: Value = serde_json::from_str(&spec.body_str()).unwrap();
        assert!(body.get("temperature").is_none());

        let req = CompletionRequest {
            temperature: Some(0.2),
            ..request()
        };
        let spec = build_completion_request(API_BASE, &req, &key());
        let body: Value = serde_json::from_str(&spec.body_str()).unwrap();
        assert_eq!(body["temperature"], 0.2);
    }

    #[test]
    fn a_base_url_with_a_trailing_slash_does_not_produce_a_double_slash() {
        let spec = build_completion_request("https://gateway.example.test/", &request(), &key());
        assert_eq!(spec.url, "https://gateway.example.test/v1/messages");
    }

    // ── Stream framing ───────────────────────────────────────────────────

    #[test]
    fn a_normal_stream_yields_deltas_then_done_with_usage_from_both_halves() {
        // input_tokens arrives in message_start, output_tokens in message_delta.
        let mut parser = AnthropicParser::new();
        let out = events(
            &mut parser,
            &[
                "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":14,\"output_tokens\":1}}}\n\n",
                "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0}\n\n",
                "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"They \"}}\n\n",
                "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"like shiny things.\"}}\n\n",
                "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":9}}\n\n",
                "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
            ],
        );

        assert_eq!(
            out,
            vec![
                StreamEvent::Delta("They ".into()),
                StreamEvent::Delta("like shiny things.".into()),
                StreamEvent::Done {
                    usage: Some(Usage {
                        input_tokens: 14,
                        output_tokens: 9
                    })
                },
            ]
        );
    }

    /// The bug hunt's #1: a stream the model ended at `max_tokens` was handed on as finished, so
    /// ↵ pasted half a rewrite over the text it was made from. Cut is cut, on every provider.
    #[test]
    fn a_stream_stopped_at_the_output_cap_ends_cut_short_not_finished() {
        for reason in ["max_tokens", "model_context_window_exceeded"] {
            let mut parser = AnthropicParser::new();
            let stop = format!(
                "event: message_delta\ndata: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"{reason}\"}},\"usage\":{{\"output_tokens\":300}}}}\n\n"
            );
            let out = events(
                &mut parser,
                &[
                    "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0}\n\n",
                    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"The first half of a rew\"}}\n\n",
                    &stop,
                    "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
                ],
            );
            assert_eq!(out.first(), Some(&StreamEvent::Delta("The first half of a rew".into())), "{reason}: the text stays");
            assert!(!out.iter().any(|e| matches!(e, StreamEvent::Done { .. })), "{reason}: never finished: {out:?}");
            match out.last() {
                Some(StreamEvent::Error { message, .. }) => assert!(message.contains("cut short"), "{reason}: {message}"),
                other => panic!("{reason}: {other:?}"),
            }
        }
    }

    #[test]
    fn a_frame_split_mid_json_across_two_reads_still_produces_its_delta() {
        // The bug: chunk boundaries land wherever TCP puts them, so a parser
        // that treats each read as a frame silently drops tokens.
        let mut parser = AnthropicParser::new();

        let first = parser.push(
            b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"ty",
        );
        assert!(first.is_empty(), "an incomplete frame must emit nothing yet");

        let second = parser.push(b"pe\":\"text_delta\",\"text\":\"hello\"}}\n\n");
        assert_eq!(second, vec![StreamEvent::Delta("hello".into())]);
    }

    #[test]
    fn an_error_frame_mid_stream_becomes_an_error_event_with_a_mapped_status() {
        // Arrives inside a 200, so the type string is the only status signal.
        let mut parser = AnthropicParser::new();
        let out = events(
            &mut parser,
            &[
                "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"par\"}}\n\n",
                "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n",
            ],
        );

        assert_eq!(out[0], StreamEvent::Delta("par".into()));
        assert_eq!(
            out[1],
            StreamEvent::Error {
                message: "Overloaded".into(),
                status: Some(529)
            }
        );
    }

    #[test]
    fn every_documented_error_type_maps_to_a_distinguishable_status() {
        // Spec §10: a 401 and a 429 need different user responses, so they must
        // not collapse into each other.
        assert_eq!(status_for_error_type("authentication_error"), Some(401));
        assert_eq!(status_for_error_type("rate_limit_error"), Some(429));
        assert_eq!(status_for_error_type("overloaded_error"), Some(529));
        assert_eq!(status_for_error_type("invalid_request_error"), Some(400));
        // An unknown type reports no status rather than a misleading one.
        assert_eq!(status_for_error_type("brand_new_error"), None);
    }

    #[test]
    fn malformed_json_produces_an_error_event_and_never_panics() {
        let mut parser = AnthropicParser::new();
        let out = parser.push(b"event: content_block_delta\ndata: {not json at all\n\n");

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
    fn a_ping_keep_alive_produces_nothing() {
        let mut parser = AnthropicParser::new();
        assert!(parser.push(b"event: ping\ndata: {\"type\":\"ping\"}\n\n").is_empty());
        assert!(parser.push(b": keep-alive\n\n").is_empty());
    }

    #[test]
    fn an_unknown_event_type_is_ignored_rather_than_breaking_the_stream() {
        // Forward compatibility: a new event type must not fail an answer.
        let mut parser = AnthropicParser::new();
        assert!(parser
            .push(b"event: web_search_result\ndata: {\"type\":\"web_search_result\",\"x\":1}\n\n")
            .is_empty());

        let out = parser.push(
            b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n",
        );
        assert_eq!(out, vec![StreamEvent::Delta("ok".into())]);
    }

    #[test]
    fn a_thinking_delta_is_skipped_rather_than_rendered_as_prose() {
        let mut parser = AnthropicParser::new();
        assert!(parser
            .push(b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"hmm\"}}\n\n")
            .is_empty());
    }

    #[test]
    fn a_stream_that_reports_no_usage_says_none_rather_than_zero() {
        let mut parser = AnthropicParser::new();
        let out = events(
            &mut parser,
            &["event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"],
        );
        assert_eq!(out, vec![StreamEvent::Done { usage: None }]);
    }

    // ── Tools ────────────────────────────────────────────────────────────

    use crate::ai::tools::{Policy, ToolCall, ToolResult, ToolRound, ToolSpec};

    fn search_spec() -> ToolSpec {
        ToolSpec {
            name: "search_clips".into(),
            description: "Search the clipboard history.".into(),
            input_schema: json!({"type": "object", "properties": {"query": {"type": "string"}}, "required": ["query"]}),
            policy: Policy::Auto,
        }
    }

    fn one_round() -> ToolRound {
        ToolRound {
            text: "Let me look.".into(),
            calls: vec![ToolCall {
                id: "toolu_01".into(),
                name: "search_clips".into(),
                input: json!({"query": "tracking"}),
                echo: None,
                invented: false,
            }],
            results: vec![ToolResult {
                call_id: "toolu_01".into(),
                name: "search_clips".into(),
                content: json!({"source": "dibs:search_clips", "data": {"count": 0}}),
                is_error: false,
                source_clips: Vec::new(),
            }],
            replay: None,
        }
    }

    #[test]
    fn tools_are_offered_and_a_round_goes_back_as_tool_use_then_tool_result() {
        let req = CompletionRequest {
            tools: vec![search_spec()],
            tool_rounds: vec![one_round()],
            ..request()
        };
        let body: Value = serde_json::from_str(&build_completion_request(API_BASE, &req, &key()).body_str()).unwrap();

        assert_eq!(body["tools"][0]["name"], "search_clips");
        assert_eq!(body["tools"][0]["input_schema"]["required"][0], "query");
        assert!(body.get("tool_choice").is_none(), "auto is the API's default");
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3, "question, the model's call, the result");
        assert_eq!(messages[1]["role"], "assistant");
        assert_eq!(messages[1]["content"][0], json!({"type": "text", "text": "Let me look."}));
        assert_eq!(messages[1]["content"][1]["type"], "tool_use");
        assert_eq!(messages[1]["content"][1]["id"], "toolu_01");
        assert_eq!(messages[1]["content"][1]["input"], json!({"query": "tracking"}));
        assert_eq!(messages[2]["role"], "user");
        assert_eq!(messages[2]["content"][0]["type"], "tool_result");
        assert_eq!(messages[2]["content"][0]["tool_use_id"], "toolu_01");
        let content: Value = serde_json::from_str(messages[2]["content"][0]["content"].as_str().unwrap()).unwrap();
        assert_eq!(content["source"], "dibs:search_clips");
    }

    #[test]
    fn the_round_after_the_last_keeps_the_tools_listed_and_forbids_calling_one() {
        let req = CompletionRequest {
            tools: vec![search_spec()],
            tool_choice: ToolChoice::None,
            tool_rounds: vec![one_round()],
            ..request()
        };
        let body: Value = serde_json::from_str(&build_completion_request(API_BASE, &req, &key()).body_str()).unwrap();
        assert_eq!(body["tool_choice"], json!({"type": "none"}));
        assert_eq!(body["tools"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn a_plain_question_sends_no_tools_field() {
        let body: Value = serde_json::from_str(&build_completion_request(API_BASE, &request(), &key()).body_str()).unwrap();
        assert!(body.get("tools").is_none());
    }

    /// A recorded tool-use answer, as Anthropic streams it.
    const TOOL_USE_STREAM: &str = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":420}}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Let me look.\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_01\",\"name\":\"search_clips\",\"input\":{}}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"query\\\": \\\"track\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"ing\\\", \\\"since\\\": \\\"2026-10-20\\\"}\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":61}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    );

    #[test]
    fn a_tool_call_streamed_in_fragments_arrives_whole_however_the_bytes_are_cut() {
        let expected = vec![
            StreamEvent::Delta("Let me look.".into()),
            StreamEvent::ToolCall(ToolCall {
                id: "toolu_01".into(),
                name: "search_clips".into(),
                input: json!({"query": "tracking", "since": "2026-10-20"}),
                echo: None,
                invented: false,
            }),
            StreamEvent::Replay(json!([
                {"type": "text", "text": "Let me look."},
                {"type": "tool_use", "id": "toolu_01", "name": "search_clips", "input": {"query": "tracking", "since": "2026-10-20"}},
            ])),
            StreamEvent::Done { usage: Some(Usage { input_tokens: 420, output_tokens: 61 }) },
        ];
        let bytes = TOOL_USE_STREAM.as_bytes();
        for cut in [1usize, 7, 64, 333, bytes.len()] {
            let mut parser = AnthropicParser::new();
            let mut out = Vec::new();
            for chunk in bytes.chunks(cut) {
                out.extend(parser.push(chunk));
            }
            out.extend(parser.finish());
            assert_eq!(out, expected, "cut every {cut} bytes");
        }
    }

    /// A tool round from a model that thinks — as current Claude models do unasked: a signed
    /// `thinking` block (empty text under `display: "omitted"` would be signed the same), a
    /// `redacted_thinking` block, the text, then the call.
    const THINKING_TOOL_STREAM: &str = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":900}}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\",\"signature\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"Look for \"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"a clip.\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"EqQBCgIYAhIM1gbcDa9GJwZA2b3h\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"redacted_thinking\",\"data\":\"EmwKAhgBEgy3va3pzix/LafPsn4a\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"text_delta\",\"text\":\"Let me look.\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":2}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":3,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_07\",\"name\":\"search_clips\",\"input\":{}}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":3,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"query\\\": \\\"trac\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":3,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"king\\\"}\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":3}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":120}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    );

    fn thinking_turn() -> Value {
        json!([
            {"type": "thinking", "thinking": "Look for a clip.", "signature": "EqQBCgIYAhIM1gbcDa9GJwZA2b3h"},
            {"type": "redacted_thinking", "data": "EmwKAhgBEgy3va3pzix/LafPsn4a"},
            {"type": "text", "text": "Let me look."},
            {"type": "tool_use", "id": "toolu_07", "name": "search_clips", "input": {"query": "tracking"}},
        ])
    }

    #[test]
    fn a_thinking_tool_round_is_kept_whole_with_its_signatures_however_the_bytes_are_cut() {
        let bytes = THINKING_TOOL_STREAM.as_bytes();
        for cut in [1usize, 9, 77, 500, bytes.len()] {
            let mut parser = AnthropicParser::new();
            let mut out = Vec::new();
            for chunk in bytes.chunks(cut) {
                out.extend(parser.push(chunk));
            }
            out.extend(parser.finish());
            assert_eq!(out[0], StreamEvent::Delta("Let me look.".into()), "cut every {cut} bytes");
            assert!(matches!(&out[1], StreamEvent::ToolCall(call) if call.id == "toolu_07"), "cut every {cut}: {out:?}");
            assert_eq!(out[2], StreamEvent::Replay(thinking_turn()), "cut every {cut} bytes");
            assert!(matches!(out[3], StreamEvent::Done { .. }));
            assert_eq!(out.len(), 4);
        }
    }

    #[test]
    fn the_next_round_sends_the_assistant_turn_back_exactly_as_it_came() {
        let round = ToolRound {
            replay: Some(crate::ai::tools::Replay { provider: ID.into(), content: thinking_turn() }),
            ..one_round()
        };
        let req = CompletionRequest { tools: vec![search_spec()], tool_rounds: vec![round.clone()], ..request() };
        let body: Value = serde_json::from_str(&build_completion_request(API_BASE, &req, &key()).body_str()).unwrap();
        assert_eq!(body["messages"][1], json!({"role": "assistant", "content": thinking_turn()}));

        // A turn another provider produced is rebuilt, not replayed in a shape this API does not read.
        let foreign = ToolRound {
            replay: Some(crate::ai::tools::Replay { provider: "bedrock".into(), content: json!([{"text": "x"}]) }),
            ..one_round()
        };
        let req = CompletionRequest { tools: vec![search_spec()], tool_rounds: vec![foreign], ..request() };
        let body: Value = serde_json::from_str(&build_completion_request(API_BASE, &req, &key()).body_str()).unwrap();
        assert_eq!(body["messages"][1]["content"][1]["type"], "tool_use");
    }

    #[tokio::test]
    async fn a_round_of_only_tool_calls_is_a_round_not_an_empty_answer() {
        // The shared driver turns a `Done` with no text before it into an error, so a round in
        // which the model only asked for a tool must count the call as having said something.
        let transport = FakeTransport::new();
        transport.push(FakeHttpResponse::ok(vec![
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_02\",\"name\":\"recent_clips\",\"input\":{}}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        ]));
        let (tx, mut rx) = mpsc::channel(16);
        provider::stream_completion(
            provider::Ask::start(ID, "claude-opus-5"),
            &transport,
            build_completion_request(API_BASE, &request(), &key()),
            Box::new(AnthropicParser::new()),
            &tx,
        )
        .await
        .unwrap();
        drop(tx);
        let mut got = Vec::new();
        while let Some(e) = rx.recv().await {
            got.push(e);
        }
        assert!(matches!(&got[0], StreamEvent::ToolCall(call) if call.name == "recent_clips" && call.input == json!({})), "{got:?}");
        assert!(matches!(&got[1], StreamEvent::Replay(_)), "{got:?}");
        assert_eq!(got[2], StreamEvent::Done { usage: None });
    }

    // ── Model list ───────────────────────────────────────────────────────

    #[test]
    fn models_are_read_from_the_api_rather_than_hardcoded() {
        let body: Value = serde_json::from_str(
            r#"{"data":[
                 {"type":"model","id":"claude-opus-5","display_name":"Claude Opus 5"},
                 {"type":"model","id":"claude-haiku-5"}
               ],"has_more":false}"#,
        )
        .unwrap();

        let models = parse_models(&body);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "claude-opus-5");
        assert_eq!(models[0].display_name, "Claude Opus 5");
        // Falls back to the id when the API offers no display name.
        assert_eq!(models[1].display_name, "claude-haiku-5");
        // Nothing hosted is ever badged as local.
        assert!(models.iter().all(|m| !m.local));
        assert!(models.iter().all(|m| m.provider == ID));
    }

    #[test]
    fn a_model_list_response_of_the_wrong_shape_yields_no_models() {
        assert!(parse_models(&json!({"unexpected": true})).is_empty());
        assert!(parse_models(&json!({"data": [{"no_id": 1}]})).is_empty());
    }

    // ── End to end, through the transport seam ───────────────────────────

    #[tokio::test]
    async fn a_missing_key_fails_before_any_request_is_sent() {
        // Spec §10: the UI prompts inline. Nothing may reach the network first —
        // a request without a key would be a wasted 401 and a log line.
        let transport = Arc::new(FakeTransport::new());
        let provider = Anthropic::new(transport.clone(), Arc::new(Secrets::new()))
            // A keychain account nothing could have stored, so this reads the
            // real keychain without prompting and without writing.
            .with_base_url(API_BASE);

        let (tx, _rx) = mpsc::channel(4);
        // `Anthropic` looks up ID, so this asserts the real behaviour only when
        // no anthropic key is present. Guard on that rather than asserting a
        // machine-specific outcome.
        if Secrets::new().has(ID) {
            return;
        }

        let err = provider.complete_ai_request(request(), tx).await.unwrap_err();
        assert!(err.is_missing_key(), "{err:?}");
        assert!(
            transport.sent().is_empty(),
            "no request may be sent without a key"
        );
    }

    #[tokio::test]
    async fn a_401_surfaces_the_providers_own_message() {
        let transport = FakeTransport::new();
        transport.push(FakeHttpResponse::error(
            401,
            r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#,
        ));

        let (tx, _rx) = mpsc::channel(4);
        let err = provider::stream_completion(
            provider::Ask::start(ID, "claude-opus-5"),
            &transport,
            build_completion_request(API_BASE, &request(), &key()),
            Box::new(AnthropicParser::new()),
            &tx,
        )
        .await
        .unwrap_err();

        assert_eq!(err.status(), Some(401));
        assert!(err.to_string().contains("invalid x-api-key"), "{err}");
    }

    #[tokio::test]
    async fn a_full_stream_arrives_as_events_in_order() {
        let transport = FakeTransport::new();
        transport.push(FakeHttpResponse::ok(vec![
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":5}}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        ]));

        let (tx, mut rx) = mpsc::channel(16);
        provider::stream_completion(
            provider::Ask::start(ID, "claude-opus-5"),
            &transport,
            build_completion_request(API_BASE, &request(), &key()),
            Box::new(AnthropicParser::new()),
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
                StreamEvent::Delta("hi".into()),
                StreamEvent::Done {
                    usage: Some(Usage {
                        input_tokens: 5,
                        output_tokens: 0
                    })
                }
            ]
        );
    }
}
