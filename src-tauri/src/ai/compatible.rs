//! Any OpenAI-shaped endpoint: Ollama, LM Studio, llama.cpp, Groq, OpenRouter,
//! vLLM, a corporate gateway.
//!
//! Spec §8.3 calls this one "four ecosystems for free", and it nearly is — the
//! wire format is `openai`'s. What it is not free of is the two ways a
//! user-supplied endpoint differs from a vendor's:
//!
//! **A key may be absent, and that is not an error.** A local Ollama takes no
//! credential. If this provider demanded one, the single configuration that best
//! embodies "nothing leaves this machine" would be the one configuration Dibs
//! refused to talk to. So the key is optional here and `MissingKey` is never
//! raised — the endpoint decides, and a hosted one that wants a key will say 401
//! in its own words, which spec §10 requires be shown anyway.
//!
//! **Locality has to be derived from the URL.** `ModelInfo::local` drives spec
//! §8.2's badge, and only this provider can know: a loopback base URL means the
//! model runs here, anything else means the prompt leaves the machine. Getting
//! that backwards would put a "stays private" badge on a request to Groq, which
//! is worse than showing no badge at all — so the check errs toward *not* local.

use super::openai;
use super::provider::{
    self, AiError, AiProvider, ApiKey, CompletionRequest, HttpTransport, ModelInfo, Result,
    StreamEvent,
};
use crate::secrets::Secrets;
use async_trait::async_trait;
use std::sync::Arc;
use tokio::sync::mpsc;
use url::{Host, Url};

/// Stable id: the `ai.defaultProvider` variant, and the keychain account under
/// which an optional key for the configured endpoint is stored.
pub const ID: &str = "compatible";

/// Any OpenAI-shaped endpoint, at a base URL from `ai.compatibleBaseUrl`.
pub struct Compatible {
    transport: Arc<dyn HttpTransport>,
    secrets: Arc<Secrets>,
    base_url: String,
}

impl Compatible {
    /// Fails rather than defaulting when `base_url` is unusable.
    ///
    /// A silent fallback to localhost would turn "I cleared this field" into
    /// requests against whatever happens to be listening on port 11434 —
    /// possibly nothing, possibly something else entirely. `AiError::Config`
    /// names the setting instead, which is a fixable message. See
    /// [`base_url_objection`] for every reason a URL is refused, including the
    /// one that is a security decision rather than a usability one.
    pub fn new(
        transport: Arc<dyn HttpTransport>,
        secrets: Arc<Secrets>,
        base_url: impl Into<String>,
    ) -> Result<Self> {
        let base_url = base_url.into().trim().to_owned();
        if let Some(objection) = base_url_objection(&base_url) {
            return Err(AiError::Config(objection));
        }
        Ok(Self {
            transport,
            secrets,
            base_url,
        })
    }

    /// Whether this endpoint runs on this machine, for the `local` badge.
    pub fn is_local(&self) -> bool {
        is_local_base_url(&self.base_url)
    }

    /// The key for this endpoint, if the user stored one.
    ///
    /// `Option`, not `Result`: absence is the normal case for a local server.
    fn api_key(&self) -> Option<ApiKey> {
        self.secrets.get(ID)
    }
}

/// The host a request to this base URL connects to — as `url` reads it, because `url` is what
/// reqwest parses the request URL with, so this is the host the key is actually sent to.
///
/// **Not a hand-written split, and the fuzz target `url_safety` is why.** This feeds two
/// security decisions (the `local` badge and the plaintext refusal below), and the split it
/// replaced — authority up to the first `/`, `?` or `#`, host after the last `@` — disagreed
/// with the parser that connects in both directions that matter:
///
/// - `http://127.x.attacker.test/v1` — any name of four labels starting `127.` — was loopback:
///   the 127/8 check counted dots rather than parsing an address, so a DNS name an attacker
///   controls got the "local" badge and a plaintext request with the key in it.
/// - `http://attacker.test\@127.0.0.1/v1` was "127.0.0.1": a URL parser ends the authority at a
///   backslash in an `http` URL (WHATWG treats it as `/`), so the request went to
///   `attacker.test` while the split read past it to the `@`.
///
/// `None` — nothing parses, or there is no host — matches none of the local or private cases,
/// so an input this cannot read is treated as remote, which is the direction both decisions
/// must fail in. `Url::parse` does not panic.
fn host_of(url: &str) -> Option<Host<String>> {
    Url::parse(url.trim()).ok()?.host().map(|host| host.to_owned())
}

