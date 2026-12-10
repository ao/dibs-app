//! System Settings from the field, against trimmed copies of macOS 26.7.1's own files
//! (`fixtures/system-settings/26.7.1/`, made by `fixtures/system-settings/trim.py`).
//!
//! Every rule of design §2 and §8 that does not need a Mac: which bundles are panes, what they
//! are called, what is hidden and why, the pages and their labels, the ids and the URLs, and
//! what the switch turns off. `settings_panes_this_mac.rs` checks the same against the real
//! system volume.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use dibs_lib::settings_panes::catalogue::{Catalogue, Pane, Roots};
use dibs_lib::settings_panes::facts::Facts;
use dibs_lib::settings_panes::fake::FakeHost;
use dibs_lib::settings_panes::host::OpenTarget;
use dibs_lib::settings_panes::{matching, SettingsPanes, GONE, OFF};

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/system-settings/26.7.1")
}

fn roots_at(base: &Path) -> Roots {
    Roots {
        extensions: vec![base.join("Extensions"), base.join("SystemSettings.app/Contents/PlugIns")],
        sidebar: Some(base.join("SystemSettings.app/Contents/Resources")),
        pref_panes: vec![base.join("PreferencePanes")],
    }
}

/// A Mac like the one the fixtures came from: English, a battery, a trackpad and a mouse.
fn this_mac() -> FakeHost {
    FakeHost { facts: Facts { battery: Some(true), trackpad: Some(true), mouse: Some(true), cddvd: None, guest: Some(false) }, ..FakeHost::english() }
}

fn build(host: &FakeHost) -> Catalogue {
    Catalogue::build(&roots_at(&fixture()), host)
}

fn pane<'a>(catalogue: &'a Catalogue, bundle: &str) -> Option<&'a Pane> {
    catalogue.panes.iter().find(|p| p.bundle == bundle)
}

fn names(catalogue: &Catalogue) -> Vec<&str> {
    catalogue.panes.iter().map(|p| p.name.as_str()).collect()
}

/// A copy of the fixture to change, in a temp folder.
fn copy() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let to = dir.path().join("26.7.1");
    copy_dir(&fixture(), &to);
    (dir, to)
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn service(host: FakeHost, roots: Roots, on: bool) -> (Arc<SettingsPanes>, Arc<FakeHost>) {
    let host = Arc::new(host);
    let panes = SettingsPanes::new(host.clone(), roots, Arc::new(move || on));
    (panes, host)
}

fn search(catalogue: &Catalogue, query: &str) -> Vec<String> {
    let index = matching::Index::new(catalogue);
    matching::search(catalogue, &index, query, matching::Scope::All)
        .iter()
        .map(|hit| {
            let p = &catalogue.panes[hit.pane];
            match hit.page {
                None => p.name.clone(),
                Some(j) => format!("{} ‹{}›", p.pages[j].title, p.name),
            }
        })
        .collect()
}

// ── Which bundles are panes ──────────────────────────────────────────────────

#[test]
fn a_pane_is_found_by_its_extension_point_not_its_folder_name() {
    let c = build(&this_mac());
    // `Wi-Fi.appex` holds `com.apple.wifi-settings-extension`, whose plist says `WiFiSettings`.
    assert!(pane(&c, "com.apple.wifi-settings-extension").is_some());
    // A widget beside the panes declares another extension point.
    assert!(pane(&c, "com.apple.AccessibilitySettingsWidgetExtension").is_none(), "{:?}", names(&c));
    // And a pane's folder can be called anything.
    let (_dir, base) = copy();
    std::fs::rename(base.join("Extensions/DisplaysExt.appex"), base.join("Extensions/Anything.appex")).unwrap();
    let moved = Catalogue::build(&roots_at(&base), &this_mac());
    assert_eq!(pane(&moved, "com.apple.Displays-Settings.extension").map(|p| p.name.as_str()), Some("Displays"));
}

#[test]
fn an_extension_that_does_not_allow_the_url_scheme_is_never_offered() {
    let c = build(&this_mac());
    assert!(pane(&c, "com.apple.Home.PrivacySettingsExtension").is_none());
}

#[test]
fn an_appexlist_is_followed_into_the_cryptex() {
    let c = build(&this_mac());
    let passwords = pane(&c, "com.apple.Passwords-Settings.extension").expect("Passwords, through its .appexlist");
    // Named from a binary `InfoPlist.strings`, with `alt_name` as another name.
    assert_eq!(passwords.name, "Passwords");
    assert!(passwords.aliases.contains(&"AutoFill & Passwords".to_owned()));
}

