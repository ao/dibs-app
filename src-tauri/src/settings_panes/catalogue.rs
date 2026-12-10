//! The panes of System Settings on this Mac, read from the files macOS ships them in.
//!
//! Pure filesystem reads and plist parsing, so every rule here runs on fixtures
//! (`tests/fixtures/system-settings/`); the few facts only a Mac can answer — which language, is
//! there a trackpad, what did an administrator disable — come from [`SettingsHost`].
//!
//! ## What is read, and the rule each read serves (design §2)
//!
//! | Read | For |
//! |---|---|
//! | every `*.appex/Contents/Info.plist` under the extension roots, and the `*.appexlist`s that point elsewhere (Passwords, in the App cryptex) | **membership**: a pane is an `Info.plist` whose `EXExtensionPointIdentifier` is [`POINT`] and whose `allowsXAppleSystemPreferencesURLScheme` is true — never a list of ids |
//! | `Resources/InfoPlist.loctable` or `<lang>.lproj/InfoPlist.strings` | the pane's **name**, in the user's language (`CFBundleDisplayName` in the plist itself is often `WiFiSettings`) |
//! | `representations` and `Resources/Localizable.loctable` | the name a pane takes on this Mac (Battery or Energy), its sidebar icon, and whether it is shown at all ([`super::facts`]) |
//! | `<lang>.lproj/<searchTermsFileName>.searchTerms` | its **pages** and the words that find them ([`super::terms`]) |
//! | `Resources/TCCServiceList.plist` | a Privacy page's short label ("Full Disk Access") — the pane's own map from anchor to label |
//! | `GeneralSettings.appex`'s `hosted_bundles` | which panes are General's (Login Items, Storage…) |
//! | `System Settings.app/Contents/Resources/Sidebar*.plist` | **order** only, never membership |
//! | `/Library/PreferencePanes`, `~/Library/PreferencePanes` | third-party `.prefPane`s, opened as files |
//!
//! Every read is bounded ([`super::read`]); nothing here writes, and nothing is read outside the
//! roots it is given.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::facts::{self, Facts};
use super::host::SettingsHost;
use super::ids;
use super::read;
use super::terms::{self, Page};

/// The extension point every System Settings pane declares.
pub const POINT: &str = "com.apple.Settings.extension.ui";

/// The largest `Info.plist` read. The largest on macOS 26.7.1 is under 64 KB.
const MAX_INFO_BYTES: u64 = 512 * 1024;
/// The largest `.loctable` or `.strings` read: Privacy & Security's `Localizable.loctable`, the
/// largest that is ever needed, is 2.2 MB.
const MAX_TABLE_BYTES: u64 = 8 * 1024 * 1024;
/// How many entries of one root are looked at — far more than the 250 macOS ships.
const MAX_ENTRIES_PER_ROOT: usize = 4_000;
/// How many third-party panes are offered.
const MAX_THIRD_PARTY: usize = 200;
/// The longest name a pane may have.
const MAX_NAME_CHARS: usize = 64;

/// Where to look. [`Roots::system`] is the Mac's; a test points them at fixtures.
#[derive(Debug, Clone)]
pub struct Roots {
    /// Walked one level deep for `*.appex` and `*.appexlist`.
    pub extensions: Vec<PathBuf>,
    /// The folder holding `Sidebar.plist` (and its numbered siblings).
    pub sidebar: Option<PathBuf>,
    /// Folders of third-party `*.prefPane`s.
    pub pref_panes: Vec<PathBuf>,
}

impl Roots {
    /// The two extension roots design §2.1 measured, System Settings' own resources, and the two
    /// `PreferencePanes` folders.
    pub fn system() -> Self {
        let settings = PathBuf::from("/System/Applications/System Settings.app/Contents");
        let mut pref_panes = vec![PathBuf::from("/Library/PreferencePanes")];
        if let Some(home) = std::env::var_os("HOME") {
            pref_panes.push(PathBuf::from(home).join("Library/PreferencePanes"));
        }
        Self {
            extensions: vec![PathBuf::from("/System/Library/ExtensionKit/Extensions"), settings.join("PlugIns")],
            sidebar: Some(settings.join("Resources")),
            pref_panes,
        }
    }
}

