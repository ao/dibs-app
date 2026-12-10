//! What Ask is never handed from the vault, even when it matches the question.
//!
//! Ask sends what it retrieves to the user's AI provider. The vault is the user's private
//! writing, and two kinds of it must not go:
//!
//! - **A note marked private.** The marker, chosen and documented here: frontmatter
//!   `dibs: private`, or the tag `#private` (in the frontmatter's `tags` or in the text).
//!   The key 0.4.1 documented still marks a note private (`bridge_0_5_0::OLD_PRIVATE_LINE`):
//!   users' notes already carry it, and dropping it would send each of those notes to a provider.
//!   Such a note is still found in Dibs's own field — that never leaves the Mac — but an explicit
//!   Ask attachment is refused before the provider sees it.
//! - **A passage that looks like a credential**: an access key, a token, a private key block,
//!   a `password: …` line — the patterns below — or anything matching the user's own
//!   `clipboard.ignoredRegexps`, the list capture already uses to keep secrets out of the
//!   history. Only that passage is left out; the rest of the note still answers.

use crate::bridge_0_5_0::OLD_PRIVATE_LINE;
use regex::Regex;
use std::sync::LazyLock;

/// The frontmatter key whose value `private` marks a note private: the one the copy teaches. The
/// key before it still does too (`bridge_0_5_0::OLD_PRIVATE_LINE`; the module doc says why).
const PRIVATE_KEY: &str = "dibs";

/// Credential shapes, each specific enough that a match in prose is very unlikely to be a
/// false alarm; the last is the generic `name = value` form.
static PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b",
        r"(?i)aws_secret_access_key\s*[=:]\s*\S{20,}",
        r"\bgh[pousr]_[A-Za-z0-9]{30,}\b",
        r"\bgithub_pat_[A-Za-z0-9_]{40,}\b",
        r"\bxox[abposr]-[A-Za-z0-9-]{10,}",
        r"\bsk-(?:ant-|proj-)?[A-Za-z0-9_-]{20,}",
        r"\bAIza[0-9A-Za-z_-]{35}\b",
        r"\b[sr]k_(?:live|test)_[0-9A-Za-z]{16,}\b",
        r"-----BEGIN [A-Z ]*PRIVATE KEY-----",
        r"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}",
        r"(?i)\b(?:password|passwd|pwd|passphrase|secret|api[_-]?key|access[_-]?token|auth[_-]?token)\s*[:=]\s*\S{6,}",
    ]
    .iter()
    .map(|p| Regex::new(p).expect("a credential pattern is malformed"))
    .collect()
});

/// The detector: the built-in patterns and the user's own.
pub struct Secrets {
    user: Vec<Regex>,
}

impl Secrets {
    /// `user` is `clipboard.ignoredRegexps`; a pattern that does not compile is skipped, as
    /// capture skips it.
    pub fn new(user: &[String]) -> Self {
        Self { user: user.iter().filter_map(|p| Regex::new(p).ok()).collect() }
    }

    pub fn found_in(&self, text: &str) -> bool {
        PATTERNS.iter().any(|re| re.is_match(text)) || self.user.iter().any(|re| re.is_match(text))
    }
}

/// Whether a note is marked private: frontmatter `dibs: private` (or the line before it,
/// `bridge_0_5_0::OLD_PRIVATE_LINE`), or the tag `private`.
pub fn is_private(frontmatter: Option<&str>, tags: &[String]) -> bool {
    let marked = frontmatter.is_some_and(|fm| {
        fm.lines().any(|line| {
            line.split_once(':').is_some_and(|(k, v)| {
                let key = k.trim();
                let old = format!("{}: private", key.to_ascii_lowercase()) == OLD_PRIVATE_LINE;
                (key.eq_ignore_ascii_case(PRIVATE_KEY) || old)
                    && v.trim().trim_matches(|c| c == '"' || c == '\'').eq_ignore_ascii_case("private")
            })
        })
    });
    marked || tags.iter().any(|t| t.eq_ignore_ascii_case("private"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_shapes_are_found_and_prose_is_not() {
        let s = Secrets::new(&[]);
        for secret in [
            "key AKIAIOSFODNN7EXAMPLE here",
            "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            "xoxb-1234567890-abcdefghij",
            "sk-ant-api03-abcdefghijklmnopqrstuv",
            "-----BEGIN OPENSSH PRIVATE KEY-----",
            "password: hunter2hunter2",
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U",
        ] {
            assert!(s.found_in(secret), "{secret}");
        }
        for prose in ["the password policy is strict", "we discussed the API key rotation on Friday", "Akia is a name"] {
            assert!(!s.found_in(prose), "{prose}");
        }
        assert!(Secrets::new(&["^PROD-[0-9]+$".into(), "(".into()]).found_in("PROD-1234"));
    }

    #[test]
    fn the_private_marker() {
        assert!(is_private(Some("dibs: private\n"), &[]));
        assert!(is_private(Some("dibs: \"Private\""), &[]));
        assert!(is_private(None, &["Private".into()]));
        assert!(!is_private(Some("dibs: shared"), &["privacy".into()]));
    }

    #[test]
    fn private_marker_keys_match_the_product_spelling_case_insensitively() {
        // Review 17: users write the product name as shown in the app. Capitalising `Dibs` or the
        // legacy key must not send a note they marked private to an AI provider.
        let legacy = old_key();
        let legacy_upper = legacy.to_ascii_uppercase();
        for key in ["Dibs", "DIBS", legacy, legacy_upper.as_str()] {
            assert!(is_private(Some(&format!("{key}: private")), &[]), "{key}");
        }
        assert!(!is_private(Some("Dib: private"), &[]));
    }

    /// The key the Vault tooltip and the "marked private" error teach from 0.5.0. A matcher that
    /// still knew only 0.4.1's key would hand a note the user marked as they were told to an AI
    /// provider.
    #[test]
    fn dibs_private_marks_a_note_private() {
        assert!(is_private(Some("title: Safe\ndibs: private\n"), &[]));
        assert!(is_private(Some("dibs: 'private'"), &[]));
        assert!(!is_private(Some("dibs: shared"), &[]), "only the value private marks it");
    }

    /// The key before `dibs`, as the bridge holds it: the line's key, before its colon.
    fn old_key() -> &'static str {
        OLD_PRIVATE_LINE.split_once(':').expect("a key, then a colon").0
    }

    /// 0.4.1 documented the key before `dibs` (`bridge_0_5_0::OLD_PRIVATE_LINE`), so users' notes
    /// already carry it. Dropping it with the name it spells, as 0.5.1 drops every other, would send
    /// every one of those notes to a provider at the first 0.5.1 launch, with nothing on screen to
    /// say so. Built from the bridge's constant, so no literal of the key stands outside the bridge.
    #[test]
    fn the_key_before_dibs_still_marks_a_note_private() {
        let key = old_key();
        assert!(is_private(Some(&format!("title: Diary\n{OLD_PRIVATE_LINE}\n")), &[]));
        assert!(is_private(Some(&format!("{key}: \"Private\"")), &[]));
        assert!(!is_private(Some(&format!("{key}: shared")), &["privacy".into()]));
    }
}