#[test]
fn a_malformed_plist_is_left_out_and_nothing_else_is() {
    let c = build(&this_mac());
    assert!(pane(&c, "com.example.broken").is_none());
    assert!(c.panes.len() >= 15, "{:?}", names(&c));
}

// ── What they are called ─────────────────────────────────────────────────────

#[test]
fn a_pane_is_named_in_the_users_language_not_by_its_executable() {
    let c = build(&this_mac());
    let wifi = pane(&c, "com.apple.wifi-settings-extension").unwrap();
    assert_eq!(wifi.name, "Wi\u{2011}Fi", "the loctable's name, with its U+2011, not `WiFiSettings`");
    assert_eq!(pane(&c, "com.apple.settings.PrivacySecurity.extension").unwrap().name, "Privacy & Security");

    let german = FakeHost { preferred: vec!["de-DE".into(), "en".into()], ..this_mac() };
    let c = build(&german);
    assert_eq!(pane(&c, "com.apple.wifi-settings-extension").unwrap().name, "WLAN");
    let displays = pane(&c, "com.apple.Displays-Settings.extension").unwrap();
    assert!(displays.pages.iter().any(|p| p.title == "Night Shift-Optionen"), "{:?}", displays.pages);
    // System Settings' own name, without the soft hyphen German writes it with.
    assert_eq!(c.app_name, "Systemeinstellungen");
}

#[test]
fn the_battery_pane_is_energy_on_a_mac_without_a_battery() {
    let laptop = build(&this_mac());
    let battery = pane(&laptop, "com.apple.Battery-Settings.extension").unwrap();
    assert_eq!(battery.name, "Battery");
    assert_eq!(battery.icon_type.as_deref(), Some("com.apple.graphic-icon.battery"));
    assert!(battery.aliases.contains(&"Energy".to_owned()), "the other Mac's name still finds it");

    let desktop = build(&FakeHost { facts: Facts { battery: Some(false), ..this_mac().facts }, ..this_mac() });
    assert_eq!(pane(&desktop, "com.apple.Battery-Settings.extension").unwrap().name, "Energy");

    // Its plist's own name is `PowerPreferences`: with nothing to choose by, there is no name a
    // person would recognise, so no row.
    let unknown = build(&FakeHost { facts: Facts { battery: None, ..this_mac().facts }, ..this_mac() });
    assert!(pane(&unknown, "com.apple.Battery-Settings.extension").is_none());
}

#[test]
fn a_pane_with_no_name_a_person_would_recognise_is_not_offered() {
    let c = build(&this_mac());
    assert!(pane(&c, "com.apple.HeadphoneSettings").is_none(), "`HeadphoneSettingsExtension` is no name");
}

// ── What is hidden, and why ──────────────────────────────────────────────────

#[test]
fn a_pane_hidden_by_a_preference_stays_hidden() {
    let c = build(&this_mac());
    assert!(pane(&c, "com.apple.Game-Controller-Settings.extension").is_none(), "showGCPrefsPane unset");
    let on = FakeHost { preferences: vec![("com.apple.GameController".into(), "showGCPrefsPane".into(), true)], ..this_mac() };
    assert!(pane(&build(&on), "com.apple.Game-Controller-Settings.extension").is_some());
}

#[test]
fn a_pane_dibs_cannot_check_is_not_offered() {
    let c = build(&this_mac());
    assert!(pane(&c, "com.apple.Classroom-Settings.extension").is_none(), "decides by running code");
    assert!(pane(&c, "com.apple.CD-DVD-Settings.extension").is_none(), "no optical-drive reader yet");
    assert!(pane(&c, "com.apple.Trackpad-Settings.extension").is_some());
    assert!(pane(&c, "com.apple.Mouse-Settings.extension").is_some());

    let unknown = build(&FakeHost { facts: Facts::default(), ..this_mac() });
    assert!(pane(&unknown, "com.apple.Trackpad-Settings.extension").is_none(), "unknown is hidden, never shown");
    let none = build(&FakeHost { facts: Facts { trackpad: Some(false), mouse: Some(false), ..this_mac().facts }, ..this_mac() });
    assert!(pane(&none, "com.apple.Trackpad-Settings.extension").is_none());
    assert!(pane(&none, "com.apple.Mouse-Settings.extension").is_none());
}