/// One pane, as Dibs offers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pane {
    /// The opaque id the webview holds ([`ids`]).
    pub id: String,
    /// `CFBundleIdentifier` — what the URL names.
    pub bundle: String,
    /// Its name, in the user's language.
    pub name: String,
    /// Other names that find it: the names it takes on other Macs, `alt_name`.
    pub aliases: Vec<String>,
    /// Words that find the pane itself: those of a page that only repeated its name (Appearance's
    /// "Appearance" page is found by `dark mode`), merged into the pane's own row.
    pub keywords: Vec<String>,
    /// The pane it lives inside in System Settings' sidebar, when that is not the sidebar itself:
    /// General, for Login Items, Storage, Date & Time….
    pub parent: Option<String>,
    /// The bundle on disk — the `.appex` or `.prefPane` — for its icon.
    pub path: PathBuf,
    /// The sidebar icon's declared type, when a representation names one (Battery's).
    pub icon_type: Option<String>,
    /// A `.prefPane` from a `PreferencePanes` folder: opened as a file, never by URL.
    pub third_party: bool,
    /// Its pages, without one that only repeats the pane's own name.
    pub pages: Vec<PageEntry>,
    /// The panes it hosts (General's), by index into [`Catalogue::panes`], in the order it lists them.
    pub children: Vec<usize>,
}

/// One page of a pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageEntry {
    pub id: String,
    pub anchor: String,
    pub title: String,
    pub keywords: Vec<String>,
}

/// What an id names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Pane(usize),
    Page(usize, usize),
}

/// What a build read, for the bounded-count tests (`settings_panes_this_mac`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BuildStats {
    /// Files opened and read.
    pub files: usize,
    /// Their bytes.
    pub bytes: usize,
    /// `Info.plist`s that declared [`POINT`] and the URL scheme.
    pub candidates: usize,
}

/// Every pane offered on this Mac, in System Settings' own sidebar order.
#[derive(Debug, Clone, Default)]
pub struct Catalogue {
    pub panes: Vec<Pane>,
    /// System Settings' own name in the user's language — a top-level pane's second line.
    pub app_name: String,
    by_id: HashMap<String, Target>,
    pub stats: BuildStats,
}

impl Catalogue {
    pub fn get(&self, id: &str) -> Option<Target> {
        self.by_id.get(id).copied()
    }

    pub fn pane(&self, index: usize) -> Option<&Pane> {
        self.panes.get(index)
    }

    /// The pane an id names, or the pane of the page it names.
    pub fn pane_of(&self, id: &str) -> Option<&Pane> {
        match self.get(id)? {
            Target::Pane(i) | Target::Page(i, _) => self.panes.get(i),
        }
    }

