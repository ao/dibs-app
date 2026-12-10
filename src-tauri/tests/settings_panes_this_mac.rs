//! System Settings from the field against **this Mac's** system volume (design §9.2): the real
//! catalogue, built by the real host, and the design's 28-word acceptance list.
//!
//! macOS only, and run on the Mac (`scripts/target-budget.sh cargo test --test
//! settings_panes_this_mac`). Tolerant of OS updates where the design says to be: a row is asked
//! to be within a few of the top, not at an exact index — except the rows whose place is a safety
//! rule (`display` puts Displays first).
//!
//! Bounded by counts, never by a clock (COMMON.md's bug class 9): the build is held to the files
//! and bytes it reads.
#![cfg(target_os = "macos")]

use std::sync::Arc;

use dibs_lib::platform::macos::system_settings::MacSettingsHost;
use dibs_lib::platform::macos::MacBundles;
use dibs_lib::platform::Bundles;
use dibs_lib::settings_panes::catalogue::{looks_human, Catalogue, Roots};
use dibs_lib::settings_panes::host::SettingsHost;
use dibs_lib::settings_panes::{ids, matching, SettingsPanes};

fn real() -> Catalogue {
    Catalogue::build(&Roots::system(), &MacSettingsHost)
}

/// The first rows All shows for `query`, as `title ‹parent›` (or the pane's name alone).
fn first_rows(catalogue: &Catalogue, query: &str) -> Vec<String> {
    let index = matching::Index::new(catalogue);
    matching::search(catalogue, &index, query, matching::Scope::All)
        .iter()
        .map(|hit| {
            let pane = &catalogue.panes[hit.pane];
            match hit.page {
                None => pane.name.clone(),
                Some(j) => format!("{} ‹{}›", pane.pages[j].title, pane.name),
            }
        })
        .collect()
}

fn english() -> bool {
    MacSettingsHost.languages().first().is_some_and(|l| l.starts_with("en"))
}

#[test]
fn every_offered_pane_on_this_mac_has_a_human_name_and_an_icon() {
    let c = real();
    assert!(c.panes.len() >= 30, "only {} panes: {:?}", c.panes.len(), c.panes.iter().map(|p| &p.name).collect::<Vec<_>>());
    for pane in &c.panes {
        eprintln!("{:34} {:58} {:4} pages{}", pane.name, pane.bundle, pane.pages.len(), pane.parent.as_ref().map(|p| format!(" (in {p})")).unwrap_or_default());
        assert!(looks_human(&pane.name), "{} is named {:?}", pane.bundle, pane.name);
        // The icon comes from a declared type, or the bundle on disk through `IconCache`'s call.
        let icon = match &pane.icon_type {
            Some(uti) => MacSettingsHost.type_icon_png(uti, 32),
            None => MacBundles::new().icon_png(&pane.path, 32),
        };
        assert!(icon.is_some_and(|png| png.starts_with(b"\x89PNG")), "{} has nothing to draw", pane.bundle);
    }
    let icon = MacSettingsHost.type_icon_png("com.apple.graphic-icon.battery", 32);
    assert!(icon.is_some_and(|png| png.starts_with(b"\x89PNG")), "a declared type rasterises");
}

#[test]
fn every_settings_url_parses() {
    let c = real();
    let mut checked = 0;
    for pane in c.panes.iter().filter(|p| !p.third_party) {
        let url = ids::settings_url(&pane.bundle, None).expect("a system pane always has a URL");
        assert!(url::Url::parse(&url).is_ok(), "{url}");
        for page in &pane.pages {
            let url = ids::settings_url(&pane.bundle, Some(&page.anchor)).unwrap();
            assert!(url::Url::parse(&url).is_ok(), "{url}");
            assert!(!url.contains(' '), "{url}");
            checked += 1;
        }
    }
    assert!(checked > 300, "only {checked} pages");
}

/// The design's 0.3 s bound, said as what the build reads rather than how long it took: every
/// `Info.plist` once, a search index per pane, and the few tables names need.
#[test]
fn the_catalogue_reads_a_bounded_number_of_files() {
    let c = real();
    let stats = c.stats;
    eprintln!("{} panes from {} candidates: {} files, {} bytes", c.panes.len(), stats.candidates, stats.files, stats.bytes);
    assert!(stats.files <= 600, "{} files", stats.files);
    assert!(stats.bytes <= 16 * 1024 * 1024, "{} bytes", stats.bytes);
    assert!(stats.candidates >= 40, "{} candidates", stats.candidates);
}

#[test]
fn the_service_answers_from_the_real_catalogue() {
    let panes = SettingsPanes::new(Arc::new(MacSettingsHost), Roots::system(), Arc::new(|| true));
    // The build itself, here on the test's thread; `warm` gives it a thread of its own in the app.
    panes.refresh_now();
    assert!(panes.status().ready);
    let reply = panes.search("display", false, None);
    assert_eq!(reply.rows.first().map(|r| r.title.as_str()), Some("Displays"));
    assert_eq!(panes.builds(), 1);
}

