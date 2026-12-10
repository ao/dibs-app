//! Doors into private parsers, for the fuzz targets in `src-tauri/fuzz/`.
//!
//! The fuzz crate is a separate package that links this one as a library, so it can only call
//! what is `pub`. Most of what it fuzzes already is — the framers, the codecs, the classifier —
//! but five parsers that read untrusted text are private to their module, and they are private for
//! a reason: `scan_credentials` reads a file of secret keys, `redacted_url` sits on the logging
//! path. Making them `pub` so a harness could reach them would widen the app's surface to serve a
//! test. So each is `pub(crate)` and this module is the only `pub` door, and it exists only where
//! something needs it: `cargo fuzz` builds with `--cfg fuzzing`, and `cfg(test)` keeps the door
//! compiled — and therefore linted by `clippy --all-targets` — on every gate run, so a renamed
//! parser breaks the build here rather than in a fuzz crate nobody builds that day.
//!
//! Each function is the parser itself, called unchanged, so a finding is a finding about the
//! production code and never about a copy of it.

/// `answers::route` at a fixed moment — Tuesday 27 October 2026, 10:00 in Dubai, an `en-US`
/// locale — so a finding reproduces whatever day it is replayed on. `None` for no answer, and for
/// a network grammar's intent, which carries no text of its own.
pub fn answers_route(query: &str) -> Option<crate::answers::Answer> {
    let now: jiff::Zoned = "2026-10-27T10:00:00[Asia/Dubai]".parse().ok()?;
    let env = crate::answers::Env { now, place: Some("AE".to_owned()), locale: Some("US".to_owned()), hour12: None };
    match crate::answers::route(query, &env)? {
        crate::answers::Intent::Ready(answer) => Some(answer),
        crate::answers::Intent::Currency(_) | crate::answers::Intent::Weather(_) => None,
    }
}

/// `ai::aws::scan_config`: whether `~/.aws/config` defines `profile`, and the region it names.
pub fn aws_scan_config(text: &str, profile: &str) -> (bool, Option<String>) {
    crate::ai::aws::scan_config(text, profile)
}

/// `ai::aws::scan_credentials`: whether `~/.aws/credentials` has a `[profile]` section.
pub fn aws_scan_credentials(text: &str, profile: &str) -> bool {
    crate::ai::aws::scan_credentials(text, profile)
}

/// `ai::provider::redacted_url`: a URL as it may be logged.
pub fn redacted_url(url: &str) -> String {
    crate::ai::provider::redacted_url(url)
}

/// `actions::apps::xml_string_for_key`: the `<string>` after `<key>{key}</key>` in an XML plist.
pub fn plist_string_for_key(xml: &str, key: &str) -> Option<String> {
    crate::actions::apps::xml_string_for_key(xml, key)
}

/// `actions::apps::decode_entities`: the five XML entities and `&#39;`.
pub fn decode_xml_entities(raw: &str) -> String {
    crate::actions::apps::decode_entities(raw)
}

/// `capture::rebuild::meaning`: what a screenshot's TIFF decodes to — the read every copy that
/// brings a PNG and a TIFF pays (`capture::pipeline` step 5b). `Ok` when the check could read it.
pub fn screenshot_tiff_is_readable(tiff: &[u8]) -> bool {
    crate::capture::rebuild::meaning(tiff).is_ok()
}