    /// Build the catalogue. Never fails: what cannot be read is left out, and an unreadable root
    /// is an empty one.
    pub fn build(roots: &Roots, host: &dyn SettingsHost) -> Self {
        let mut reader = Reader { stats: BuildStats::default(), host, chosen: HashMap::new() };
        let facts = host.facts();
        let disabled: HashSet<String> = host.disabled().into_iter().collect();

        let mut found: Vec<Found> = Vec::new();
        let mut seen = HashSet::new();
        // Every id a system pane answers to — its own and its old ones, hidden panes' too — which no
        // third-party pane may claim (re-check #16: `com.apple.preference.security` from
        // `~/Library/PreferencePanes` stood in for Privacy & Security).
        let mut claimed = HashSet::new();
        for appex in extension_bundles(roots, &mut reader) {
            if let Some(f) = reader.extension(&appex, &facts) {
                claimed.insert(f.bundle.clone());
                claimed.extend(f.legacy.iter().cloned());
                // First one wins: a second copy of a pane (Spotlight.app embeds one) is the same pane.
                if seen.insert(f.bundle.clone()) {
                    found.push(f);
                }
            }
        }
        let hidden_by_admin = |f: &Found| disabled.contains(&f.bundle) || f.legacy.iter().any(|l| disabled.contains(l));
        found.retain(|f| !f.hidden && !hidden_by_admin(f));

        // General's children: `hosted_bundles` names them, and they name General as their parent.
        let mut hosted: HashMap<String, (String, usize)> = HashMap::new();
        for host_pane in found.iter().filter(|f| !f.hosted.is_empty()) {
            for (n, child) in host_pane.hosted.iter().enumerate() {
                hosted.entry(child.clone()).or_insert((host_pane.bundle.clone(), n));
            }
        }
        let names: HashMap<String, String> = found.iter().map(|f| (f.bundle.clone(), f.name.clone())).collect();
        for f in &mut found {
            if let Some((host_id, _)) = hosted.get(&f.bundle) {
                f.parent = names.get(host_id).cloned();
            }
        }

        // Order: the sidebar's, then each host's children after it in the order it lists them,
        // then whatever neither names, by name.
        let sidebar = roots.sidebar.as_deref().map(|dir| sidebar_order(dir, &mut reader)).unwrap_or_default();
        let rank = |f: &Found| -> (usize, usize, String) {
            if let Some((host_id, n)) = hosted.get(&f.bundle) {
                if let Some(at) = sidebar.get(host_id) {
                    return (*at, n + 1, String::new());
                }
            }
            match sidebar.get(&f.bundle) {
                Some(at) => (*at, 0, String::new()),
                None => (usize::MAX, 0, crate::store::normalize::fold(&f.name, crate::store::normalize::Accents::Fold)),
            }
        };
        found.sort_by_key(rank);

        let mut third = third_party_panes(roots, &mut reader, &claimed);
        third.sort_by(|a, b| a.name.cmp(&b.name));
        found.extend(third);

        let mut panes: Vec<Pane> = found.into_iter().map(Found::into_pane).collect();
        let at: HashMap<String, usize> = panes.iter().enumerate().map(|(i, p)| (p.bundle.clone(), i)).collect();
        for pane in &mut panes {
            let mut kids: Vec<(usize, usize)> = hosted
                .iter()
                .filter(|(_, (host_id, _))| *host_id == pane.bundle)
                .filter_map(|(child, (_, n))| at.get(child).map(|&c| (*n, c)))
                .collect();
            kids.sort();
            pane.children = kids.into_iter().map(|(_, c)| c).collect();
        }

        let mut by_id = HashMap::new();
        for (i, pane) in panes.iter().enumerate() {
            by_id.insert(pane.id.clone(), Target::Pane(i));
            for (j, page) in pane.pages.iter().enumerate() {
                by_id.entry(page.id.clone()).or_insert(Target::Page(i, j));
            }
        }
        let app_name = roots
            .sidebar
            .as_deref()
            .and_then(|dir| {
                let table = reader.plist(&dir.join("InfoPlist.loctable"), MAX_TABLE_BYTES);
                let langs = reader.language(dir, table.as_ref().and_then(plist::Value::as_dictionary), "en");
                Tables::from_loctable(table.as_ref(), &langs, "CFBundleDisplayName")
                    .or_else(|| Tables::from_loctable(table.as_ref(), &langs, "CFBundleName"))
                    .map(|n| clean(&n))
            })
            .filter(|n| looks_human(n))
            .unwrap_or_else(|| "System Settings".to_owned());
        Catalogue { panes, app_name, by_id, stats: reader.stats }
    }
}

/// A pane while it is being read.
struct Found {
    bundle: String,
    name: String,
    aliases: Vec<String>,
    parent: Option<String>,
    path: PathBuf,
    icon_type: Option<String>,
    third_party: bool,
    hidden: bool,
    hosted: Vec<String>,
    legacy: Vec<String>,
    pages: Vec<Page>,
}

impl Found {
    fn into_pane(self) -> Pane {
        let id = if self.third_party { ids::file_pane_id(&self.bundle) } else { ids::pane_id(&self.bundle) };
        let own = super::matching::folded_key(&self.name);
        let mut keywords: Vec<String> = Vec::new();
        let mut at: HashMap<String, usize> = HashMap::new();
        let mut pages: Vec<PageEntry> = Vec::new();
        for page in self.pages {
            let key = super::matching::folded_key(&page.title);
            if key.is_empty() {
                continue;
            }
            // One row per (pane, folded title) — design §3. A page that repeats the pane's own
            // name is the pane's row, and one that repeats another page is that page's: its words
            // still find the row it is merged into.
            if key == own {
                merge(&mut keywords, page.keywords);
                continue;
            }
            if let Some(&i) = at.get(&key) {
                merge(&mut pages[i].keywords, page.keywords);
                continue;
            }
            at.insert(key.clone(), pages.len());
            pages.push(PageEntry {
                id: ids::page_id(&self.bundle, &page.anchor, &key),
                anchor: page.anchor,
                title: page.title,
                keywords: page.keywords,
            });
        }
        Pane {
            id,
            bundle: self.bundle,
            name: self.name,
            aliases: self.aliases,
            keywords,
            parent: self.parent,
            path: self.path,
            icon_type: self.icon_type,
            third_party: self.third_party,
            pages: if self.third_party { Vec::new() } else { pages },
            children: Vec::new(),
        }
    }
}