/// The 28 words of design §3 / probe.py's corpus, with where each one's row is on macOS 26.7.1.
/// `1` is first; the three known misses (hot corners, time zone, mission control) are within 4,
/// as the design records, and the rest within 3 so an OS update's new page does not fail it.
#[test]
fn the_acceptance_list_finds_the_owners_rows_on_this_mac() {
    if !english() {
        eprintln!("skipped: the acceptance list is English and this Mac is not");
        return;
    }
    let c = real();
    let cases: &[(&str, &str, usize)] = &[
        ("display", "Displays", 1),
        ("display settings", "Display Settings ‹Displays›", 1),
        ("monitor", "Display Settings ‹Displays›", 1),
        ("resolution", "Screen Resolution ‹Displays›", 1),
        ("wifi", "Wi\u{2011}Fi", 1),
        ("wi-fi", "Wi\u{2011}Fi", 1),
        ("bluetooth", "Bluetooth", 1),
        ("accessibility", "Accessibility", 1),
        ("full disk", "Full Disk Access ‹Privacy & Security›", 1),
        ("screen recording", "Screen Recording ‹Privacy & Security›", 1),
        ("automation", "Automation ‹Privacy & Security›", 1),
        ("night shift", "Night Shift options ‹Displays›", 1),
        ("dark mode", "Appearance", 3),
        ("wallpaper", "Wallpaper", 1),
        ("vpn", "VPN", 1),
        ("printer", "Printers & Scanners", 1),
        ("login items", "Login Items", 1),
        ("startup", "Startup Disk", 1),
        ("firewall", "‹Network›", 1),
        ("battery", "Battery", 1),
        ("volume", "Sound volume ‹Sound›", 3),
        ("hot corners", "Hot Corner Shortcuts ‹Desktop & Dock›", 4),
        ("screen saver", "Change the screen saver ‹Wallpaper›", 1),
        ("keyboard shortcuts", "Keyboard shortcuts ‹Keyboard›", 1),
        ("input monitoring", "Input Monitoring ‹Privacy & Security›", 1),
        ("camera", "Camera ‹Privacy & Security›", 1),
        ("time zone", "Set time zone ‹Date & Time›", 4),
        ("mission control", "‹Desktop & Dock›", 4),
    ];
    assert_eq!(cases.len(), 28);
    let mut misses = Vec::new();
    for (typed, want, within) in cases {
        let rows = first_rows(&c, typed);
        eprintln!("{typed:>20} → {}", rows.join(" | "));
        // `‹Network›` alone: any row of that pane; otherwise the row itself (`Appearance` is the
        // pane or its page of the same name).
        let at = rows.iter().position(|r| if want.starts_with('‹') { r.ends_with(want) } else { r == want || r.starts_with(&format!("{want} ‹")) });
        match at {
            Some(i) if i < *within => {}
            _ => misses.push(format!("{typed:?}: wanted {want:?} within {within}, got {rows:?}")),
        }
    }
    assert!(misses.is_empty(), "{}", misses.join("\n"));
}

/// The re-check's clip words (#5): ordinary words people search their clips for, which no
/// application or command names. None may be named exactly by a pane, or by a page of more than one
/// word — the only System Settings matches that count as launch intent (`settingsPanes/sections.ts`'s
/// `panesLookLikeALaunch`) — so ↵ pastes the clip. The rows each one gets are printed: they are the
/// corpus `sections.test.ts` holds the rule to.
#[test]
fn the_clip_words_are_no_panes_name_on_this_mac() {
    if !english() {
        eprintln!("skipped: the corpus is English and this Mac is not");
        return;
    }
    let c = real();
    let index = matching::Index::new(&c);
    let words = ["address", "account", "server", "date", "name", "link", "login", "share", "user", "report", "video", "number"];
    let mut named = Vec::new();
    for word in words {
        let hits = matching::search(&c, &index, word, matching::Scope::All);
        let rows: Vec<String> = hits
            .iter()
            .map(|hit| {
                let pane = &c.panes[hit.pane];
                match hit.page {
                    None => format!("pane {:?} T{}", pane.name, hit.tier),
                    Some(j) => format!("page {:?} T{}", pane.pages[j].title, hit.tier),
                }
            })
            .collect();
        eprintln!("{word:>8} → {}", rows.join(" | "));
        for hit in &hits {
            let pane = &c.panes[hit.pane];
            let multi_word_page = hit.page.is_some_and(|j| matching::words(&pane.pages[j].title).len() > 1);
            if hit.tier == 0 && (hit.page.is_none() || multi_word_page) {
                named.push(format!("{word}: {rows:?}"));
            }
        }
    }
    assert!(named.is_empty(), "{named:#?}");
}
