//! Test doubles for the AI layer: a scripted provider and a scripted transport.
//!
//! These are not `#[cfg(test)]`. Two reasons.
//!
//! `FakeProvider` is what lets the Ask surface's streaming UI be driven end to
//! end — first token, mid-stream cancel, error banner, retry — with no network,
//! no key, and no keychain prompt. That is a development and integration-test
//! affordance, not a unit-test one, so it has to exist in a normal build for
//! `dev:web` and the WebdriverIO run in spec §11 to use it.
//!
//! `FakeTransport` is used by the unit tests of all five real providers, which
//! live in sibling modules. A `#[cfg(test)]` module is not visible to another
//! module's tests in the same crate unless it too is test-gated, and gating the
//! whole chain would mean the fixtures could not be reused by an integration
//! test later.
//!
//! Both are deliberately dumb: they replay exactly what they were handed, in
//! order, and shout when a test hands them nothing. A clever fake that "helps"
//! is a fake whose tests pass against behaviour the real provider does not have.

use super::provider::{
    AiError, AiProvider, ByteStream, CompletionRequest, HttpRequestSpec, HttpResponse,
    HttpTransport, ModelInfo, Result, StreamEvent, Usage,
};
use async_trait::async_trait;
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::mpsc;

/// The id `FakeProvider` reports. Deliberately not one of the real ids, so
/// a fake can never be mistaken for a configured provider in a log line.
pub const ID: &str = "fake";

// ─── FakeProvider ────────────────────────────────────────────────────────────

/// How a scripted run should fail, if at all.
///
/// Each variant maps to a distinct thing the Ask UI has to render differently,
/// which is the point: without a way to produce all four on demand, the error
/// paths get built once and verified never.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum FakeFailure {
    /// Stream the whole script successfully.
    #[default]
    None,
    /// Fail before sending anything, as an unconfigured provider would. The UI
    /// should show its inline key prompt (spec §10).
    MissingKey,
    /// Fail before sending anything, with a status — 401, 429, 500. The UI
    /// should show the provider's own message.
    Status { status: u16, message: String },
    /// Send `after_deltas` deltas, then fail. This is the case that breaks naive
    /// UIs: text is already on screen when the error arrives, and it must not be
    /// thrown away.
    MidStream {
        after_deltas: usize,
        message: String,
        status: Option<u16>,
    },
}

/// A provider that streams a canned answer.
///
/// Configured through a builder rather than a constructor with five arguments,
/// because a test that says `.with_failure(...)` reads as its own description
/// while a test that says `(vec![], 0, None, true)` does not.
#[derive(Debug, Clone)]
pub struct FakeProvider {
    chunks: Vec<String>,
    delay: Duration,
    failure: FakeFailure,
    models: Vec<ModelInfo>,
    usage: Option<Usage>,
}

impl FakeProvider {
    /// A provider that streams `chunks` back with no delay and no failure.
    ///
    /// Chunks rather than one string because where the boundaries fall is the
    /// interesting part: a UI that repaints per chunk and a UI that repaints per
    /// word look identical until the chunks stop matching word boundaries.
    pub fn new<I, S>(chunks: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            chunks: chunks.into_iter().map(Into::into).collect(),
            delay: Duration::ZERO,
            failure: FakeFailure::None,
            models: vec![ModelInfo {
                id: "fake-1".into(),
                display_name: "Fake 1".into(),
                provider: ID.into(),
                local: true,
                context_window: Some(8_192),
            }],
            usage: Some(Usage {
                input_tokens: 11,
                output_tokens: 22,
            }),
        }
    }

    /// A multi-chunk answer with realistic word-boundary splits, for driving the
    /// UI harness without every call site inventing its own script.
    pub fn scripted_answer() -> Self {
        Self::new([
            "A jackdaw ",
            "collects ",
            "bright things.\n\n",
            "So does this one.",
        ])
    }

    /// Wait `delay` between chunks, so a test can observe a partial answer and
    /// exercise cancel. Zero by default: a unit test that sleeps is a unit test
    /// nobody runs.
    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    pub fn with_failure(mut self, failure: FakeFailure) -> Self {
        self.failure = failure;
        self
    }

    pub fn with_models(mut self, models: Vec<ModelInfo>) -> Self {
        self.models = models;
        self
    }

    /// Report no token counts, as a local model does. Lets the UI's "usage
    /// unknown" rendering be exercised.
    pub fn without_usage(mut self) -> Self {
        self.usage = None;
        self
    }
}

impl Default for FakeProvider {
    fn default() -> Self {
        Self::scripted_answer()
    }
}