/// `more`, added to `into` without repeats, within a page's phrase bound.
fn merge(into: &mut Vec<String>, more: Vec<String>) {
    for phrase in more {
        if into.len() >= terms::MAX_PHRASES {
            return;
        }
        if !into.iter().any(|p| p.eq_ignore_ascii_case(&phrase)) {
            into.push(phrase);
        }
    }
}

struct Reader<'a> {
    stats: BuildStats,
    host: &'a dyn SettingsHost,
    /// The language chosen for each set of available localizations: most panes have the same 42.
    chosen: HashMap<Vec<String>, Option<String>>,
}

impl Reader<'_> {
    fn bytes(&mut self, path: &Path, max: u64) -> Option<Vec<u8>> {
        let bytes = read::bounded(path, max)?;
        self.stats.files += 1;
        self.stats.bytes += bytes.len();
        Some(bytes)
    }

    fn plist(&mut self, path: &Path, max: u64) -> Option<plist::Value> {
        let bytes = self.bytes(path, max)?;
        read::plist_bounded(&bytes, read::MAX_EVENTS)
    }

    /// The localization to read `resources` in: the user's, as macOS chooses it from what the
    /// bundle has — the `.lproj` folders and a loctable's languages.
    fn language(&mut self, resources: &Path, loctable: Option<&plist::Dictionary>, development: &str) -> Vec<String> {
        let mut available: BTreeSet<String> = loctable.map(|t| t.keys().cloned().collect()).unwrap_or_default();
        // Never through a link (`Tables::under`): a `Resources` that is one lists nothing.
        let entries = if real_dir(resources) { std::fs::read_dir(resources).ok() } else { None };
        if let Some(entries) = entries {
            for entry in entries.flatten().take(MAX_ENTRIES_PER_ROOT) {
                let name = entry.file_name();
                if let Some(lang) = name.to_str().and_then(|n| n.strip_suffix(".lproj")) {
                    available.insert(lang.to_owned());
                }
            }
        }
        available.remove("LocProvenance");
        let available: Vec<String> = available.into_iter().collect();
        let host = self.host;
        let picked = self.chosen.entry(available.clone()).or_insert_with(|| host.localization(&available)).clone();
        // The user's, then the bundle's own, then English, then Base — the order NSBundle falls back in.
        let mut order: Vec<String> = Vec::new();
        for lang in picked.into_iter().chain([development.to_owned(), "en".to_owned(), "English".to_owned(), "Base".to_owned()]) {
            if !lang.is_empty() && !order.contains(&lang) {
                order.push(lang);
            }
        }
        order
    }

    /// One extension bundle, if it is a System Settings pane Dibs can offer.
    fn extension(&mut self, appex: &Path, facts: &Facts) -> Option<Found> {
        // `O_NOFOLLOW` guards a path's last component only: a `Contents` that is a link would be
        // followed to wherever it points (re-check #17).
        if !real_dir(&appex.join("Contents")) {
            return None;
        }
        let info = self.plist(&appex.join("Contents/Info.plist"), MAX_INFO_BYTES)?;
        let info = info.as_dictionary()?;
        let ex = info.get("EXAppExtensionAttributes")?.as_dictionary()?;
        if ex.get("EXExtensionPointIdentifier")?.as_string()? != POINT {
            return None;
        }
        let sa = ex.get("SettingsExtensionAttributes")?.as_dictionary()?;
        if sa.get("allowsXAppleSystemPreferencesURLScheme").and_then(plist::Value::as_boolean) != Some(true) {
            return None;
        }
        let bundle = info.get("CFBundleIdentifier")?.as_string()?.to_owned();
        ids::settings_url(&bundle, None)?;
        self.stats.candidates += 1;

        let resources = appex.join("Contents/Resources");
        let development = string(info, "CFBundleDevelopmentRegion").unwrap_or("en").to_owned();
        let info_table = Tables::under(&resources, "InfoPlist.loctable").and_then(|path| self.plist(&path, MAX_TABLE_BYTES));
        let langs = self.language(&resources, info_table.as_ref().and_then(plist::Value::as_dictionary), &development);
        let mut tables = Tables { resources: resources.clone(), langs: langs.clone(), info: info_table, localizable: None, strings: HashMap::new() };

        let localized = tables
            .info_string(self, "CFBundleDisplayName")
            .or_else(|| tables.info_string(self, "CFBundleName"));
        let raw = string(info, "CFBundleDisplayName").or_else(|| string(info, "CFBundleName")).map(str::to_owned);

        // Representations: what this Mac's pane is called and whether it is shown.
        let reps: Vec<&plist::Dictionary> = sa
            .get("representations")
            .and_then(plist::Value::as_array)
            .map(|a| a.iter().filter_map(plist::Value::as_dictionary).collect())
            .unwrap_or_default();
        let host = self.host;
        let holds = |rep: &plist::Dictionary| -> Option<bool> {
            let predicate = rep.get("predicate").and_then(plist::Value::as_string)?;
            let named: Vec<(String, String)> = rep
                .get("values_from_preferences")
                .and_then(plist::Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(plist::Value::as_dictionary)
                        .filter_map(|d| Some((string(d, "domain")?.to_owned(), string(d, "key")?.to_owned())))
                        .collect()
                })
                .unwrap_or_default();
            let preference = |key: &str| -> Option<Option<bool>> {
                let (domain, _) = named.iter().find(|(_, k)| k == key)?;
                Some(host.preference(domain, key))
            };
            facts::evaluate(predicate, facts, &preference)
        };

        let mut hidden = false;
        for rep in reps.iter().filter(|r| r.get("hidden").and_then(plist::Value::as_boolean) == Some(true)) {
            // Hidden when its predicate holds — or when Dibs cannot tell (design §2.4).
            if holds(rep) != Some(false) {
                hidden = true;
            }
        }
        // A pane that decides for itself, by running code, whether to appear (Classroom, Family)
        // is offered only where a declared predicate decided instead.
        if sa.get("providesAvailabilityCheck").and_then(plist::Value::as_boolean) == Some(true) && !reps.iter().any(|r| holds(r).is_some()) {
            hidden = true;
        }
        if sa.get("requiresAppleIDSignIn").and_then(plist::Value::as_boolean) == Some(true) && host.signed_in() != Some(true) {
            hidden = true;
        }

        let mut chosen_name = None;
        let mut icon_type = None;
        let mut aliases: Vec<String> = Vec::new();
        let mut hidden_anchors: HashSet<String> = HashSet::new();
        for rep in &reps {
            let held = holds(rep);
            let named = rep
                .get("sidebar-name")
                .and_then(plist::Value::as_string)
                .and_then(|key| tables.localized(self, key).or_else(|| looks_human(key).then(|| key.to_owned())));
            if held == Some(true) && chosen_name.is_none() {
                if let Some(name) = &named {
                    chosen_name = Some(name.clone());
                    icon_type = rep.get("sidebar-iconUTTypeIdentifier").and_then(plist::Value::as_string).map(str::to_owned);
                }
            }
            if let Some(name) = named {
                aliases.push(name);
            }
            // A page the representation hides — "Touch ID" on a Mac without it — is hidden when
            // that holds or cannot be told.
            if held != Some(false) {
                for anchor in rep.get("hiddenSearchAnchors").and_then(plist::Value::as_array).into_iter().flatten() {
                    if let Some(a) = anchor.as_string() {
                        hidden_anchors.insert(a.to_owned());
                    }
                }
            }
        }
        if let Some(alt) = string(sa, "alt_name") {
            aliases.push(alt.to_owned());
        }

        let name = chosen_name
            .or(localized)
            .or_else(|| raw.filter(|r| looks_human(r)))
            .filter(|n| looks_human(n));
        // No name a person would recognise — `HeadphoneSettingsExtension` — is no row (§2.4).
        let Some(name) = name else {
            return Some(Found::hidden(bundle, string_list(sa, "legacyBundleIdentifier")));
        };
        let mut unique = HashSet::new();
        aliases.retain(|a| a != &name && looks_human(a) && unique.insert(a.clone()));

        let mut pages = Vec::new();
        if !hidden {
            if let Some(file) = string(sa, "searchTermsFileName") {
                pages = tables.search_terms(self, file).unwrap_or_default();
                pages.retain(|p| !hidden_anchors.contains(&p.anchor));
                self.privacy_labels(&mut tables, &mut pages);
            }
        }

        Some(Found {
            bundle,
            name,
            aliases,
            parent: None,
            path: appex.to_owned(),
            icon_type,
            third_party: false,
            hidden,
            hosted: string_list(sa, "hosted_bundles"),
            legacy: string_list(sa, "legacyBundleIdentifier"),
            pages,
        })
    }

    /// Privacy pages are titled with a sentence ("Allow applications to access all user files");
    /// the pane's short label ("Full Disk Access") becomes the title, the sentence a keyword.
    ///
    /// The label is found by the pane's own declaration first — `TCCServiceList.plist` maps an
    /// anchor (`revealElementKeyName`) to its label key (`serviceName`) — and then by the
    /// convention that names the rest (`Privacy_ScreenCapture` → `SCREEN_CAPTURE`). A key that
    /// resolves to nothing keeps the sentence: the safe fallback (open question 4).
    fn privacy_labels(&mut self, tables: &mut Tables, pages: &mut [Page]) {
        if !pages.iter().any(|p| p.anchor.starts_with("Privacy_")) {
            return;
        }
        let declared: HashMap<String, String> = Tables::under(&tables.resources, "TCCServiceList.plist")
            .and_then(|path| self.plist(&path, MAX_INFO_BYTES))
            .and_then(|v| v.into_array())
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(plist::Value::as_dictionary)
                    .filter_map(|d| Some((string(d, "revealElementKeyName")?.to_owned(), string(d, "serviceName")?.to_owned())))
                    .collect()
            })
            .unwrap_or_default();
        for page in pages.iter_mut() {
            let Some(rest) = page.anchor.strip_prefix("Privacy_") else { continue };
            let label = declared
                .get(&page.anchor)
                .and_then(|key| tables.localized(self, key))
                .or_else(|| tables.localized(self, &screaming_snake(rest)));
            if let Some(label) = label.filter(|l| looks_human(l) && *l != page.title) {
                let sentence = std::mem::replace(&mut page.title, label);
                page.keywords.insert(0, sentence);
            }
        }
    }
}

