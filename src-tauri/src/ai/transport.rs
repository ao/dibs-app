//! The one file of Dibs's own code that reaches `reqwest`, and therefore the only socket that
//! can carry anything the user copied. The process has one other: the update check, which is
//! tauri-plugin-updater's own client fetching `latest.json` (and the tarball, when the user
//! presses Restart to update — `updates/`), carrying nothing of the user's, and switched off by
//! `updates.checkAutomatically`. When that check is answered with something other than a
//! release, the same request is made once more through this adapter, for its status code alone
//! (`updates::endpoint_status`) — the plugin's headers, nothing of the user's.
//!
//! Amazon Bedrock's sign-in calls — STS for a `role_arn` profile, the SSO portal for an
//! `aws sso login` one — come through here too: `ai::aws::ThroughTransport` is the HTTP client
//! `aws-config` is given, so the SDK never opens a socket of its own.
//!
//! So do live answers (`answers::live`), only while `answers.live` is on: the day's rate table
//! from Frankfurter — one fixed URL, at most once a day — and a forecast from Open-Meteo, whose
//! URL carries a bundled city's rounded coordinates and nothing else. Neither request carries
//! anything typed or copied (`answers::live::tests::a_rates_request_carries_nothing_the_user_typed`,
//! `…a_weather_request_carries_only_the_city_s_rounded_coordinates`).
//!
//! Every provider takes an `Arc<dyn HttpTransport>`, so request-building and
//! stream-framing — the entire substance of a provider — stay pure and testable
//! against a fake. This file is the ~40 lines that actually touch a socket.
//!
//! Keeping it this small is the point: if it grows logic, that logic has escaped
//! the tested part of the system.
//!
//! It said "the only place `reqwest` appears" until someone ran the grep: the name also
//! appears in `ai/mod.rs` and `ai/compatible.rs`, in *comments*, two of which restate
//! this rule. The claim a sceptical reader checks has to survive the check, so the
//! sentence is now about code and
//! `architecture.rs::the_http_client_is_reached_from_exactly_one_file` holds it.

use super::provider::{HttpMethod, HttpRequestSpec, HttpResponse, HttpTransport};
use async_trait::async_trait;
use futures_util::StreamExt;
use std::time::Duration;

/// How long to wait for a connection to be established.
///
/// Deliberately separate from any overall deadline — see [`ReqwestTransport::new`].
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// How long the connection may go **silent** before it is treated as dead.
///
/// Not a total budget — see [`ReqwestTransport::new`]. This is the gap between one
/// byte and the next, so a model that is still emitting resets it continuously and a
/// long answer is never cut short.
///
/// Sixty seconds because the first byte is the slow one: a provider queues the
/// request, loads the model and only then starts generating, and the same machine has
/// watched Gemini take 47 seconds to produce a *rejection*. A tighter deadline would
/// abandon requests that were about to succeed, which is a worse failure than waiting
/// — the user would see an error where the answer was on its way.
const READ_TIMEOUT: Duration = Duration::from_secs(60);

pub struct ReqwestTransport {
    client: reqwest::Client,
}

impl ReqwestTransport {
    /// Build the shared client.
    ///
    /// Two choices worth stating:
    ///
    /// **No overall request timeout, but silence is bounded.** A long generation is
    /// not a hang: a forty-second answer to a hard question is the feature working,
    /// and a blanket `timeout` would truncate exactly the responses the user cared
    /// most about. What *is* a hang is a connection that was accepted and then said
    /// nothing — and until [`READ_TIMEOUT`] there was no deadline on that at all.
    ///
    /// That gap is a reported bug, not a hypothetical: "is the AI 'Ask' feature
    /// actually working? seems to just blink but nothing happens." The log showed the
    /// request going out and no reply of any kind, ever — Gemini had already taken 47
    /// seconds to answer one request with a 503 on the same machine, so a connection
    /// that simply stopped talking is entirely in character. With no read deadline the
    /// UI stayed in `streaming` forever: a spinner with no answer, no error and
    /// nothing to retry.
    ///
    /// `read_timeout` is the right instrument because it bounds the gap *between*
    /// bytes rather than the total duration. A model still emitting tokens resets it
    /// on every chunk, so a slow answer is untouched; a silent socket dies.
    ///
    /// **One client, reused.** `reqwest::Client` owns a connection pool; building
    /// one per request would add a TLS handshake to every keystroke-triggered
    /// call.
    ///
    /// **Redirects refused.** reqwest's default is `Policy::limited(10)`, and on
    /// a cross-origin hop it strips only `authorization`, `cookie`, `cookie2`,
    /// `proxy-authorization` and `www-authenticate`. Anthropic sends its key as
    /// `x-api-key` and Gemini as `x-goog-api-key`; neither is on that list, so a
    /// `302` from a provider origin would reissue the request — key attached, in
    /// cleartext if the target is `http`. No provider API legitimately redirects
    /// a POST, so there is nothing to lose by refusing.
    pub fn new() -> Result<Self, String> {
        Self::with_timeouts(CONNECT_TIMEOUT, READ_TIMEOUT)
    }

