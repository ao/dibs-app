//! Stripping tracking parameters out of a URL.
//!
//! Maccy #1332 asks for this and it is closed as out of scope. Here it is a pure
//! function over a string (spec §15.2: "one-line ⌘K actions").
//!
//! ## The governing rule: a false positive is much worse than a false negative
//!
//! Removing a parameter that turns out to be load-bearing produces a URL that
//! 404s, loses a search query, or lands on the wrong page — and the user finds
//! out *after* pasting it into a message. A tracking parameter that survives
//! costs them nothing they can perceive. So the list below is deliberately short
//! and every entry is a parameter with no function other than attribution.
//!
//! That is why these are **not** stripped globally, despite being tracking
//! parameters in practice:
//!
//! | Parameter | Why not |
//! |---|---|
//! | `ref` | GitHub, Substack and countless CMSs use it for routing. |
//! | `s` | The near-universal spelling of "search". |
//! | `t` | Timestamp on video sites — removing it discards the moment you linked to. |
//! | `si` | Spotify and YouTube share-id, but also a real parameter elsewhere. |
//!
//! `s`, `t` and `si` *are* stripped, but only on the hosts where they are known
//! to be share identifiers — see [`HOST_SCOPED`]. Host-scoping is what makes it
//! safe to strip the three parameters people most want gone.

use crate::capture::classify::url_host;

/// Parameters removed on any host.
///
/// Every entry is a pure attribution token: no site's routing depends on one, so
/// removing it cannot change what the URL resolves to.
const GLOBAL: &[&str] = &[
    // Google Ads and friends.
    "gclid",
    "gclsrc",
    "dclid",
    "gbraid",
    "wbraid",
    "gad_source",
    "srsltid",
    // Meta.
    "fbclid",
    "fb_action_ids",
    "fb_action_types",
    "fb_source",
    "fb_ref",
    // Microsoft / Bing.
    "msclkid",
    // Mailchimp.
    "mc_cid",
    "mc_eid",
    // Instagram share ids.
    "igshid",
    "igsh",
    // Yandex, HubSpot, Klaviyo.
    "yclid",
    "_hsenc",
    "_hsmi",
    "_kx",
    // Twitter/X ad click id.
    "twclid",
];

/// Families matched by prefix rather than by exact name, because their tails are
/// open-ended: `utm_id`, `utm_content`, `utm_source_platform`, and whatever a
/// marketing tool invents next quarter. Matomo's `mtm_` is the same scheme.
///
/// Kept separate from [`GLOBAL`] so that
/// `no_global_parameter_is_redundant_with_a_prefix` can assert the two lists do
/// not overlap — a duplicate entry would be dead code hiding in a table nobody
/// re-reads.
const GLOBAL_PREFIXES: &[&str] = &["utm_", "mtm_"];

/// Parameters removed only on the hosts where they are known to be share
/// identifiers rather than something the page needs.
///
/// Matching is on the registrable host *or any subdomain of it*, so
/// `www.youtube.com` and `m.youtube.com` both match `youtube.com` while
/// `notyoutube.com` does not.
pub const HOST_SCOPED: &[(&str, &[&str])] = &[
    ("twitter.com", &["s", "t"]),
    ("x.com", &["s", "t"]),
    ("youtube.com", &["si", "pp"]),
    ("youtu.be", &["si"]),
    ("open.spotify.com", &["si", "nd", "_branch_match_id"]),
    ("instagram.com", &["img_index"]),
    ("reddit.com", &["share_id", "rdt"]),
    ("linkedin.com", &["trackingId", "trk", "originalSubdomain"]),
    (
        "amazon.com",
        &[
            "pd_rd_r", "pd_rd_w", "pd_rd_wg", "pf_rd_p", "pf_rd_r", "psc",
        ],
    ),
];

/// The result of a strip: the new URL, and what was taken out of it.
///
/// `removed` exists so the panel can say *what* it did. "Stripped 3 tracking
/// parameters" is the difference between a user trusting this action and
/// wondering whether it ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stripped {
    pub url: String,
    /// The names of the removed parameters, in the order they appeared.
    pub removed: Vec<String>,
}