/// A pane's localization tables, read on first use.
struct Tables {
    resources: PathBuf,
    langs: Vec<String>,
    info: Option<plist::Value>,
    localizable: Option<Option<plist::Value>>,
    strings: HashMap<(String, String), Option<plist::Value>>,
}

impl Tables {
    /// `resources/rel`, when every folder on the way is a folder and not a link to one — `O_NOFOLLOW`
    /// guards only the last component (re-check #17). `None` is a file that is not there.
    fn under(resources: &Path, rel: &str) -> Option<PathBuf> {
        let mut dir = resources.to_path_buf();
        if !real_dir(&dir) {
            return None;
        }
        let parts: Vec<&str> = rel.split('/').collect();
        for part in &parts[..parts.len().saturating_sub(1)] {
            dir.push(part);
            if !real_dir(&dir) {
                return None;
            }
        }
        Some(dir.join(parts.last()?))
    }

    fn from_loctable(table: Option<&plist::Value>, langs: &[String], key: &str) -> Option<String> {
        let table = table?.as_dictionary()?;
        langs.iter().find_map(|lang| table.get(lang)?.as_dictionary()?.get(key)?.as_string().map(str::to_owned))
    }

    fn in_strings(&mut self, reader: &mut Reader, table: &str, key: &str) -> Option<String> {
        for lang in self.langs.clone() {
            let slot = self.strings.entry((lang.clone(), table.to_owned())).or_insert_with(|| {
                Tables::under(&self.resources, &format!("{lang}.lproj/{table}.strings")).and_then(|path| reader.plist(&path, MAX_TABLE_BYTES))
            });
            if let Some(value) = slot.as_ref().and_then(plist::Value::as_dictionary).and_then(|d| d.get(key)).and_then(plist::Value::as_string) {
                return Some(value.to_owned());
            }
        }
        None
    }