    /// [`Self::new`] with the two deadlines given — the same client in every other respect. For
    /// `tests/chaos_network.rs`, which points it at a deliberately silent socket and cannot wait
    /// the real [`READ_TIMEOUT`] for each one.
    pub fn with_timeouts(connect: Duration, read: Duration) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .connect_timeout(connect)
            .read_timeout(read)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("Dibs/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| format!("could not build the HTTP client: {e}"))?;

        Ok(Self { client })
    }
}

#[async_trait]
impl HttpTransport for ReqwestTransport {
    async fn send_http_request(&self, req: HttpRequestSpec) -> Result<HttpResponse, String> {
        let mut builder = match req.method {
            HttpMethod::Get => self.client.get(&req.url),
            HttpMethod::Post => self.client.post(&req.url),
        };

        for (name, value) in &req.headers {
            // `expose()` is the only route to the bytes, and it happens here at
            // the last possible moment — the key is never held in a provider
            // struct or passed as a plain String.
            let mut header = reqwest::header::HeaderValue::from_str(value.expose())
                // The name, never the value: this string becomes an error the
                // user sees, and the value is the thing we are protecting.
                .map_err(|_| format!("header `{name}` is not a valid HTTP header value"))?;

            // Honour `HeaderValue::is_secret`, whose doc says the adapter marks
            // the header sensitive "where that is supported". Until now nothing
            // called it, so the documented mitigation did not exist. It buys two
            // things: hyper renders the value as `Sensitive` in `HeaderMap`'s
            // Debug, and — because the `http2` feature is on — HPACK will not put
            // the key in its shared dynamic table.
            if value.is_secret() {
                header.set_sensitive(true);
            }

            builder = builder.header(name.as_str(), header);
        }

        if let Some(body) = req.body {
            builder = builder.body(body);
        }

        let response = builder.send().await.map_err(redact)?;
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .filter_map(|(name, value)| Some((name.as_str().to_owned(), value.to_str().ok()?.to_owned())))
            .collect();

        // Streamed, not buffered. Buffering would add the answer's entire
        // generation time to the first visible token, which is the difference
        // between Ask feeling instant and feeling broken.
        let body = response
            .bytes_stream()
            .map(|chunk| chunk.map(|b| b.to_vec()).map_err(redact));

        Ok(HttpResponse {
            status,
            headers,
            body: Box::pin(body),
        })
    }
}

/// Render a `reqwest::Error` without its URL.
///
/// `reqwest`'s `Display` includes the request URL, and these strings end up in
/// logs and in the error surfaced to the user. Any provider that ever puts a
/// credential in a query parameter — Gemini's documented `?key=` form, for
/// instance — would leak it into every connection error. Stripping the URL costs
/// nothing diagnostically, since the caller always knows which provider it asked.
fn redact(e: reqwest::Error) -> String {
    e.without_url().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::provider::{ApiKey, HeaderValue};

    #[test]
    fn the_client_builds() {
        // Catches a missing or misconfigured TLS backend at test time rather than
        // on the user's first question. `default-features = false` means the only
        // crypto provider is the one the `rustls` feature brings, and getting
        // that wrong fails here.
        ReqwestTransport::new().expect("client should build");
    }

    #[tokio::test]
    async fn an_unreachable_host_errors_without_leaking_the_url() {
        let transport = ReqwestTransport::new().unwrap();

        // A reserved-for-documentation address that will not resolve to anything
        // listening, with a secret in the query string — the shape that would
        // leak if `redact` were removed.
        let req = HttpRequestSpec {
            method: HttpMethod::Get,
            url: "http://127.0.0.1:1/v1/models?key=sk-should-never-appear".into(),
            headers: vec![(
                "x-api-key".into(),
                HeaderValue::Secret(ApiKey::new("sk-also-secret")),
            )],
            body: None,
        };

        let err = transport
            .send_http_request(req)
            .await
            .expect_err("connecting to port 1 should fail");

        assert!(
            !err.contains("sk-should-never-appear"),
            "the URL (and its query) must not appear in the error: {err}"
        );
        assert!(
            !err.contains("sk-also-secret"),
            "a header secret must not appear in the error: {err}"
        );
        assert!(!err.is_empty(), "the error should still say something useful");
    }

    #[test]
    fn secret_headers_are_still_sent_even_though_they_do_not_print() {
        // Guards the obvious over-correction: redacting so thoroughly that the
        // value never reaches the wire.
        let key = ApiKey::new("sk-live-value");
        let value = HeaderValue::Secret(key);

        assert_eq!(value.expose(), "sk-live-value");
        assert_eq!(format!("{value:?}"), "<redacted>");
    }
}