#[test]
fn touch_id_is_hidden_for_the_guest_and_its_touch_id_page_where_that_cannot_be_told() {
    let c = build(&this_mac());
    let touch = pane(&c, "com.apple.Touch-ID-Settings.extension").unwrap();
    assert_eq!(touch.name, "Touch ID & Password");
    assert!(touch.aliases.contains(&"Login Password".to_owned()));
    assert!(!touch.pages.iter().any(|p| p.anchor == "TouchID"), "device.touchID is unknown: its hidden anchor stays hidden");
    assert!(touch.pages.iter().any(|p| p.anchor == "Password"));

    let guest = build(&FakeHost { facts: Facts { guest: Some(true), ..this_mac().facts }, ..this_mac() });
    assert!(pane(&guest, "com.apple.Touch-ID-Settings.extension").is_none());
    // A `hidden` representation whose predicate cannot be read hides too.
    let unknown = build(&FakeHost { facts: Facts { guest: None, ..this_mac().facts }, ..this_mac() });
    assert!(pane(&unknown, "com.apple.Touch-ID-Settings.extension").is_none());
}

#[test]
fn a_pane_an_administrator_disabled_is_not_offered() {
    let mdm = FakeHost { disabled: vec!["com.apple.Lock-Screen-Settings.extension".into(), "com.apple.preference.displays".into()], ..this_mac() };
    let c = build(&mdm);
    assert!(pane(&c, "com.apple.Lock-Screen-Settings.extension").is_none(), "by its id (DisabledSystemSettings)");
    assert!(pane(&c, "com.apple.Displays-Settings.extension").is_none(), "by its legacy id (DisabledPreferencePanes)");
    assert!(pane(&c, "com.apple.wifi-settings-extension").is_some());
}

// ── Where they sit ───────────────────────────────────────────────────────────

#[test]
fn general_children_name_general_as_their_parent() {
    let c = build(&this_mac());
    let login = pane(&c, "com.apple.LoginItems-Settings.extension").unwrap();
    assert_eq!(login.parent.as_deref(), Some("General"));
    assert!(login.aliases.contains(&"Login Items & Extensions".to_owned()), "alt_name, never url_alias's id");
    let general = c.panes.iter().position(|p| p.bundle == "com.apple.systempreferences.GeneralSettings").unwrap();
    let at = c.panes.iter().position(|p| p.bundle == login.bundle).unwrap();
    assert_eq!(c.panes[general].children, [at]);
    assert_eq!(at, general + 1, "a child comes straight after its host");
    assert_eq!(pane(&c, "com.apple.wifi-settings-extension").unwrap().parent, None);
}

#[test]
fn panes_keep_the_newest_sidebars_order() {
    let c = build(&this_mac());
    let at = |bundle: &str| c.panes.iter().position(|p| p.bundle == bundle).unwrap_or_else(|| panic!("{bundle} in {:?}", names(&c)));
    // `Sidebar124.plist`: Wi‑Fi, Network, Battery …, General, …, Displays, …, Lock Screen, Privacy.
    assert!(at("com.apple.wifi-settings-extension") < at("com.apple.Network-Settings.extension"));
    assert!(at("com.apple.Network-Settings.extension") < at("com.apple.Battery-Settings.extension"), "Battery is up with the radios on 26");
    assert!(at("com.apple.Battery-Settings.extension") < at("com.apple.systempreferences.GeneralSettings"));
    assert!(at("com.apple.Displays-Settings.extension") < at("com.apple.Lock-Screen-Settings.extension"));
    assert!(at("com.apple.Lock-Screen-Settings.extension") < at("com.apple.settings.PrivacySecurity.extension"));
    assert_eq!(c.panes.last().map(|p| p.bundle.as_str()), Some("com.example.Fixture.prefpane"), "third-party panes last");
}

// ── Pages ────────────────────────────────────────────────────────────────────

#[test]
fn a_privacy_page_takes_its_short_label_and_keeps_the_sentence_as_a_keyword() {
    let c = build(&this_mac());
    let privacy = pane(&c, "com.apple.settings.PrivacySecurity.extension").unwrap();
    let page = |anchor: &str| privacy.pages.iter().find(|p| p.anchor == anchor).unwrap_or_else(|| panic!("{anchor}"));
    // Declared: TCCServiceList.plist maps Privacy_AllFiles to ALL_FILES.
    assert_eq!(page("Privacy_AllFiles").title, "Full Disk Access");
    assert_eq!(page("Privacy_AllFiles").keywords[0], "Allow applications to access all user files");
    // Declared only: `APP_BUNDLES`, the anchor's own name, is no key; TCCServiceList.plist says
    // `APPLICATION_BUNDLES`.
    assert_eq!(page("Privacy_AppBundles").title, "App Management");
    // Derived: Privacy_ScreenCapture → SCREEN_CAPTURE, which nothing declares.
    assert_eq!(page("Privacy_ScreenCapture").title, "Screen Recording");
    assert_eq!(page("Privacy_ListenEvent").title, "Input Monitoring");
    // Neither resolves: the sentence stays, the safe fallback.
    assert_eq!(page("Privacy_SystemServices").title, "System services can access your location");
    assert_eq!(page("FileVault").title, "FileVault");
}

