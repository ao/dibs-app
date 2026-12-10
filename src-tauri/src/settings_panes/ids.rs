//! The opaque ids the webview holds, and the one place a System Settings URL is written.
//!
//! **The webview never holds a URL.** `x-apple.systempreferences:` reaches every pane on the
//! Mac, which is why `ipc::commands::PrivacyPane` and `Bundles::open_url` refuse to take one
//! from the page. A row carries an id instead — `syspane:<bundle id>` for a pane,
//! `syspane:<bundle id>#<anchor>/<folded title>` for one of its pages, `syspane:file:<bundle id>`
//! for a third-party `.prefPane` — and Rust looks the id up in its own catalogue and builds the
//! URL from what the catalogue read off the system volume ([`settings_url`]).
//!
//! Ids are stable across rebuilds of the catalogue (they are made of what macOS names, not of
//! positions), which is what lets a choice latch (`store::latch`) as kind `action`.

/// Every id starts with this.
pub const PREFIX: &str = "syspane:";

/// The scheme System Settings answers.
pub const SCHEME: &str = "x-apple.systempreferences:";

/// The longest id accepted. The longest made on macOS 26.7.1 is under 200 characters.
pub const MAX_ID_LEN: usize = 512;

pub fn pane_id(bundle: &str) -> String {
    format!("{PREFIX}{bundle}")
}

/// A third-party `.prefPane`'s id: never the same as a system pane's, whatever its bundle claims.
pub fn file_pane_id(bundle: &str) -> String {
    format!("{PREFIX}file:{bundle}")
}

/// A page's id. The folded title is part of it because one anchor can carry several pages
/// (Displays' `ambienceSection` is both "Display Brightness" and "True Tone").
pub fn page_id(bundle: &str, anchor: &str, folded_title: &str) -> String {
    format!("{PREFIX}{bundle}#{anchor}/{folded_title}")
}

/// Whether `id` is refused before it is even looked up: not one of ours, too long, a URL or a
/// path in disguise, or carrying a control character. Lookup alone would refuse all of these too
/// (none is in a catalogue); this says so in the one message a refusal gets, before anything else
/// reads it.
pub fn refused(id: &str) -> bool {
    !id.starts_with(PREFIX)
        || id.len() > MAX_ID_LEN
        || id.contains("://")
        || id.contains(SCHEME)
        || id.chars().any(|c| c.is_control())
}

/// `x-apple.systempreferences:<bundle>` or `…:<bundle>?<anchor>`.
///
/// The bundle id comes from a system pane's `Info.plist` and the anchor from its own
/// `.searchTerms` keys, and both are still checked: a bundle id is reverse-DNS characters only,
/// or there is no URL. An anchor is written as macOS spells it — `TCP/IP`, `path=downtime` and
/// `:` are legal in a URL's query as they are — with only what a query cannot hold
/// percent-encoded (a space, `#`, `%`, quotes, brackets, anything not ASCII). Whether System
/// Settings decodes `VPN%20on%20Demand` is not verified (design §2.6): if it does not, the row
/// opens the pane's root, the "right neighbourhood".
pub fn settings_url(bundle: &str, anchor: Option<&str>) -> Option<String> {
    if bundle.is_empty() || !bundle.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')) {
        return None;
    }
    let mut url = format!("{SCHEME}{bundle}");
    if let Some(anchor) = anchor.filter(|a| !a.is_empty()) {
        url.push('?');
        for byte in anchor.bytes() {
            if is_query_safe(byte) {
                url.push(char::from(byte));
            } else {
                url.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    Some(url)
}

/// RFC 3986's `query` characters, less `%` (always encoded, so nothing reads as an escape that
/// was not one) — unreserved, sub-delims, `:` `@` `/` `?`.
fn is_query_safe(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'-' | b'.' | b'_' | b'~' | b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b';' | b'=' | b':' | b'@' | b'/' | b'?'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_anchor_with_a_space_is_percent_encoded_into_the_url() {
        assert_eq!(
            settings_url("com.apple.Network-Settings.extension", Some("VPN on Demand")).as_deref(),
            Some("x-apple.systempreferences:com.apple.Network-Settings.extension?VPN%20on%20Demand")
        );
        // What a query may hold stays as macOS spells it.
        assert_eq!(
            settings_url("com.apple.Network-Settings.extension", Some("TCP/IP")).as_deref(),
            Some("x-apple.systempreferences:com.apple.Network-Settings.extension?TCP/IP")
        );
        assert_eq!(
            settings_url("com.apple.Screen-Time-Settings.extension", Some("path=downtime")).as_deref(),
            Some("x-apple.systempreferences:com.apple.Screen-Time-Settings.extension?path=downtime")
        );
        assert_eq!(settings_url("a.b", Some("x#y%z")).as_deref(), Some("x-apple.systempreferences:a.b?x%23y%25z"));
    }

    #[test]
    fn a_bundle_id_that_is_not_reverse_dns_makes_no_url() {
        assert_eq!(settings_url("com.apple.Displays-Settings.extension", None).as_deref(), Some("x-apple.systempreferences:com.apple.Displays-Settings.extension"));
        for bad in ["", "a b", "a?b", "a/b", "https://x", "a\nb", "é.x"] {
            assert_eq!(settings_url(bad, None), None, "{bad:?}");
        }
    }

    #[test]
    fn an_id_shaped_like_a_url_is_refused() {
        for id in [
            "x-apple.systempreferences:com.apple.Displays-Settings.extension",
            "https://example.com",
            "syspane:x-apple.systempreferences:com.apple.preference.security",
            "syspane:com.apple.x://y",
            "file:///etc/passwd",
            "syspane:a\u{0}b",
            "",
        ] {
            assert!(refused(id), "{id:?}");
        }
        assert!(refused(&format!("{PREFIX}{}", "a".repeat(MAX_ID_LEN))));
        assert!(!refused(&pane_id("com.apple.Displays-Settings.extension")));
        assert!(!refused(&page_id("com.apple.Network-Settings.extension", "TCP/IP", "tcp ip")));
    }
}
