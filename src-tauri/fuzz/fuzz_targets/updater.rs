//! The updater's `latest.json`, read the way every installed copy reads it on its daily check —
//! tauri-plugin-updater's own `RemoteRelease` deserializer, which `updates::macos` hands the
//! response to — and the version ordering that decides whether it is an update.
//!
//! The parser is the plugin's, not Dibs's; it is fuzzed because a panic in it is a crash of the
//! app's background check, and because `latest.json` is fetched from the network.
//!
//! Properties:
//! - parsing never panics, and a release that parsed answers both Mac targets without panicking;
//! - the ordering is a total order consistent with equality — `a < b` exactly when `b > a`, `a ==
//!   b` exactly when neither is less, and transitive — which is what "newer" relies on;
//! - a version reads back as itself through `to_string`, so the banner shows what was published.
//!
//! Raw bytes in, read both as a `latest.json` and as a list of versions, so the release fixture
//! `release.sh` writes (`scripts/lib/fixtures/latest.json`) is a seed for both.
#![no_main]

use libfuzzer_sys::fuzz_target;
use semver::Version;
use std::cmp::Ordering;

fuzz_target!(|data: &[u8]| {
    if let Ok(release) = serde_json::from_slice::<tauri_plugin_updater::RemoteRelease>(data) {
        for target in ["darwin-aarch64", "darwin-x86_64", "darwin-aarch64-app", "darwin-x86_64-app"] {
            let _ = (release.download_url(target), release.signature(target));
        }
        // The plugin's default comparator: an update is a newer version than the running one.
        let _ = release.version > Version::new(0, 1, 9);
        assert_eq!(Version::parse(&release.version.to_string()).ok(), Some(release.version.clone()));
    }

    // The same bytes as a list of versions, so a `latest.json` seed also seeds the ordering.
    let text = String::from_utf8_lossy(data);
    let parsed: Vec<Version> = text
        .split(|c: char| c.is_whitespace() || c == ',' || c == '"')
        .filter_map(|v| Version::parse(v).ok())
        .take(4)
        .collect();
    for v in &parsed {
        assert_eq!(Version::parse(&v.to_string()).ok().as_ref(), Some(v), "{v} does not read back");
    }
    for a in &parsed {
        for b in &parsed {
            assert_eq!(a.cmp(b), b.cmp(a).reverse(), "{a} and {b}");
            assert_eq!(a.cmp(b) == Ordering::Equal, a == b, "{a} and {b}");
            for c in &parsed {
                if a <= b && b <= c {
                    assert!(a <= c, "{a} ≤ {b} ≤ {c} but not {a} ≤ {c}");
                }
            }
        }
    }
});