#[test]
fn a_page_that_repeats_its_panes_name_is_not_a_second_row_and_its_words_still_find_the_pane() {
    let c = build(&this_mac());
    let wifi = pane(&c, "com.apple.wifi-settings-extension").unwrap();
    assert!(!wifi.pages.iter().any(|p| p.title == "Wi\u{2011}Fi"), "{:?}", wifi.pages);
    assert!(wifi.pages.iter().any(|p| p.title == "Ask to join networks"));
    // The "Wi‑Fi" page's own words — `802.11`, `wireless` — find the pane's row.
    assert!(wifi.keywords.iter().any(|k| k == "802.11"), "{:?}", wifi.keywords);
    assert_eq!(search(&c, "802.11").first().map(String::as_str), Some("Wi\u{2011}Fi"));
}

#[test]
fn a_missing_search_terms_file_leaves_the_pane_findable_by_name() {
    let (_dir, base) = copy();
    for lang in ["en", "de"] {
        std::fs::remove_file(base.join(format!("Extensions/DisplaysExt.appex/Contents/Resources/{lang}.lproj/DisplaysSearchGroups.searchTerms"))).unwrap();
    }
    let c = Catalogue::build(&roots_at(&base), &this_mac());
    let displays = pane(&c, "com.apple.Displays-Settings.extension").unwrap();
    assert!(displays.pages.is_empty());
    assert_eq!(search(&c, "display").first().map(String::as_str), Some("Displays"));
}

#[test]
fn a_hostile_search_terms_file_is_bounded() {
    let (_dir, base) = copy();
    let terms = base.join("Extensions/DisplaysExt.appex/Contents/Resources/en.lproj/DisplaysSearchGroups.searchTerms");
    // Over a megabyte: not read at all.
    let mut big = String::from("<?xml version=\"1.0\"?><plist><dict><key>a</key><dict><key>localizableStrings</key><array>");
    while big.len() < 1_100_000 {
        big.push_str("<dict><key>title</key><string>Padding page</string><key>index</key><string>padding</string></dict>");
    }
    big.push_str("</array></dict></dict></plist>");
    std::fs::write(&terms, &big).unwrap();
    let c = Catalogue::build(&roots_at(&base), &this_mac());
    assert!(pane(&c, "com.apple.Displays-Settings.extension").unwrap().pages.is_empty());

    // Under a megabyte but 4,100 rows, each with a paragraph for a keyword: capped.
    let paragraph = "x".repeat(65);
    let mut many = String::from("<?xml version=\"1.0\"?><plist><dict><key>a</key><dict><key>localizableStrings</key><array>");
    for n in 0..4_100 {
        many.push_str(&format!("<dict><key>title</key><string>Page {n}</string><key>index</key><string>{paragraph}, short</string></dict>"));
    }
    many.push_str("</array></dict></dict></plist>");
    assert!(many.len() < 1024 * 1024, "{} bytes", many.len());
    std::fs::write(&terms, &many).unwrap();
    let c = Catalogue::build(&roots_at(&base), &this_mac());
    let displays = pane(&c, "com.apple.Displays-Settings.extension").unwrap();
    assert_eq!(displays.pages.len(), dibs_lib::settings_panes::terms::MAX_PAGES);
    assert!(displays.pages.iter().all(|p| p.keywords == ["short"]), "a paragraph is not a keyword");
}

// ── Third-party panes ────────────────────────────────────────────────────────

#[test]
fn a_third_party_pane_is_opened_as_a_file_and_never_by_url() {
    let (panes, host) = service(this_mac(), roots_at(&fixture()), true);
    panes.refresh_now();
    let reply = panes.search("fixture", false, None);
    let row = reply.rows.first().expect("the .prefPane, by its NSPrefPaneIconLabel");
    assert_eq!(row.title, "Fixture Pane");
    assert!(!row.copyable);
    assert!(row.id.starts_with("syspane:file:"));
    panes.open(&row.id).unwrap();
    assert_eq!(host.opened(), [OpenTarget::PrefPane(fixture().join("PreferencePanes/Fixture.prefPane"))]);
    assert!(panes.link(&row.id).is_err(), "no link for a pane from a folder the user can write");
}