#[async_trait]
impl AiProvider for FakeProvider {
    fn id(&self) -> &'static str {
        ID
    }

    async fn models(&self) -> Result<Vec<ModelInfo>> {
        match &self.failure {
            FakeFailure::MissingKey => Err(AiError::MissingKey {
                provider: ID.to_owned(),
            }),
            FakeFailure::Status { status, message } => Err(AiError::Provider {
                provider: ID.to_owned(),
                status: *status,
                message: message.clone(),
            }),
            _ => Ok(self.models.clone()),
        }
    }

    async fn complete_ai_request(&self, _req: CompletionRequest, tx: mpsc::Sender<StreamEvent>) -> Result<()> {
        // Failures that happen before the request would have been sent are
        // returned, not streamed — same as the real providers, where a missing
        // key or a 401 never produces a body.
        match &self.failure {
            FakeFailure::MissingKey => {
                return Err(AiError::MissingKey {
                    provider: ID.to_owned(),
                })
            }
            FakeFailure::Status { status, message } => {
                return Err(AiError::Provider {
                    provider: ID.to_owned(),
                    status: *status,
                    message: message.clone(),
                })
            }
            _ => {}
        }

        let fail_after = match &self.failure {
            FakeFailure::MidStream { after_deltas, .. } => Some(*after_deltas),
            _ => None,
        };

        for (sent, chunk) in self.chunks.iter().enumerate() {
            if Some(sent) == fail_after {
                break;
            }
            if !self.delay.is_zero() {
                tokio::time::sleep(self.delay).await;
            }
            // A send failure means the receiver is gone, i.e. the user pressed
            // Esc. That is a successful cancel, exactly as in the real path.
            if tx.send(StreamEvent::Delta(chunk.clone())).await.is_err() {
                return Ok(());
            }
        }

        if let FakeFailure::MidStream {
            message, status, ..
        } = &self.failure
        {
            let _ = tx
                .send(StreamEvent::Error {
                    message: message.clone(),
                    status: *status,
                })
                .await;
            return Ok(());
        }

        let _ = tx.send(StreamEvent::Done { usage: self.usage }).await;
        Ok(())
    }
}

// ─── FakeTransport ───────────────────────────────────────────────────────────

/// One canned HTTP response: a status, and the body as the exact chunks it
/// should arrive in.
///
/// Chunk-level control is the whole reason this exists. The interesting
/// streaming bugs are all about where the boundaries fall, so a fixture that
/// could only express "here is the body" would be unable to reproduce any of
/// them.
pub struct FakeHttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub chunks: Vec<std::result::Result<Vec<u8>, String>>,
}

impl FakeHttpResponse {
    pub fn new(status: u16, chunks: Vec<std::result::Result<Vec<u8>, String>>) -> Self {
        Self {
            status,
            headers: Vec::new(),
            chunks,
        }
    }

    /// The same response with one more header — `x-amzn-errortype` for an AWS refusal.
    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    /// A 200 whose body arrives as these text chunks. The common case, and the
    /// one that keeps SSE fixtures readable in a test.
    pub fn ok<I, S>(chunks: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        Self::new(
            200,
            chunks
                .into_iter()
                .map(|c| Ok(c.as_ref().as_bytes().to_vec()))
                .collect(),
        )
    }

    /// An error status with a body, for the non-2xx path.
    pub fn error(status: u16, body: &str) -> Self {
        Self::new(status, vec![Ok(body.as_bytes().to_vec())])
    }
}

/// A transport that replays queued responses and records what it was asked to
/// send.
///
/// Recording the specs is what lets a test assert the wire format — that the key
/// went into `x-api-key` and not the URL, that `stream` is true, that a system
/// prompt was hoisted to the right field — without a proxy or a live account.
#[derive(Default)]
pub struct FakeTransport {
    queued: Mutex<VecDeque<FakeHttpResponse>>,
    sent: Mutex<Vec<HttpRequestSpec>>,
}

impl FakeTransport {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue a response. Interior mutability so a test can set up a transport,
    /// hand a shared reference to a provider, and still queue more.
    pub fn push(&self, response: FakeHttpResponse) {
        self.queued.lock().unwrap().push_back(response);
    }

    /// Queue a 200 with these text chunks, and return self for chaining at
    /// construction.
    pub fn with_ok<I, S>(self, chunks: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.push(FakeHttpResponse::ok(chunks));
        self
    }

    /// Every request sent so far, in order.
    pub fn sent(&self) -> Vec<HttpRequestSpec> {
        self.sent.lock().unwrap().clone()
    }

    /// The single request sent so far. Panics with a clear message otherwise,
    /// because "the provider sent two requests" is a test failure worth naming
    /// rather than an index-out-of-bounds.
    pub fn only_request(&self) -> HttpRequestSpec {
        let sent = self.sent();
        assert_eq!(sent.len(), 1, "expected exactly one request, got {}", sent.len());
        sent.into_iter().next().unwrap()
    }
}