    /// An `Info.plist` key in the user's language: `InfoPlist.loctable`, else `InfoPlist.strings`.
    fn info_string(&mut self, reader: &mut Reader, key: &str) -> Option<String> {
        Self::from_loctable(self.info.as_ref(), &self.langs, key)
            .or_else(|| self.in_strings(reader, "InfoPlist", key))
            .map(|s| clean(&s))
            .filter(|s| !s.is_empty())
    }

    /// A key of the pane's `Localizable` table, in the user's language.
    fn localized(&mut self, reader: &mut Reader, key: &str) -> Option<String> {
        if self.localizable.is_none() {
            self.localizable = Some(Tables::under(&self.resources, "Localizable.loctable").and_then(|path| reader.plist(&path, MAX_TABLE_BYTES)));
        }
        Self::from_loctable(self.localizable.as_ref().and_then(Option::as_ref), &self.langs, key)
            .or_else(|| self.in_strings(reader, "Localizable", key))
            .map(|s| clean(&s))
            .filter(|s| !s.is_empty())
    }

    /// The pane's search index, in the first of its languages that has the file.
    fn search_terms(&mut self, reader: &mut Reader, file: &str) -> Option<Vec<Page>> {
        if file.contains('/') || file.contains("..") {
            return None;
        }
        for lang in &self.langs {
            let Some(path) = Tables::under(&self.resources, &format!("{lang}.lproj/{file}.searchTerms")) else { continue };
            if let Some(value) = reader.plist(&path, terms::MAX_FILE_BYTES) {
                return Some(terms::parse(&value));
            }
        }
        None
    }
}