// ── Ids, URLs and refusals ───────────────────────────────────────────────────

#[test]
fn an_anchor_with_a_space_is_percent_encoded_into_the_url() {
    let (panes, host) = service(this_mac(), roots_at(&fixture()), true);
    panes.refresh_now();
    let row = panes.search("vpn on demand", false, None).rows.into_iter().next().expect("a row");
    panes.open(&row.id).unwrap();
    assert_eq!(
        host.opened(),
        [OpenTarget::Url("x-apple.systempreferences:com.apple.Network-Settings.extension?VPN%20on%20Demand".into())]
    );
    assert_eq!(panes.link(&row.id).unwrap(), "x-apple.systempreferences:com.apple.Network-Settings.extension?VPN%20on%20Demand");
}

#[test]
fn a_page_opens_at_its_anchor_and_option_return_opens_its_pane() {
    let (panes, host) = service(this_mac(), roots_at(&fixture()), true);
    panes.refresh_now();
    let row = panes.search("night shift", false, None).rows.into_iter().next().unwrap();
    assert_eq!(row.title, "Night Shift options");
    assert_eq!(row.parent, "Displays");
    panes.open(&row.id).unwrap();
    panes.open_pane_of(&row.id).unwrap();
    assert_eq!(
        host.opened(),
        [
            OpenTarget::Url("x-apple.systempreferences:com.apple.Displays-Settings.extension?nightShiftSection".into()),
            OpenTarget::Url("x-apple.systempreferences:com.apple.Displays-Settings.extension".into()),
        ]
    );
}

#[test]
fn an_unknown_id_opens_nothing() {
    let (panes, host) = service(this_mac(), roots_at(&fixture()), true);
    panes.refresh_now();
    for id in ["syspane:com.apple.Nothing-Here.extension", "syspane:com.apple.Displays-Settings.extension#gone/gone"] {
        assert_eq!(panes.open(id).unwrap_err(), GONE);
        assert_eq!(panes.link(id).unwrap_err(), GONE);
    }
    assert!(host.opened().is_empty());
}

#[test]
fn an_id_shaped_like_a_url_is_refused() {
    let (panes, host) = service(this_mac(), roots_at(&fixture()), true);
    panes.refresh_now();
    for id in [
        "x-apple.systempreferences:com.apple.Displays-Settings.extension",
        "syspane:x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles",
        "https://example.com",
        "/System/Applications/Calculator.app",
    ] {
        assert_eq!(panes.open(id).unwrap_err(), GONE, "{id}");
    }
    assert!(host.opened().is_empty());
}

#[test]
fn ids_survive_a_rebuild() {
    let a = build(&this_mac());
    let b = build(&this_mac());
    let ids = |c: &Catalogue| c.panes.iter().flat_map(|p| std::iter::once(p.id.clone()).chain(p.pages.iter().map(|g| g.id.clone()))).collect::<Vec<_>>();
    assert_eq!(ids(&a), ids(&b));
}

// ── The switch ───────────────────────────────────────────────────────────────

#[test]
fn nothing_is_read_while_the_switch_is_off() {
    let (panes, host) = service(this_mac(), roots_at(&fixture()), false);
    assert!(!panes.warm());
    let status = panes.status();
    assert!(!status.enabled && !status.ready);
    assert!(panes.search("display", false, None).rows.is_empty());
    assert!(panes.search("", true, None).rows.is_empty());
    assert_eq!(panes.open("syspane:com.apple.Displays-Settings.extension").unwrap_err(), OFF);
    assert_eq!(panes.link("syspane:com.apple.Displays-Settings.extension").unwrap_err(), OFF);
    assert!(panes.icon_source("syspane:com.apple.Displays-Settings.extension").is_err());
    assert_eq!(panes.builds(), 0, "no catalogue was read");
    assert_eq!(host.asked(), 0, "and nothing was asked of the Mac");
}

