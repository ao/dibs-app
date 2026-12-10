//! "Strip tracking parameters" (`actions::urls::strip_tracking`), whose contract is a subtractive
//! edit: everything but the removed parameters survives byte for byte.
//!
//! Properties:
//! - stripping twice is stripping once, and the second pass removes nothing;
//! - the result is the input with whole `&`-separated segments taken out of the query — the part
//!   before `?`, the surviving segments in order, and the fragment are untouched;
//! - nothing is removed that has no name, and the list of removed names matches what went.
//!
//! The input is used both raw and as the query of a URL on a host with host-scoped rules, so the
//! fuzzer reaches `HOST_SCOPED` without having to spell `youtube.com` itself.
#![no_main]

use libfuzzer_sys::fuzz_target;
use dibs_lib::actions::urls::strip_tracking;

#[derive(Debug, arbitrary::Arbitrary)]
struct Input {
    host: u8,
    query: String,
    fragment: Option<String>,
    raw: String,
}

const HOSTS: &[&str] = &["example.com", "www.youtube.com", "x.com", "open.spotify.com", "notyoutube.com", "amazon.com:443"];

fn check(url: &str) {
    let once = strip_tracking(url);
    let twice = strip_tracking(&once.url);
    assert_eq!(twice.url, once.url, "stripping twice changed {url:?}");
    assert!(twice.removed.is_empty(), "the second pass removed {:?} from {url:?}", twice.removed);
    assert!(once.url.len() <= url.len());

    let (head, fragment) = url.split_once('#').map_or((url, None), |(h, f)| (h, Some(f)));
    let Some((base, query)) = head.split_once('?') else {
        assert_eq!(once.url, url, "a URL with no query was edited");
        assert!(once.removed.is_empty());
        return;
    };
    let segments: Vec<&str> = query.split('&').collect();
    let names = |s: &&str| s.split_once('=').map_or(*s, |(n, _)| n).to_owned();
    let mut kept = segments.clone();
    let mut removed = Vec::new();
    for name in &once.removed {
        let at = kept.iter().position(|s| names(s) == *name).expect("removed a name that is not there");
        removed.push(kept.remove(at));
    }
    assert!(once.removed.iter().all(|n| !n.is_empty()), "removed a nameless segment");
    let mut expected = base.to_owned();
    if !kept.is_empty() {
        expected.push('?');
        expected.push_str(&kept.join("&"));
    }
    if let Some(fragment) = fragment {
        expected.push('#');
        expected.push_str(fragment);
    }
    assert_eq!(once.url, expected, "more than the removed segments changed in {url:?}");
}

fuzz_target!(|input: Input| {
    check(&input.raw);
    let host = HOSTS[usize::from(input.host) % HOSTS.len()];
    let mut url = format!("https://{host}/p?{}", input.query.replace('#', "%23"));
    if let Some(fragment) = &input.fragment {
        url.push('#');
        url.push_str(fragment);
    }
    check(&url);
});
