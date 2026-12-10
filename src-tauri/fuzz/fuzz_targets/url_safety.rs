//! The checks that stand between a user-typed URL and a request carrying an API key, against the
//! parser the request is actually made with (`url`, which reqwest connects through).
//!
//! - `ai::compatible::base_url_objection` refuses a plaintext `http://` endpoint unless its host is
//!   on the user's own network, and `is_local_base_url` is the "local" privacy badge. Property: if
//!   either says local or private, the host `url` connects to is local or private too. Otherwise
//!   the key and the prompt cross the internet unencrypted under a badge that says they did not.
//! - `ai::provider::redacted_url` is how a URL is logged. Property: no username, password or query
//!   that `url` would send leaves through it.
//! - `ai::aws::is_region_code` guards the host Bedrock is called on. Property: a Region it accepts
//!   makes `bedrock-runtime.{region}.amazonaws.com` and nothing else.
//! - `ai::bedrock::profile_name_objection` guards a name Dibs prints into a command the user is
//!   told to paste. Property: a name it accepts has nothing a shell would interpret.
//!
//! The URLs are built from parts — schemes, userinfo, the host forms that confuse hand-written
//! parsers (backslashes, dotted look-alikes, IPv6, percent-escapes) — as well as taken raw.
#![no_main]

use arbitrary::Unstructured;
use libfuzzer_sys::fuzz_target;
use dibs_lib::ai::aws::is_region_code;
use dibs_lib::ai::bedrock::profile_name_objection;
use dibs_lib::ai::compatible::{base_url_objection, is_local_base_url};
use dibs_lib::fuzzing::redacted_url;
use std::net::IpAddr;
use url::{Host, Url};

const SCHEMES: &[&str] = &["http://", "https://", "HTTP://", "http:/", "http:\\\\", "ftp://", ""];
const HOSTS: &[&str] = &[
    "localhost", "LOCALHOST", "127.0.0.1", "127.1", "127.0.0.example.com", "127.a.b.c", "0x7f.0.0.1",
    "2130706433", "0.0.0.0", "[::1]", "[::ffff:127.0.0.1]", "[fe80::1]", "[fd00::1]", "10.0.0.1",
    "10.0.0.1.evil.test", "192.168.1.20", "172.16.0.1", "169.254.1.1", "8.8.8.8", "evil.test",
    "box.local", "svc.internal", "nas.home.arpa", "api.localhost", "%31%32%37.0.0.1", "ｌｏｃａｌｈｏｓｔ",
    "localhost.", "127.0.0.1.", "", " ",
];
const JOINERS: &[&str] = &["", "\\", "/", "@", "\t", "\n", "#", "?", ":", "%2F", "\\@", " "];

fn host_is_private(host: &Host<&str>) -> bool {
    match host {
        Host::Domain(d) => {
            let d = d.trim_end_matches('.');
            d == "localhost"
                || d.ends_with(".local")
                || d.ends_with(".internal")
                || d.ends_with(".home.arpa")
        }
        Host::Ipv4(v4) => v4.is_private() || v4.is_link_local() || v4.is_loopback() || v4.is_unspecified(),
        Host::Ipv6(v6) => {
            let first = v6.segments()[0];
            v6.is_loopback() || v6.is_unspecified() || first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80
                || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback() || v4.is_private())
        }
    }
}

fn host_is_loopback(host: &Host<&str>) -> bool {
    match host {
        Host::Domain(d) => {
            let d = d.trim_end_matches('.');
            // Literal `localhost` alone: a name under it goes to DNS on macOS.
            d == "localhost"
        }
        Host::Ipv4(v4) => v4.is_loopback() || v4.is_unspecified(),
        Host::Ipv6(v6) => v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback()) || IpAddr::V6(*v6).is_unspecified(),
    }
}

fn check_base_url(raw: &str) {
    // What reqwest would do with the endpoint the provider builds from this base.
    let parsed = Url::parse(raw.trim());
    if is_local_base_url(raw) {
        if let Ok(url) = &parsed {
            if let Some(host) = url.host() {
                assert!(host_is_loopback(&host), "{raw:?} is badged local but connects to {host}");
            }
        }
    }
    if base_url_objection(raw).is_none() {
        if let Ok(url) = &parsed {
            if url.scheme() == "http" {
                let host = url.host().expect("an http URL has a host");
                assert!(host_is_private(&host), "plaintext {raw:?} is allowed but connects to {host}");
            }
        }
    }
}

fn check_redaction(raw: &str) {
    let logged = redacted_url(raw);
    let Ok(url) = Url::parse(raw) else { return };
    // What is logged on purpose: the scheme, host, port and path, as `url` reads them. A marker
    // the generator planted in a credential position must not reach the log unless it is also
    // there, in a part that is logged on purpose.
    let public = format!(
        "{}://{}{}{}",
        url.scheme(),
        url.host_str().unwrap_or_default(),
        url.port().map(|p| format!(":{p}")).unwrap_or_default(),
        url.path()
    );
    let leaked = |part: &str, marker: &str| part.contains(marker) && logged.contains(marker) && !public.contains(marker);
    assert!(!leaked(url.username(), "user"), "the username of {raw:?} is logged: {logged:?}");
    assert!(!leaked(url.password().unwrap_or_default(), "SECRETPW"), "the password of {raw:?} is logged: {logged:?}");
    assert!(!leaked(url.query().unwrap_or_default(), "SECRETQUERY"), "the query of {raw:?} is logged: {logged:?}");
}

fn built(u: &mut Unstructured<'_>) -> arbitrary::Result<String> {
    let mut url = String::from(*u.choose(SCHEMES)?);
    if u.arbitrary()? {
        url.push_str("user");
        url.push_str(u.choose(JOINERS)?);
        url.push_str(":SECRETPW");
        url.push_str(u.choose(JOINERS)?);
        url.push('@');
    }
    url.push_str(u.choose(HOSTS)?);
    for _ in 0..u.int_in_range(0..=2)? {
        url.push_str(u.choose(JOINERS)?);
        url.push_str(u.choose(HOSTS)?);
    }
    if u.arbitrary()? {
        url.push_str(&format!(":{}", u.int_in_range(0..=65535u32)?));
    }
    url.push_str(*u.choose(&["", "/v1", "/v1/", "\\v1"])?);
    if u.arbitrary()? {
        url.push_str("?api-key=SECRETQUERY");
    }
    if u.arbitrary()? {
        url.push_str("#frag");
    }
    Ok(url)
}

fuzz_target!(|data: &[u8]| {
    let mut u = Unstructured::new(data);
    let Ok(url) = built(&mut u) else { return };
    check_base_url(&url);
    check_redaction(&url);

    let raw = String::from_utf8_lossy(u.take_rest()).into_owned();
    check_base_url(&raw);
    check_redaction(&raw);

    let region = raw.trim();
    if is_region_code(region) {
        let host = format!("bedrock-runtime.{region}.amazonaws.com");
        let url = Url::parse(&format!("https://{host}/model")).expect("a Region that makes no URL");
        assert_eq!(url.host_str(), Some(host.as_str()), "{region:?} moved the host");
    }
    if profile_name_objection(&raw).is_none() {
        assert!(
            !raw.chars().any(|c| c.is_whitespace() || c.is_control() || ";|&$`'\"\\<>(){}[]*?!~#=".contains(c)),
            "a profile name a shell would interpret: {raw:?}"
        );
    }
});