#[test]
fn a_catalogue_built_before_the_switch_went_off_is_not_offered() {
    let on = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let flag = on.clone();
    let host = Arc::new(this_mac());
    let panes = SettingsPanes::new(host.clone(), roots_at(&fixture()), Arc::new(move || flag.load(std::sync::atomic::Ordering::SeqCst)));
    panes.refresh_now();
    assert!(!panes.search("display", false, None).rows.is_empty());
    on.store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(panes.search("display", false, None).rows.is_empty());
    assert_eq!(panes.open("syspane:com.apple.Displays-Settings.extension").unwrap_err(), OFF);
    assert!(host.opened().is_empty());
}

#[test]
fn a_panel_open_rebuilds_only_when_what_it_was_built_against_changed() {
    let host = Arc::new(this_mac());
    let clock = Arc::new(std::sync::Mutex::new(std::time::Instant::now()));
    let now = clock.clone();
    let panes = SettingsPanes::with_clock(host, roots_at(&fixture()), Arc::new(|| true), Arc::new(move || *now.lock().unwrap()));
    panes.refresh_now();
    assert_eq!(panes.builds(), 1);
    panes.refresh_now();
    assert_eq!(panes.builds(), 1, "nothing changed: the same snapshot");
    // Before STALE_AFTER a panel open starts nothing.
    assert!(!panes.warm());
    *clock.lock().unwrap() += dibs_lib::settings_panes::STALE_AFTER;
    assert!(panes.warm(), "after it, a panel open checks again — on a thread of its own");
}

#[test]
fn search_before_the_first_build_says_it_is_not_ready_and_starts_one() {
    let (panes, _host) = service(this_mac(), roots_at(&fixture()), true);
    let reply = panes.search("display", false, None);
    assert!(!reply.ready && reply.rows.is_empty());
    assert!(!panes.warm(), "a build is already running, so a second does not start");
}

// ── Rows ─────────────────────────────────────────────────────────────────────

#[test]
fn a_row_names_its_parent_and_whether_it_has_pages() {
    let (panes, _) = service(this_mac(), roots_at(&fixture()), true);
    panes.refresh_now();
    let rows = panes.search("display", false, None).rows;
    let displays = &rows[0];
    assert_eq!((displays.title.as_str(), displays.parent.as_str()), ("Displays", "System Settings"));
    assert!(displays.is_pane && displays.has_pages && displays.copyable && displays.tier == 0);
    let login = panes.search("login items", false, None).rows.into_iter().next().unwrap();
    assert_eq!((login.title.as_str(), login.parent.as_str()), ("Login Items", "General"));
    let monitor = panes.search("monitor", false, None).rows.into_iter().next().unwrap();
    assert_eq!(monitor.title, "Display Settings");
    assert_eq!(monitor.matched.as_deref(), Some("monitors"), "matched on a keyword, and says which");
}

#[test]
fn settings_scope_lists_every_pane_in_order_and_an_arrow_lists_a_panes_pages() {
    let (panes, _) = service(this_mac(), roots_at(&fixture()), true);
    panes.refresh_now();
    let all = panes.search("", true, None).rows;
    assert!(all.iter().all(|r| r.is_pane));
    assert_eq!(all.first().map(|r| r.title.as_str()), Some("Wi\u{2011}Fi"));
    let displays = all.iter().find(|r| r.title == "Displays").unwrap();
    let inside = panes.search("", true, Some(&displays.id)).rows;
    assert_eq!(inside[0].id, displays.id, "the pane itself first, for its root");
    let titles: Vec<&str> = inside[1..].iter().map(|r| r.title.as_str()).collect();
    assert_eq!(titles, ["Display Brightness", "Display Options", "Display Settings", "Night Shift options", "Screen Resolution", "True Tone"]);
    let narrowed = panes.search("tone", true, Some(&displays.id)).rows;
    assert_eq!(narrowed.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(), ["True Tone"]);
    // General's → lists its panes.
    let general = all.iter().find(|r| r.title == "General").unwrap();
    assert!(general.has_pages);
    let children: Vec<String> = panes.search("", true, Some(&general.id)).rows.into_iter().map(|r| r.title).collect();
    assert_eq!(children, ["General", "Login Items"]);
}

// ── Matching (design §3), as ALWAYS and NEVER ────────────────────────────────

#[test]
fn always_wifi_and_wi_fi_and_the_u2011_spelling_are_one_word() {
    let c = build(&this_mac());
    for typed in ["wifi", "wi-fi", "Wi\u{2011}Fi", "WIFI", "wi‐fi"] {
        assert_eq!(search(&c, typed).first().map(String::as_str), Some("Wi\u{2011}Fi"), "{typed:?}");
    }
}