impl Stripped {
    pub fn changed(&self) -> bool {
        !self.removed.is_empty()
    }
}

/// Remove tracking parameters from `url`.
///
/// Everything else is preserved byte-for-byte: the scheme, the authority, the
/// path, the order and encoding of the surviving parameters, and the fragment.
/// This is a subtractive edit, not a re-serialisation — a URL normaliser would
/// change things nobody asked it to.
///
/// Input with no query comes back unchanged with nothing removed, rather than
/// erroring. `applies_to` already restricts the action to `ClipKind::Url`, and a
/// URL shape this cannot parse is one it should not be editing.
pub fn strip_tracking(url: &str) -> Stripped {
    // The fragment is split off first: it comes after the query, so splitting on
    // `?` first would leave the fragment attached to the last parameter's value.
    let (without_fragment, fragment) = match url.split_once('#') {
        Some((head, frag)) => (head, Some(frag)),
        None => (url, None),
    };

    let Some((base, query)) = without_fragment.split_once('?') else {
        return Stripped {
            url: url.to_owned(),
            removed: Vec::new(),
        };
    };

    // The host is the one before the query. Read from the whole string, `url_host` takes the
    // first `://` it finds, and when the URL's own is not before the `?` that is text inside a
    // parameter — which this function edits — so a second pass could find another host, and
    // another host's rules: `a?utm_x=://e.com/&b=://youtu.be/&si=1` lost `si` only on the second
    // strip. Found by the `urls` fuzz target, whose first property is that stripping twice is
    // stripping once.
    let host = url_host(base).unwrap_or_default();
    // `url_host` keeps the port, which is not part of a host rule.
    let host = host.split_once(':').map_or(host.as_str(), |(h, _)| h);
    let scoped = HOST_SCOPED
        .iter()
        .find(|(rule, _)| matches_host(host, rule))
        .map_or(&[] as &[&str], |(_, params)| *params);

    let mut kept: Vec<&str> = Vec::new();
    let mut removed: Vec<String> = Vec::new();

    for segment in query.split('&') {
        let name = segment.split_once('=').map_or(segment, |(n, _)| n);
        if !name.is_empty() && is_tracking(name, scoped) {
            removed.push(name.to_owned());
        } else {
            // Empty segments (`a=1&&b=2`) are kept: they are not tracking, and
            // dropping them would be a change the user did not ask for.
            kept.push(segment);
        }
    }

    let mut out = String::with_capacity(url.len());
    out.push_str(base);
    if !kept.is_empty() {
        out.push('?');
        out.push_str(&kept.join("&"));
    }
    if let Some(fragment) = fragment {
        out.push('#');
        out.push_str(fragment);
    }

    Stripped { url: out, removed }
}

/// Whether `name` is a parameter to remove.
///
/// Case-insensitive: `UTM_SOURCE` appears in the wild often enough, and no site
/// distinguishes two parameters by the case of their names on purpose.
fn is_tracking(name: &str, scoped: &[&str]) -> bool {
    let lower = name.to_ascii_lowercase();

    GLOBAL_PREFIXES.iter().any(|p| lower.starts_with(p))
        || GLOBAL.iter().any(|g| lower == *g)
        || scoped.iter().any(|s| s.eq_ignore_ascii_case(name))
}