#[async_trait]
impl HttpTransport for FakeTransport {
    async fn send_http_request(&self, req: HttpRequestSpec) -> std::result::Result<HttpResponse, String> {
        self.sent.lock().unwrap().push(req);

        let Some(response) = self.queued.lock().unwrap().pop_front() else {
            // Loud rather than a default empty body: a silent 200-with-no-body
            // would make a misconfigured test look like a provider that returned
            // nothing, and those need different fixes.
            return Err("FakeTransport: no response queued for this request".to_owned());
        };

        let body: ByteStream = Box::pin(futures_util::stream::iter(response.chunks));
        Ok(HttpResponse {
            status: response.status,
            headers: response.headers,
            body,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::provider::{HttpMethod, Message};

    async fn run(provider: &FakeProvider) -> (Result<()>, Vec<StreamEvent>) {
        let (tx, mut rx) = mpsc::channel(32);
        let req = CompletionRequest::new("conv-1", "fake-1", vec![Message::user("hello")]);

        let outcome = provider.complete_ai_request(req, tx).await;

        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        (outcome, events)
    }

    #[tokio::test]
    async fn a_scripted_provider_streams_its_chunks_then_done() {
        let (outcome, events) = run(&FakeProvider::new(["one ", "two"])).await;

        assert!(outcome.is_ok());
        assert_eq!(
            events,
            vec![
                StreamEvent::Delta("one ".into()),
                StreamEvent::Delta("two".into()),
                StreamEvent::Done {
                    usage: Some(Usage {
                        input_tokens: 11,
                        output_tokens: 22
                    })
                },
            ]
        );
    }

    #[tokio::test]
    async fn a_local_style_provider_reports_no_usage() {
        let (_, events) = run(&FakeProvider::new(["x"]).without_usage()).await;
        assert_eq!(events.last(), Some(&StreamEvent::Done { usage: None }));
    }

    #[tokio::test]
    async fn a_missing_key_failure_returns_before_streaming_anything() {
        let (outcome, events) =
            run(&FakeProvider::new(["x"]).with_failure(FakeFailure::MissingKey)).await;

        assert!(outcome.unwrap_err().is_missing_key());
        assert!(events.is_empty(), "{events:?}");
    }

    #[tokio::test]
    async fn a_status_failure_carries_the_status_and_message() {
        let (outcome, events) = run(&FakeProvider::new(["x"]).with_failure(FakeFailure::Status {
            status: 429,
            message: "slow down".into(),
        }))
        .await;

        let err = outcome.unwrap_err();
        assert_eq!(err.status(), Some(429));
        assert!(err.to_string().contains("slow down"), "{err}");
        assert!(events.is_empty());
    }

    #[tokio::test]
    async fn a_mid_stream_failure_keeps_the_deltas_that_already_arrived() {
        // The case that breaks naive UIs: text is on screen when the error lands.
        let (outcome, events) = run(&FakeProvider::new(["a", "b", "c"]).with_failure(
            FakeFailure::MidStream {
                after_deltas: 2,
                message: "overloaded".into(),
                status: Some(529),
            },
        ))
        .await;

        assert!(outcome.is_ok(), "the stream reported the failure as an event");
        assert_eq!(
            events,
            vec![
                StreamEvent::Delta("a".into()),
                StreamEvent::Delta("b".into()),
                StreamEvent::Error {
                    message: "overloaded".into(),
                    status: Some(529)
                },
            ]
        );
    }

    #[tokio::test]
    async fn a_cancelled_stream_is_not_an_error() {
        let provider = FakeProvider::new(["a", "b"]);
        let (tx, rx) = mpsc::channel(1);
        drop(rx);

        let outcome = provider
            .complete_ai_request(
                CompletionRequest::new("c", "fake-1", vec![Message::user("hi")]),
                tx,
            )
            .await;

        assert!(outcome.is_ok(), "{outcome:?}");
    }

    #[tokio::test]
    async fn the_default_provider_streams_a_multi_chunk_answer() {
        let (_, events) = run(&FakeProvider::default()).await;
        // More than one delta, so a UI that only repaints once is visibly wrong.
        let deltas = events
            .iter()
            .filter(|e| matches!(e, StreamEvent::Delta(_)))
            .count();
        assert!(deltas > 1, "{events:?}");
    }

    #[tokio::test]
    async fn models_are_reported_as_local_so_the_harness_exercises_the_badge() {
        let models = FakeProvider::default().models().await.unwrap();
        assert!(models[0].local);
    }

    #[tokio::test]
    async fn a_transport_with_nothing_queued_fails_loudly() {
        // A silent empty 200 would make a broken test look like a broken provider.
        let transport = FakeTransport::new();
        let err = transport
            .send_http_request(HttpRequestSpec {
                method: HttpMethod::Get,
                url: "https://example.test".into(),
                headers: vec![],
                body: None,
            })
            .await
            .expect_err("a transport with nothing queued must fail");

        assert!(err.contains("no response queued"), "{err}");
    }

    #[tokio::test]
    async fn a_transport_replays_chunks_in_order_and_records_the_request() {
        use futures_util::StreamExt;

        let transport = FakeTransport::new().with_ok(["first", "second"]);
        let mut resp = transport
            .send_http_request(HttpRequestSpec {
                method: HttpMethod::Post,
                url: "https://example.test/v1".into(),
                headers: vec![],
                body: Some(b"{}".to_vec()),
            })
            .await
            .unwrap();

        assert_eq!(resp.status, 200);
        let mut chunks = Vec::new();
        while let Some(Ok(chunk)) = resp.body.next().await {
            chunks.push(String::from_utf8(chunk).unwrap());
        }
        assert_eq!(chunks, vec!["first", "second"]);
        assert_eq!(transport.only_request().url, "https://example.test/v1");
    }
}