#[test]
fn always_automation_puts_privacy_automation_above_every_auto_row() {
    let c = build(&this_mac());
    let rows = search(&c, "automation");
    assert_eq!(rows.first().map(String::as_str), Some("Automation ‹Privacy & Security›"), "{rows:?}");
    assert!(!rows.iter().any(|r| r.starts_with("Auto ")), "`auto` is not enough of `automation`: {rows:?}");
}

#[test]
fn always_the_owners_words_lead_with_their_pages() {
    let c = build(&this_mac());
    for (typed, first) in [
        ("display", "Displays"),
        ("display settings", "Display Settings ‹Displays›"),
        ("monitor", "Display Settings ‹Displays›"),
        ("resolution", "Screen Resolution ‹Displays›"),
        ("full disk", "Full Disk Access ‹Privacy & Security›"),
        ("screen recording", "Screen Recording ‹Privacy & Security›"),
        ("input monitoring", "Input Monitoring ‹Privacy & Security›"),
        ("night shift", "Night Shift options ‹Displays›"),
        ("login items", "Login Items"),
        ("lock screen", "Lock Screen"),
        ("battery", "Battery"),
        ("energy", "Battery"),
    ] {
        let rows = search(&c, typed);
        assert_eq!(rows.first().map(String::as_str), Some(first), "{typed:?} → {rows:?}");
    }
}

#[test]
fn never_one_letter_in_all() {
    let c = build(&this_mac());
    for typed in ["d", "w", " ", "", "-"] {
        assert!(search(&c, typed).is_empty(), "{typed:?}");
    }
    assert!(!search(&c, "di").is_empty());
}

#[test]
fn never_more_than_two_rows_from_one_pane_or_five_in_all() {
    let c = build(&this_mac());
    for typed in ["display", "di", "screen", "auto", "privacy", "allow"] {
        let index = matching::Index::new(&c);
        let hits = matching::search(&c, &index, typed, matching::Scope::All);
        assert!(hits.len() <= matching::ALL_ROWS, "{typed:?}");
        for hit in &hits {
            assert!(hits.iter().filter(|h| h.pane == hit.pane).count() <= matching::PER_PANE, "{typed:?}: {hits:?}");
        }
    }
    // `@settings` has neither cap.
    let index = matching::Index::new(&c);
    let scoped = matching::search(&c, &index, "display", matching::Scope::Scoped);
    assert!(scoped.iter().filter(|h| c.panes[h.pane].bundle == "com.apple.Displays-Settings.extension").count() > 2);
}

#[test]
fn never_a_subsequence() {
    let c = build(&this_mac());
    assert!(search(&c, "dsply").is_empty(), "letters in order are not a match");
    assert!(search(&c, "isplay").is_empty(), "the middle of a word is not a match");
}

// ── The main thread ──────────────────────────────────────────────────────────

/// A synchronous Tauri command runs on the main thread (`tests/architecture.rs`), and these read
/// a catalogue, open System Settings and rasterise icons: every one is `async` — the attribute's
/// own `(async)`, or an `async fn`. Read from the source, so an edit back fails here.
#[test]
fn every_system_settings_command_runs_off_the_main_thread() {
    let source = std::fs::read_to_string("src/settings_panes/commands.rs").unwrap();
    let mut seen = 0;
    for (at, _) in source.match_indices("#[tauri::command") {
        let rest = &source[at..];
        let attribute = rest.lines().next().unwrap();
        let def = &rest[rest.find("pub ").unwrap()..];
        let def = &def[..def.find('(').unwrap()];
        assert!(attribute == "#[tauri::command(async)]" || def.starts_with("pub async fn"), "`{def}` runs on the main thread");
        seen += 1;
    }
    assert_eq!(seen, 5, "the five commands lib.rs registers");
}

// ── The re-check's findings (fx-ss2) ─────────────────────────────────────────

/// A `.prefPane` in a folder the user can write, written as Info.plist XML.
fn write_pref_pane(base: &Path, folder: &str, bundle: &str, label: &str) -> PathBuf {
    let pane = base.join("PreferencePanes").join(folder);
    std::fs::create_dir_all(pane.join("Contents")).unwrap();
    std::fs::write(
        pane.join("Contents/Info.plist"),
        format!(
            "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>{bundle}</string>\
             <key>NSPrefPaneIconLabel</key><string>{label}</string></dict></plist>"
        ),
    )
    .unwrap();
    pane
}