impl Found {
    fn hidden(bundle: String, legacy: Vec<String>) -> Self {
        Found {
            bundle,
            name: String::new(),
            aliases: Vec::new(),
            parent: None,
            path: PathBuf::new(),
            icon_type: None,
            third_party: false,
            hidden: true,
            hosted: Vec::new(),
            legacy,
            pages: Vec::new(),
        }
    }
}

/// A directory, and not a link to one.
fn real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

/// Every `*.appex` one level under each extension root, and every bundle an `*.appexlist` there
/// names — absolute, or relative to the list's own folder.
fn extension_bundles(roots: &Roots, reader: &mut Reader) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for root in &roots.extensions {
        let Ok(entries) = std::fs::read_dir(root) else { continue };
        let mut paths: Vec<PathBuf> = entries.flatten().take(MAX_ENTRIES_PER_ROOT).map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
            match path.extension().and_then(|e| e.to_str()) {
                Some("appex") if meta.is_dir() => out.push(path),
                Some("appexlist") if meta.is_file() => {
                    let Some(list) = reader.plist(&path, MAX_INFO_BYTES) else { continue };
                    let Some(targets) = list.as_dictionary().and_then(|d| d.get("AppExtensions")).and_then(plist::Value::as_dictionary) else { continue };
                    for target in targets.keys().take(64) {
                        let target = PathBuf::from(target);
                        let target = if target.is_absolute() { target } else { root.join(target) };
                        if target.extension().is_some_and(|e| e == "appex") && std::fs::symlink_metadata(&target).is_ok_and(|m| m.is_dir()) {
                            out.push(target);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// Each bundle id the sidebar lists, by its position. The newest numbered `Sidebar<n>.plist` wins
/// (macOS 26 ships `Sidebar.plist` and `Sidebar124.plist`, the one its sidebar follows); each group
/// lists `ordered_content`, then `content`, then `sortable_content`.
fn sidebar_order(dir: &Path, reader: &mut Reader) -> HashMap<String, usize> {
    let mut best: Option<(u32, PathBuf)> = None;
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten().take(MAX_ENTRIES_PER_ROOT) {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let Some(n) = name.strip_prefix("Sidebar").and_then(|r| r.strip_suffix(".plist")) else { continue };
            let n = if n.is_empty() { 0 } else if let Ok(n) = n.parse::<u32>() { n } else { continue };
            if best.as_ref().is_none_or(|(b, _)| n > *b) {
                best = Some((n, entry.path()));
            }
        }
    }
    let mut order = HashMap::new();
    let Some((_, path)) = best else { return order };
    let Some(groups) = reader.plist(&path, MAX_INFO_BYTES).and_then(plist::Value::into_array) else { return order };
    for group in groups.iter().filter_map(plist::Value::as_dictionary) {
        for key in ["ordered_content", "content", "sortable_content"] {
            for id in group.get(key).and_then(plist::Value::as_array).into_iter().flatten().filter_map(plist::Value::as_string) {
                let next = order.len();
                order.entry(id.to_owned()).or_insert(next);
            }
        }
    }
    order
}

/// The `*.prefPane`s in the `PreferencePanes` folders: named by `NSPrefPaneIconLabel`, then
/// `CFBundleName`. Never a link; never a bundle whose id a system pane already has.
fn third_party_panes(roots: &Roots, reader: &mut Reader, claimed: &HashSet<String>) -> Vec<Found> {
    let mut out: Vec<Found> = Vec::new();
    let mut seen = HashSet::new();
    for root in &roots.pref_panes {
        let Ok(entries) = std::fs::read_dir(root) else { continue };
        let mut paths: Vec<PathBuf> = entries.flatten().take(MAX_ENTRIES_PER_ROOT).map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            if out.len() >= MAX_THIRD_PARTY {
                return out;
            }
            if path.extension().is_none_or(|e| e != "prefPane") || !real_dir(&path) || !real_dir(&path.join("Contents")) {
                continue;
            }
            let Some(info) = reader.plist(&path.join("Contents/Info.plist"), MAX_INFO_BYTES) else { continue };
            let Some(info) = info.as_dictionary() else { continue };
            let Some(bundle) = string(info, "CFBundleIdentifier").filter(|b| ids::settings_url(b, None).is_some()) else { continue };
            if claimed.contains(bundle) || !seen.insert(bundle.to_owned()) {
                continue;
            }
            let Some(name) = string(info, "NSPrefPaneIconLabel")
                .or_else(|| string(info, "CFBundleName"))
                .map(|n| n.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|n| looks_human(n))
            else {
                continue;
            };
            out.push(Found {
                bundle: bundle.to_owned(),
                name,
                aliases: Vec::new(),
                parent: None,
                path: path.clone(),
                icon_type: None,
                third_party: true,
                hidden: false,
                hosted: Vec::new(),
                legacy: Vec::new(),
                pages: Vec::new(),
            });
        }
    }
    out
}

fn string<'a>(dict: &'a plist::Dictionary, key: &str) -> Option<&'a str> {
    dict.get(key).and_then(plist::Value::as_string).map(str::trim).filter(|s| !s.is_empty())
}

/// A key's strings: one, or an array of them (`legacyBundleIdentifier` is either).
fn string_list(dict: &plist::Dictionary, key: &str) -> Vec<String> {
    match dict.get(key) {
        Some(plist::Value::String(s)) => vec![s.clone()],
        Some(plist::Value::Array(a)) => a.iter().filter_map(plist::Value::as_string).map(str::to_owned).take(64).collect(),
        _ => Vec::new(),
    }
}

/// A localized string as a row shows it: trimmed, and without the soft hyphens German names
/// carry for line breaking (`System\u{ad}einstellungen`).
fn clean(s: &str) -> String {
    s.replace('\u{ad}', "").trim().to_owned()
}

/// `ScreenCapture` → `SCREEN_CAPTURE`, `AllFiles` → `ALL_FILES`.
fn screaming_snake(camel: &str) -> String {
    let mut out = String::new();
    let mut prev_lower = false;
    for c in camel.chars() {
        if c.is_uppercase() && prev_lower {
            out.push('_');
        }
        prev_lower = c.is_lowercase() || c.is_ascii_digit();
        out.extend(c.to_uppercase());
    }
    out
}

/// Whether a name is one a person would recognise rather than an executable's: not empty, not
/// too long, no `_`, and either several words or a word without an internal capital —
/// `Wi‑Fi`, `Bluetooth`, `Users & Groups`, but not `WiFiSettings`, `HeadphoneSettingsExtension`
/// or `BATTERY_PREF_TITLE`.
pub fn looks_human(name: &str) -> bool {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS || name.contains('_') || name.chars().any(char::is_control) {
        return false;
    }
    if name.chars().any(char::is_whitespace) {
        return true;
    }
    let chars: Vec<char> = name.chars().collect();
    !chars.windows(2).any(|w| w[0].is_lowercase() && w[1].is_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_names_do_not_look_human() {
        for name in ["Wi‑Fi", "Bluetooth", "Users & Groups", "VPN", "Login Password", "CDs & DVDs", "WLAN", "Écran"] {
            assert!(looks_human(name), "{name}");
        }
        for name in ["WiFiSettings", "HeadphoneSettingsExtension", "PowerPreferences", "BATTERY_PREF_TITLE", "FollowUps", "", " "] {
            assert!(!looks_human(name), "{name}");
        }
    }

    #[test]
    fn an_anchor_becomes_its_label_key() {
        assert_eq!(screaming_snake("AllFiles"), "ALL_FILES");
        assert_eq!(screaming_snake("ScreenCapture"), "SCREEN_CAPTURE");
        assert_eq!(screaming_snake("Accessibility"), "ACCESSIBILITY");
        assert_eq!(screaming_snake("ListenEvent"), "LISTEN_EVENT");
    }
}