/// Whether a base URL points at this machine.
///
/// Written to err toward "not local": an unparseable or unfamiliar URL returns
/// `false`, because a missing privacy badge is a much cheaper mistake than a
/// false one. Loopback is decided by host, not by scheme or port, since Ollama,
/// LM Studio and llama.cpp all pick different ports.
///
/// **The one name is `localhost` itself** — not `*.localhost`. RFC 6761 reserves the zone, but
/// whether a name under it is answered on the machine is the resolver's choice, and macOS's sends
/// `anything.localhost` to the configured DNS server like any other name: a resolver that answers
/// it (a captive portal, a hostile network, a wildcard record) gets the key in plaintext under a
/// badge saying nothing left the Mac. `localhost` is answered from `/etc/hosts`. Addresses are
/// the parsed host's, as [`host_of`] says.
pub fn is_local_base_url(url: &str) -> bool {
    match host_of(url) {
        Some(Host::Domain(name)) => name == "localhost",
        // The whole 127.0.0.0/8 block, not just 127.0.0.1, and 0.0.0.0, which connects here.
        Some(Host::Ipv4(ip)) => ip.is_loopback() || ip.is_unspecified(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// Where a base URL points, as a sentence names it: its host and port when it is this Mac
/// (`localhost:11434`, `127.0.0.1:1234`, `[::1]:8080`), else its host (`api.groq.com`); `None`
/// when it does not parse or has no host. The local case is [`is_local_base_url`]'s, exactly.
pub fn address_of(url: &str) -> Option<String> {
    let parsed = Url::parse(url.trim()).ok()?;
    let host = parsed.host_str()?.to_owned();
    if !is_local_base_url(url) {
        return Some(host);
    }
    Some(match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host,
    })
}

/// Whether a plaintext request to this URL would stay on a network the user
/// controls.
///
/// Wider than `is_local_base_url` on purpose, and only for this decision:
/// "Ollama on the desktop in the next room" is a real configuration, and
/// refusing `http://192.168.1.20:11434/v1` would push that user to disable a
/// safeguard rather than fix anything. Plaintext on a network you own is a
/// materially smaller exposure than plaintext across the internet — an attacker
/// must already be inside.
///
/// Addresses are the parsed host's, never a prefix of the text, because
/// `10.0.0.1.evil.test` and `192.168.1.1@evil.test` both start with the right
/// bytes and neither is private.
fn is_private_network_url(url: &str) -> bool {
    if is_local_base_url(url) {
        return true;
    }
    match host_of(url) {
        // RFC 1918, plus 169.254/16 for a link-local autoconfigured host.
        Some(Host::Ipv4(v4)) => v4.is_private() || v4.is_link_local() || v4.is_loopback() || v4.is_unspecified(),
        Some(Host::Ipv6(v6)) => {
            let first = v6.segments()[0];
            // `Ipv6Addr::is_unique_local` and `is_unicast_link_local` are
            // still unstable, so the prefixes are matched directly:
            // fc00::/7 (unique local) and fe80::/10 (link local).
            v6.is_loopback() || v6.is_unspecified() || first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80
        }
        // The suffixes that cannot resolve outside a local network: mDNS, and the two
        // conventional private-DNS zones.
        Some(Host::Domain(name)) => {
            name.ends_with(".local") || name.ends_with(".internal") || name.ends_with(".home.arpa")
        }
        None => false,
    }
}

/// Why `ai.compatibleBaseUrl` cannot be used, or `None` if it can.
///
/// Public so that the settings layer can pre-empt the failure at the moment the
/// user types the URL, rather than leaving the first question of the day to
/// explain it. Called unconditionally by [`Compatible::new`] as well, because a
/// check that only runs in the settings UI does not run for a hand-edited
/// `settings.json` — and this one is load-bearing:
///
/// **A plaintext `http://` endpoint on a remote host is refused.** This provider
/// sends the stored key in an `Authorization` header and the user's whole prompt
/// — commonly whatever they just copied — in the request body. Over `http://` to
/// a host on the internet, both cross every hop in the clear, and the endpoint is
/// a free-text field precisely for the audience most likely to be handed a URL
/// like that by an internal wiki. Loopback and private-network addresses are
/// allowed, since there the traffic never leaves a network the user controls.
///
/// The message never quotes the URL, only its host: a base URL can carry
/// `user:password@` and this string is destined for a log.
pub fn base_url_objection(url: &str) -> Option<String> {
    let url = url.trim();

    if url.is_empty() {
        return Some(
            "ai.compatibleBaseUrl is empty — set it to your endpoint, e.g. \
             http://localhost:11434/v1"
                .to_owned(),
        );
    }

    let plaintext = if let Some(rest) = url.strip_prefix("http://") {
        // Guard against a bare scheme with no authority at all.
        if rest.is_empty() {
            return Some("ai.compatibleBaseUrl has no host after http://".to_owned());
        }
        true
    } else if url.strip_prefix("https://").is_some_and(|r| !r.is_empty()) {
        false
    } else {
        return Some(
            "ai.compatibleBaseUrl must start with http:// or https:// — that is \
             what the HTTP client needs in order to send anything at all"
                .to_owned(),
        );
    };

    if plaintext && !is_private_network_url(url) {
        return Some(format!(
            "ai.compatibleBaseUrl points at {} over plaintext http://, which \
             would send your API key and the whole prompt unencrypted across \
             every hop in between. Use https:// — or a loopback or \
             private-network address, if the server really is on your own \
             network.",
            host_of(url).map_or_else(|| "a host Dibs cannot read".to_owned(), |host| host.to_string())
        ));
    }

    None
}

#[async_trait]
impl AiProvider for Compatible {
    fn id(&self) -> &'static str {
        ID
    }

    async fn models(&self) -> Result<Vec<ModelInfo>> {
        // Asked over the network rather than hardcoded, and here that is not
        // merely preferable but required: the list is whatever the user has
        // pulled locally, which Dibs cannot know.
        let key = self.api_key();
        let spec = openai::build_models_request(&self.base_url, key.as_ref());
        let body = provider::fetch_json(ID, self.transport.as_ref(), spec).await?;

        let models = openai::parse_models(&body, ID, self.is_local());
        if models.is_empty() {
            // The likely cause for a local server, and worth naming: Ollama
            // reports an empty list until something has been pulled.
            return Err(AiError::Decode {
                provider: ID.to_owned(),
                message: format!(
                    "{} returned no models — if this is Ollama, pull one first \
                     (`ollama pull llama3.2`)",
                    self.base_url
                ),
            });
        }
        Ok(models)
    }

    async fn complete_ai_request(&self, req: CompletionRequest, tx: mpsc::Sender<StreamEvent>) -> Result<()> {
        let ask = provider::Ask::start(ID, &req.model);
        let key = self.api_key();
        let stages = openai::stages(
            &self.base_url,
            &req,
            key.as_ref(),
            // The conservative dialect — see `openai`'s module header for what
            // each difference costs.
            openai::COMPATIBLE_WIRE,
            // With tools, and then without for a local model that refuses them.
            openai::compatible_stages(&req),
        );
        provider::stream_completion_in_stages(
            ask,
            self.transport.as_ref(),
            stages,
            Box::new(openai::OpenAiParser::new()),
            &tx,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::fake::{FakeHttpResponse, FakeTransport};
    use crate::ai::provider::{HttpRequestSpec, HttpResponse, Message};
    use serde_json::Value;

    const OLLAMA: &str = "http://localhost:11434/v1";

    fn provider_at(base_url: &str, transport: Arc<FakeTransport>) -> Compatible {
        Compatible::new(transport, Arc::new(Secrets::new()), base_url).unwrap()
    }

    fn request() -> CompletionRequest {
        CompletionRequest::new("conv-1", "llama3.2", vec![Message::user("hello")])
    }

    // ── Locality, which drives the privacy badge ─────────────────────────

    #[test]
    fn loopback_endpoints_on_any_port_are_local() {
        // Ollama, LM Studio and llama.cpp all choose different ports, so the
        // check is by host.
        assert!(is_local_base_url("http://localhost:11434/v1"));
        assert!(is_local_base_url("http://127.0.0.1:1234/v1"));
        assert!(is_local_base_url("http://127.1.2.3:8080/v1"));
        assert!(is_local_base_url("http://[::1]:8080/v1"));
        assert!(is_local_base_url("http://0.0.0.0:11434/v1"));
        assert!(is_local_base_url("https://LOCALHOST:11434/v1"));
        assert!(is_local_base_url("http://localhost"));
    }

    #[test]
    fn hosted_endpoints_are_never_local() {
        // A false "stays private" badge is far worse than a missing one, so
        // anything not provably loopback is treated as remote.
        assert!(!is_local_base_url("https://api.groq.com/openai/v1"));
        assert!(!is_local_base_url("https://openrouter.ai/api/v1"));
        assert!(!is_local_base_url("https://api.openai.com/v1"));
        assert!(!is_local_base_url(""));
        assert!(!is_local_base_url("not a url"));
    }

    #[test]
    fn a_host_that_merely_looks_like_loopback_is_not_local() {
        // The badge must not be spoofable by a hostname or a username.
        assert!(!is_local_base_url("https://localhost.evil.test/v1"));
        assert!(!is_local_base_url("https://127.0.0.1.evil.test/v1"));
        assert!(!is_local_base_url("https://localhost@evil.test/v1"));
        assert!(!is_local_base_url("https://notlocalhost/v1"));
        assert!(!is_local_base_url("http://1270.0.1/v1"));
    }

    // ── Configuration ────────────────────────────────────────────────────

    #[test]
    fn an_empty_base_url_is_a_named_configuration_error_not_a_silent_default() {
        // Falling back to localhost would send prompts to whatever is listening
        // on 11434 rather than telling the user what to fix.
        // `.err()` rather than `.unwrap_err()`: the Ok type holds a trait
        // object and so cannot be Debug.
        let err = Compatible::new(Arc::new(FakeTransport::new()), Arc::new(Secrets::new()), "   ")
            .err()
            .expect("an empty base URL must be rejected");

        assert!(matches!(err, AiError::Config(_)), "{err:?}");
        assert!(err.to_string().contains("ai.compatibleBaseUrl"), "{err}");
    }

    #[test]
    fn a_plaintext_endpoint_on_the_internet_is_refused_rather_than_sent_a_key() {
        // The security review's finding: this provider puts the stored key in an
        // `Authorization` header and the user's prompt — often whatever they just
        // copied — in the body. Over http:// to a remote host both are readable by
        // every hop, and the field is free text aimed at exactly the audience that
        // gets handed such a URL by an internal wiki.
        for url in [
            "http://api.groq.com/openai/v1",
            "http://gateway.corp/v1",
            "http://203.0.113.7:8080/v1",
            "http://svc:sk-live-abc@gateway.corp/v1",
        ] {
            let objection = base_url_objection(url).unwrap_or_else(|| {
                panic!("{url} sends a key in the clear and must be refused")
            });
            assert!(objection.contains("unencrypted"), "{objection}");
            // The host is named because it is the actionable part; the URL is not,
            // because it can carry `user:password@` and this string is logged.
            assert!(
                !objection.contains("sk-live-abc") && !objection.contains("svc:"),
                "{objection}"
            );

            // And the provider refuses to be constructed at all, so a
            // hand-edited settings.json cannot route around the check.
            let err = Compatible::new(Arc::new(FakeTransport::new()), Arc::new(Secrets::new()), url)
                .err()
                .expect("construction must fail");
            assert!(matches!(err, AiError::Config(_)), "{err:?}");
        }
    }

    #[test]
    fn plaintext_is_still_allowed_where_the_traffic_never_leaves_your_network() {
        // The over-correction to avoid: "Ollama on the desktop in the next room"
        // is a real setup, no local server ships a TLS certificate, and a refusal
        // here would send that user looking for a way to disable the safeguard
        // rather than fix anything.
        for url in [
            "http://localhost:11434/v1",
            "http://127.0.0.1:1234/v1",
            "http://[::1]:8080/v1",
            "http://192.168.1.20:11434/v1",
            "http://10.0.0.5:11434/v1",
            "http://172.16.4.4:11434/v1",
            "http://169.254.10.1:11434/v1",
            "http://[fd00::1]:11434/v1",
            "http://studio.local:1234/v1",
            "http://ollama.internal/v1",
            "https://api.groq.com/openai/v1",
        ] {
            assert_eq!(base_url_objection(url), None, "{url} should be accepted");
        }
    }

    #[test]
    fn a_host_that_merely_starts_like_a_private_address_is_not_one() {
        // Prefix matching would accept all three. The parse-based check does not:
        // this is the same spoofing surface the `local` badge already guards
        // against, and it decides whether a key crosses the internet in clear.
        for url in [
            "http://10.0.0.1.evil.test/v1",
            "http://192.168.1.1@evil.test/v1",
            "http://172.16.0.1.attacker.example/v1",
            "http://notlocal/v1",
        ] {
            assert!(
                base_url_objection(url).is_some(),
                "{url} is not a private address"
            );
        }
    }

    #[test]
    fn a_name_that_starts_like_loopback_is_not_local_however_many_labels_it_has() {
        // Found by the `url_safety` fuzz target. The 127/8 check counted three dots after
        // `127.` instead of parsing an address, so these four were "local": the badge said
        // nothing leaves the Mac and plaintext was allowed, while reqwest resolved each name
        // through DNS — a name an attacker can register — and sent the key and the prompt there.
        for url in [
            "http://127.x.attacker.test/v1",
            "http://127.0.0.attacker/v1",
            "http://127.a.b.c",
            "http://127.0.0.1localhostlocalhost",
        ] {
            assert!(!is_local_base_url(url), "{url} is a DNS name, not loopback");
            assert!(base_url_objection(url).is_some(), "{url} must not get a key in plaintext");
        }
        // What the connecting parser does read as loopback is loopback, spelled however.
        assert!(is_local_base_url("http://127.1:11434/v1"));
        assert!(is_local_base_url("http://0x7f.0.0.1/v1"));
    }

    #[test]
    fn a_name_under_localhost_is_a_dns_name_and_never_local() {
        // `*.localhost` was "local": the badge said nothing leaves the Mac and plaintext carried
        // the key, while macOS's resolver sends such a name to the network's DNS server like any
        // other — whatever answers it receives the key and the prompt.
        for url in [
            "http://api.localhost:11434/v1",
            "http://ollama.localhost/v1",
            "http://a.b.localhost",
            "http://LOCALHOST.localhost",
            "http://localhost./v1",
        ] {
            assert!(!is_local_base_url(url), "{url} is resolved by DNS, not by this Mac");
            assert!(base_url_objection(url).is_some(), "{url} must not get a key in plaintext");
        }
        // Over https it may be used — the key is encrypted on the way — just not badged local.
        assert!(base_url_objection("https://api.localhost/v1").is_none());
        // The literal name, IPv4 loopback and IPv6 loopback, spelled however the parser reads them.
        for url in ["http://localhost:11434/v1", "http://LocalHost", "http://127.0.0.1", "http://127.9.9.9/v1", "http://[::1]:8080"] {
            assert!(is_local_base_url(url), "{url}");
            assert!(base_url_objection(url).is_none(), "{url}");
        }
    }

    #[test]
    fn a_backslash_ends_the_host_where_the_connecting_parser_ends_it() {
        // Found by the `url_safety` fuzz target. In an `http` URL the parser reqwest uses ends
        // the authority at `\` (WHATWG reads it as `/`), so these connect to `attacker.test`
        // and to `user`. The hand-written split read on to the last `@` and saw a loopback
        // host — a "local" badge and a plaintext key for a request that went elsewhere.
        for url in [
            "http://attacker.test\\@127.0.0.1/v1",
            "http://user\\@:pw@localhost",
            "http:\\\\attacker.test\\@localhost/v1",
        ] {
            assert!(!is_local_base_url(url), "{url} connects to a remote host");
            assert!(base_url_objection(url).is_some(), "{url} must not get a key in plaintext");
        }
    }

    #[test]
    fn a_base_url_with_no_scheme_says_so_instead_of_failing_at_request_time() {
        // reqwest's own error for this ("relative URL without a base") reaches the
        // user as a puzzling sentence about URLs, on their first question, long
        // after the moment they could have connected it to what they typed.
        let objection = base_url_objection("localhost:11434/v1").unwrap();
        assert!(objection.contains("http:// or https://"), "{objection}");

        assert!(base_url_objection("http://").is_some());
        assert!(base_url_objection("ws://localhost:11434").is_some());
        // And nothing echoes a URL that might carry credentials.
        let objection = base_url_objection("gopher://svc:sk-live-abc@host/v1").unwrap();
        assert!(!objection.contains("sk-live-abc"), "{objection}");
    }

    #[test]
    fn a_base_url_is_trimmed_so_a_pasted_value_still_works() {
        let provider = provider_at("  http://localhost:11434/v1  ", Arc::new(FakeTransport::new()));
        assert_eq!(provider.base_url, OLLAMA);
        assert!(provider.is_local());
    }

    // ── Requests, end to end through the transport seam ──────────────────

    #[tokio::test]
    async fn a_local_endpoint_is_called_without_a_key_and_without_a_407() {
        // The whole point: no credential, no MissingKey, request goes out.
        let transport = Arc::new(FakeTransport::new());
        transport.push(FakeHttpResponse::ok(vec![
            "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
            "data: [DONE]\n\n",
        ]));

        let provider = provider_at(OLLAMA, transport.clone());
        let (tx, mut rx) = mpsc::channel(16);

        // Only meaningful when no key happens to be stored for `compatible` on
        // this machine, so the assertion is guarded rather than machine-dependent.
        let stored_key = Secrets::new().has(ID);

        provider.complete_ai_request(request(), tx).await.unwrap();

        let spec = transport.only_request();
        assert_eq!(spec.url, "http://localhost:11434/v1/chat/completions");
        if !stored_key {
            assert!(
                spec.header("authorization").is_none(),
                "a local endpoint must be called with no credential"
            );
        }

        let mut got = Vec::new();
        while let Some(e) = rx.recv().await {
            got.push(e);
        }
        assert_eq!(got[0], StreamEvent::Delta("hi".into()));
    }

    #[tokio::test]
    async fn the_conservative_wire_dialect_is_used_so_strict_servers_accept_it() {
        let transport = Arc::new(FakeTransport::new());
        transport.push(FakeHttpResponse::ok(vec!["data: [DONE]\n\n"]));

        let provider = provider_at(OLLAMA, transport.clone());
        let (tx, _rx) = mpsc::channel(4);
        provider.complete_ai_request(request(), tx).await.unwrap();

        let body: Value = serde_json::from_str(&transport.only_request().body_str()).unwrap();
        // The portable field name, and no fields a stricter server might reject.
        assert_eq!(body["max_tokens"], 4096);
        assert!(body.get("max_completion_tokens").is_none());
        assert!(body.get("stream_options").is_none());
        assert_eq!(body["stream"], true);
    }

    #[tokio::test]
    async fn a_connection_refused_endpoint_reports_a_network_error_not_a_missing_key() {
        // The commonest real failure: Ollama is not running. The user needs to be
        // told that, not asked for a key they do not need.
        struct Refused;

        #[async_trait]
        impl HttpTransport for Refused {
            async fn send_http_request(
                &self,
                _req: HttpRequestSpec,
            ) -> std::result::Result<HttpResponse, String> {
                Err("tcp connect error: Connection refused (os error 61)".into())
            }
        }

        let provider =
            Compatible::new(Arc::new(Refused), Arc::new(Secrets::new()), OLLAMA).unwrap();
        let (tx, _rx) = mpsc::channel(4);

        let err = provider.complete_ai_request(request(), tx).await.unwrap_err();
        assert!(matches!(err, AiError::Network { .. }), "{err:?}");
        assert!(!err.is_missing_key());
        assert!(err.to_string().contains("Connection refused"), "{err}");
    }

    #[tokio::test]
    async fn models_from_a_local_endpoint_are_badged_local() {
        let transport = Arc::new(FakeTransport::new());
        transport.push(FakeHttpResponse::ok(vec![
            r#"{"object":"list","data":[{"id":"llama3.2"},{"id":"qwen3"}]}"#,
        ]));

        let models = provider_at(OLLAMA, transport).models().await.unwrap();

        assert_eq!(models.len(), 2);
        assert!(
            models.iter().all(|m| m.local),
            "a loopback endpoint means nothing leaves this machine"
        );
        assert!(models.iter().all(|m| m.provider == ID));
    }

    #[tokio::test]
    async fn models_from_a_hosted_compatible_endpoint_are_not_badged_local() {
        let transport = Arc::new(FakeTransport::new());
        transport.push(FakeHttpResponse::ok(vec![
            r#"{"object":"list","data":[{"id":"llama-3.3-70b"}]}"#,
        ]));

        let models = provider_at("https://api.groq.com/openai/v1", transport)
            .models()
            .await
            .unwrap();

        assert!(!models[0].local);
    }

    #[tokio::test]
    async fn an_empty_model_list_says_what_to_do_about_it() {
        // Ollama returns an empty list until something is pulled, and "no models"
        // alone reads as a bug in Dibs.
        let transport = Arc::new(FakeTransport::new());
        transport.push(FakeHttpResponse::ok(vec![r#"{"object":"list","data":[]}"#]));

        let err = provider_at(OLLAMA, transport).models().await.unwrap_err();
        assert!(err.to_string().contains("ollama pull"), "{err}");
    }

    #[tokio::test]
    async fn a_hosted_endpoints_401_is_surfaced_verbatim() {
        // A compatible endpoint that does want a key says so itself; Dibs
        // relays that rather than pre-empting it.
        let transport = Arc::new(FakeTransport::new());
        transport.push(FakeHttpResponse::error(
            401,
            r#"{"error":{"message":"Invalid API Key"}}"#,
        ));

        let provider = provider_at("https://openrouter.ai/api/v1", transport);
        let (tx, _rx) = mpsc::channel(4);

        let err = provider.complete_ai_request(request(), tx).await.unwrap_err();
        assert_eq!(err.status(), Some(401));
        assert!(err.to_string().contains("Invalid API Key"), "{err}");
    }
}