/// A third-party pane may not stand in for a system one by claiming its old id (re-check #16):
/// `com.apple.preference.displays` is Displays' `legacyBundleIdentifier`.
#[test]
fn a_third_party_pane_claiming_a_system_panes_legacy_id_is_not_offered() {
    let (_dir, base) = copy();
    write_pref_pane(&base, "Fake.prefPane", "com.apple.preference.displays", "Displays");
    let c = Catalogue::build(&roots_at(&base), &this_mac());
    let displays: Vec<&Pane> = c.panes.iter().filter(|p| p.name == "Displays").collect();
    assert_eq!(displays.len(), 1, "{:?}", names(&c));
    assert!(!displays[0].third_party);
}

/// And one that is not a system pane says what it is where a system pane says "System Settings".
#[test]
fn a_third_party_pane_says_it_is_one() {
    let (panes, _) = service(this_mac(), roots_at(&fixture()), true);
    panes.refresh_now();
    let row = panes.search("fixture", false, None).rows.into_iter().next().unwrap();
    assert_eq!(row.parent, "Third-party pane");
}

/// `O_NOFOLLOW` guards only a path's last component: a `.prefPane` whose `Contents` is a link to
/// elsewhere is not read (re-check #17).
#[cfg(unix)]
#[test]
fn a_pane_whose_contents_is_a_link_is_not_read() {
    let (dir, base) = copy();
    let elsewhere = dir.path().join("elsewhere/Contents");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(
        elsewhere.join("Info.plist"),
        "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>com.example.linked</string>\
         <key>NSPrefPaneIconLabel</key><string>Linked Pane</string></dict></plist>",
    )
    .unwrap();
    let linked = base.join("PreferencePanes/Linked.prefPane");
    std::fs::create_dir_all(&linked).unwrap();
    std::os::unix::fs::symlink(&elsewhere, linked.join("Contents")).unwrap();
    // And a system pane the same way.
    let displays = base.join("Extensions/DisplaysExt.appex");
    let moved = dir.path().join("elsewhere/DisplaysContents");
    std::fs::rename(displays.join("Contents"), &moved).unwrap();
    std::os::unix::fs::symlink(&moved, displays.join("Contents")).unwrap();

    let c = Catalogue::build(&roots_at(&base), &this_mac());
    assert!(!c.panes.iter().any(|p| p.name == "Linked Pane"), "{:?}", names(&c));
    assert!(pane(&c, "com.apple.Displays-Settings.extension").is_none(), "{:?}", names(&c));
}

/// A host whose every answer panics: a build that dies on its thread.
struct PanickingHost;

impl dibs_lib::settings_panes::host::SettingsHost for PanickingHost {
    fn localization(&self, _: &[String]) -> Option<String> {
        panic!("a host that panics")
    }
    fn languages(&self) -> Vec<String> {
        panic!("a host that panics")
    }
    fn facts(&self) -> Facts {
        panic!("a host that panics")
    }
    fn preference(&self, _: &str, _: &str) -> Option<bool> {
        panic!("a host that panics")
    }
    fn disabled(&self) -> Vec<String> {
        panic!("a host that panics")
    }
    fn signed_in(&self) -> Option<bool> {
        panic!("a host that panics")
    }
    fn open(&self, _: &OpenTarget) -> Result<(), String> {
        panic!("a host that panics")
    }
    fn type_icon_png(&self, _: &str, _: u32) -> Option<Vec<u8>> {
        panic!("a host that panics")
    }
    fn os_build(&self) -> Option<String> {
        panic!("a host that panics")
    }
}

/// A build that panics on its thread leaves no `building` behind, so the next panel open can try
/// again rather than wait for a build that will never finish (re-check #17).
#[test]
fn a_build_that_panics_does_not_leave_the_service_building_for_good() {
    let panes = SettingsPanes::new(Arc::new(PanickingHost), roots_at(&fixture()), Arc::new(|| true));
    assert!(panes.warm(), "the first build starts");
    // The thread panics at once; ask a bounded number of times whether it is still building.
    let mut settled = false;
    // A deadline, not a count of yields: under the whole suite's load (the container release gate,
    // 2026-12-07) a count ran out in milliseconds, before the thread or task it waits for was scheduled.
    let give_up_at = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < give_up_at {
        if !panes.is_building() {
            settled = true;
            break;
        }
        std::thread::yield_now();
        std::thread::sleep(std::time::Duration::from_micros(100));
    }
    assert!(settled, "the panicked build left `building` set");
    assert!(panes.warm(), "and a panel open can start another");
}