/// Whether `host` is `rule` or a subdomain of it.
///
/// The leading dot is the point: without it, `notyoutube.com` would match a rule
/// for `youtube.com` and have its parameters stripped by someone else's rules.
fn matches_host(host: &str, rule: &str) -> bool {
    host == rule || host.strip_suffix(rule).is_some_and(|p| p.ends_with('.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_named_inside_the_query_is_not_the_urls_host() {
        // Found by the `urls` fuzz target. The host came from the first `://` anywhere, so once
        // the first strip removed the parameter holding it, a second strip read `youtu.be` out
        // of another parameter and applied YouTube's rules. Now both read no host at all.
        let messy = "a?utm_x=://e.com/&b=://youtu.be/&si=1";
        let once = strip_tracking(messy);
        assert_eq!(once.url, "a?b=://youtu.be/&si=1");
        assert_eq!(strip_tracking(&once.url).url, once.url);
        // And a real URL's own host still decides, whatever its parameters name.
        assert_eq!(
            strip_tracking("https://example.com/r?next=https://www.youtube.com/w&si=abc").url,
            "https://example.com/r?next=https://www.youtube.com/w&si=abc"
        );
        assert_eq!(strip_tracking("https://youtu.be/x?si=abc&t=3").url, "https://youtu.be/x?t=3");
    }

    #[test]
    fn utm_parameters_are_removed_by_prefix() {
        // `utm_` has an open-ended tail, so an exact list would always be one
        // release behind whatever a marketing tool invented this quarter.
        let stripped = strip_tracking(
            "https://example.com/post?utm_source=news&utm_medium=email&utm_campaign=q3&utm_id=7&utm_source_platform=x",
        );

        assert_eq!(stripped.url, "https://example.com/post");
        assert_eq!(stripped.removed.len(), 5);
    }

    #[test]
    fn the_question_mark_goes_too_when_nothing_survives() {
        // A trailing `?` is legal but looks broken, and some servers treat it
        // differently from no query at all.
        assert_eq!(
            strip_tracking("https://example.com/a?utm_source=x").url,
            "https://example.com/a"
        );
    }

    #[test]
    fn surviving_parameters_keep_their_order_and_encoding() {
        // This is a subtractive edit, not a re-serialisation. A normaliser that
        // re-encoded would change values the user did not ask it to touch.
        let stripped =
            strip_tracking("https://example.com/s?q=caf%C3%A9%20bar&utm_source=x&page=2&sort=desc");

        assert_eq!(
            stripped.url,
            "https://example.com/s?q=caf%C3%A9%20bar&page=2&sort=desc"
        );
        assert_eq!(stripped.removed, ["utm_source"]);
    }

    #[test]
    fn the_fragment_survives_and_is_not_mistaken_for_a_parameter() {
        // The fragment comes after the query, so splitting on `?` first would
        // leave `#section` glued to the last parameter's value.
        let stripped = strip_tracking("https://example.com/doc?utm_source=x&a=1#section-2");

        assert_eq!(stripped.url, "https://example.com/doc?a=1#section-2");
    }

    #[test]
    fn a_fragment_only_url_is_untouched() {
        let url = "https://example.com/doc#section";
        assert_eq!(strip_tracking(url).url, url);
    }

    #[test]
    fn a_url_with_no_query_is_returned_unchanged() {
        for url in [
            "https://example.com",
            "https://example.com/",
            "https://example.com/a/b/c",
            "mailto:someone@example.com",
        ] {
            let stripped = strip_tracking(url);
            assert_eq!(stripped.url, url, "{url}");
            assert!(!stripped.changed(), "{url}");
        }
    }

    #[test]
    fn a_url_with_only_ordinary_parameters_is_returned_unchanged() {
        let url = "https://example.com/search?q=rust&page=2";

        let stripped = strip_tracking(url);

        assert_eq!(stripped.url, url);
        assert!(!stripped.changed(), "nothing should have been removed");
    }

    // ── the false-positive rule ──────────────────────────────────────────

    #[test]
    fn ambiguous_parameters_are_kept_on_hosts_with_no_rule() {
        // The governing rule: `ref`, `s`, `t` and `si` are tracking parameters in
        // practice and load-bearing often enough that removing them globally
        // would break real URLs. A surviving tracker costs nothing perceptible.
        let url = "https://example.com/page?ref=twitter&s=query&t=42&si=abc";

        let stripped = strip_tracking(url);

        assert_eq!(stripped.url, url);
        assert!(!stripped.changed());
    }

    #[test]
    fn a_search_query_named_s_survives() {
        // The concrete regression the rule above exists to prevent: stripping
        // `s` globally would silently turn a search result link into a homepage.
        let url = "https://wordpress.example/?s=how+to+sort+lines";

        assert_eq!(strip_tracking(url).url, url);
    }

    // ── host-scoped rules ────────────────────────────────────────────────

    #[test]
    fn twitter_share_parameters_are_stripped_on_twitter() {
        let stripped = strip_tracking("https://x.com/user/status/123?s=20&t=AbCdEf");

        assert_eq!(stripped.url, "https://x.com/user/status/123");
        assert_eq!(stripped.removed, ["s", "t"]);
    }

    #[test]
    fn a_youtube_timestamp_survives_while_the_share_id_does_not() {
        // `t` is the moment you linked to. Stripping it on YouTube would discard
        // the entire point of the link, which is why the host rules are
        // per-parameter rather than per-host.
        let stripped = strip_tracking("https://youtu.be/dQw4w9WgXcQ?si=xyz&t=43");

        assert_eq!(stripped.url, "https://youtu.be/dQw4w9WgXcQ?t=43");
        assert_eq!(stripped.removed, ["si"]);
    }

    #[test]
    fn host_rules_apply_to_subdomains() {
        for url in [
            "https://youtube.com/watch?v=x&si=1",
            "https://www.youtube.com/watch?v=x&si=1",
            "https://m.youtube.com/watch?v=x&si=1",
        ] {
            assert_eq!(strip_tracking(url).removed, ["si"], "{url}");
        }
    }

    #[test]
    fn a_host_rule_does_not_apply_to_a_lookalike_domain() {
        // `notyoutube.com` is somebody else's site, and applying YouTube's rules
        // to it could remove a parameter their pages depend on. The dot in the
        // suffix check is what prevents it.
        let url = "https://notyoutube.com/watch?si=needed";

        assert_eq!(strip_tracking(url).url, url);
        assert!(!strip_tracking(url).changed());
    }

    #[test]
    fn host_matching_ignores_a_port_and_userinfo() {
        // `url_host` keeps the port and drops userinfo; the rule table has
        // neither, so both have to be handled here or the rule silently misses.
        assert_eq!(
            strip_tracking("https://user@x.com:443/status/1?s=20").removed,
            ["s"]
        );
    }

    #[test]
    fn host_matching_is_case_insensitive() {
        // `url_host` lowercases, so this asserts that it is being used rather
        // than a hand-rolled comparison that would not.
        assert_eq!(strip_tracking("https://X.COM/a?s=20").removed, ["s"]);
    }

    // ── edge cases ───────────────────────────────────────────────────────

    #[test]
    fn parameter_names_are_matched_case_insensitively() {
        assert_eq!(
            strip_tracking("https://example.com/?UTM_SOURCE=x&FBCLID=y").url,
            "https://example.com/"
        );
    }

    #[test]
    fn a_bare_parameter_with_no_value_is_still_matched() {
        // `?utm_source&a=1` is valid and means an empty value.
        let stripped = strip_tracking("https://example.com/?utm_source&a=1");

        assert_eq!(stripped.url, "https://example.com/?a=1");
        assert_eq!(stripped.removed, ["utm_source"]);
    }

    #[test]
    fn empty_query_segments_are_preserved() {
        // `a=1&&b=2` is ugly and legal. Removing the empty segment would be a
        // change nobody asked for, and this function only ever subtracts
        // trackers.
        let url = "https://example.com/?a=1&&b=2";

        assert_eq!(strip_tracking(url).url, url);
    }

    #[test]
    fn an_empty_query_string_is_left_exactly_as_it_was() {
        // `https://example.com/?` has an empty query. There is nothing to strip,
        // so nothing changes — including the `?`.
        let url = "https://example.com/?";

        let stripped = strip_tracking(url);

        assert_eq!(stripped.url, url);
        assert!(!stripped.changed());
    }

    #[test]
    fn a_tracking_parameter_whose_value_contains_an_ampersand_escape_is_removed_whole() {
        // The value is percent-encoded, so `%26` is not a separator. A splitter
        // that decoded first would cut the parameter in half and leave the tail
        // behind.
        let stripped = strip_tracking("https://example.com/?utm_campaign=a%26b&keep=1");

        assert_eq!(stripped.url, "https://example.com/?keep=1");
    }

    #[test]
    fn text_that_is_not_a_url_comes_back_unchanged_rather_than_erroring() {
        // `applies_to` restricts the action to ClipKind::Url, but the id is also
        // reachable from the CLI. Doing nothing is the only safe answer.
        for input in ["", "not a url", "hello?world", "?utm_source=x"] {
            let stripped = strip_tracking(input);
            // A bare `?utm_source=x` has no host, so no host rule applies — but
            // the global list still does, which is correct: `utm_` is never
            // load-bearing.
            if input == "?utm_source=x" {
                assert_eq!(stripped.url, "");
            } else {
                assert_eq!(stripped.url, input, "{input:?}");
            }
        }
    }

    #[test]
    fn every_host_scoped_rule_names_a_host_without_a_scheme_or_a_path() {
        // A typo like "https://x.com" in the table would silently never match,
        // and nothing else would notice.
        for (host, params) in HOST_SCOPED {
            assert!(!host.contains("://"), "{host} should be a bare host");
            assert!(!host.contains('/'), "{host} should be a bare host");
            assert_eq!(
                *host,
                host.to_ascii_lowercase(),
                "{host} should be lowercase"
            );
            assert!(!params.is_empty(), "{host} has an empty parameter list");
        }
    }

    #[test]
    fn no_global_parameter_is_redundant_with_a_prefix() {
        // Two ways to spell the same rule means one of them is dead, and a dead
        // entry in a table like this is how the reasoning behind it gets lost.
        for param in GLOBAL {
            assert!(
                !GLOBAL_PREFIXES.iter().any(|p| param.starts_with(p)),
                "{param} is already covered by a prefix rule"
            );
        }
    }

    #[test]
    fn no_host_scoped_parameter_is_already_in_the_global_list() {
        // A duplicate would mean the host rule is dead code, and the *reason*
        // it is host-scoped — that removing it globally is unsafe — has been
        // quietly violated somewhere else in the table.
        for (host, params) in HOST_SCOPED {
            for param in *params {
                let lower = param.to_ascii_lowercase();
                assert!(
                    !GLOBAL.contains(&lower.as_str()),
                    "{host}'s {param} is already stripped globally"
                );
                assert!(
                    !GLOBAL_PREFIXES.iter().any(|p| lower.starts_with(p)),
                    "{host}'s {param} is already stripped globally by prefix"
                );
            }
        }
    }

    /// Properties over generated URLs, run by every `cargo test`. The `urls` fuzz target in
    /// `src-tauri/fuzz/` holds the same claims for longer.
    mod properties {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn stripping_twice_is_stripping_once_and_only_takes_out_whole_parameters(
                url in "https://(example\\.com|www\\.youtube\\.com|x\\.com|amazon\\.com:443)/p(\\?((utm_[a-z]{1,4}|si|t|s|q|fbclid|ref|pp)(=[a-z0-9%]{0,4})?&?){0,6})?(#[a-z?&=]{0,6})?",
            ) {
                let once = strip_tracking(&url);
                let twice = strip_tracking(&once.url);
                prop_assert_eq!(&twice.url, &once.url);
                prop_assert!(twice.removed.is_empty());
                // Subtractive: what is left is the input less whole `&` segments, so every
                // segment of the output's query is a segment of the input's.
                let segments = |u: &str| -> Vec<String> {
                    u.split('#').next().unwrap_or_default().split_once('?').map_or(Vec::new(), |(_, q)| q.split('&').map(str::to_owned).collect())
                };
                let before = segments(&url);
                prop_assert!(segments(&once.url).iter().all(|s| before.contains(s)), "{} → {}", url, once.url);
                prop_assert!(once.url.len() <= url.len());
            }
        }
    }
}
