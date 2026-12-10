//! Where the vault is, and what Obsidian has been told about it.
//!
//! Two sources, both read-only and both tolerant:
//!
//! 1. **`~/Library/Application Support/obsidian/obsidian.json`** — Obsidian's own list of the
//!    vaults it has opened, each with the time it was last opened (`ts`, milliseconds). The most
//!    recent one is "the vault" unless `vault.path` names another. Its key is the vault's id,
//!    which `obsidian://` URIs accept in place of the name — and which, unlike the name, two
//!    vaults cannot share.
//! 2. **`<vault>/.obsidian/*.json`** — `app.json` (excluded files, where new notes and
//!    attachments go, wikilinks or Markdown links), `daily-notes.json` and `templates.json`
//!    (the core plugins), `core-plugins.json` (which of those are on), and Periodic Notes'
//!    `data.json` when that community plugin is installed and enabled.
//!
//! **Nothing here writes, and nothing here fails the caller.** A missing file uses Obsidian's own
//! default. A file that is half-written, unreadable, or from a version with a different shape adds
//! a line to `warnings`; anything that could hide Templater then fails closed as though its
//! run-on-create switch were on.

use crate::fs_anchor::{
    read_config_bounded, read_config_bounded_anchored, read_config_bounded_anchored_versioned,
    Anchor, ReadError, ReadStamp,
};
use serde_json::Value;
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

/// One vault Obsidian knows about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownVault {
    /// The key in `obsidian.json` — what `obsidian://open?vault=` accepts besides the name.
    pub id: String,
    pub root: PathBuf,
    /// Milliseconds since the epoch, when Obsidian last opened it. 0 when not recorded.
    pub opened_ms: u64,
}

/// `obsidian.json` for the user whose home is `home`.
pub fn obsidian_json_path(home: &Path) -> PathBuf {
    home.join("Library/Application Support/obsidian/obsidian.json")
}

/// Every vault in an `obsidian.json`, most recently opened first.
pub fn known_vaults(json: &str) -> Vec<KnownVault> {
    let Ok(Value::Object(top)) = serde_json::from_str::<Value>(json) else {
        return Vec::new();
    };
    let Some(Value::Object(vaults)) = top.get("vaults") else {
        return Vec::new();
    };
    let mut out: Vec<KnownVault> = vaults
        .iter()
        .filter_map(|(id, entry)| {
            let path = entry.get("path")?.as_str()?;
            if path.is_empty() {
                return None;
            }
            Some(KnownVault {
                id: id.clone(),
                root: PathBuf::from(path),
                opened_ms: entry.get("ts").and_then(Value::as_u64).unwrap_or(0),
            })
        })
        .collect();
    // Newest first; the id breaks a tie so the answer does not depend on map order.
    out.sort_by(|a, b| b.opened_ms.cmp(&a.opened_ms).then_with(|| a.id.cmp(&b.id)));
    out
}

/// The vault to use when `vault.path` is empty: the most recently opened one that is still a
/// directory. A vault on an unplugged disk is skipped rather than chosen and then failed.
pub fn most_recent(json: &str, is_dir: impl Fn(&Path) -> bool) -> Option<KnownVault> {
    known_vaults(json).into_iter().find(|v| is_dir(&v.root))
}

/// The id Obsidian gave the vault at `root`, if it has one.
pub fn id_for(json: &str, root: &Path) -> Option<String> {
    known_vaults(json)
        .into_iter()
        .find(|v| same_dir(&v.root, root))
        .map(|v| v.id)
}

pub(crate) fn same_dir(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// One entry of `userIgnoreFilters` — Settings › Files and links › Excluded files.
#[derive(Debug, Clone)]
pub enum IgnoreFilter {
    /// `Archive/` or `Inbox/scratch.md`: a path from the vault root and everything under it.
    Prefix(String),
    /// `/regex/`, which Obsidian tests against the path from the root.
    Pattern(regex::Regex),
}

impl IgnoreFilter {
    pub fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        if raw.is_empty() {
            return None;
        }
        if raw.len() > 2 && raw.starts_with('/') && raw.ends_with('/') {
            return regex::Regex::new(&raw[1..raw.len() - 1]).ok().map(Self::Pattern);
        }
        Some(Self::Prefix(raw.trim_start_matches('/').to_owned()))
    }

    /// A form that can be persisted and parsed with the same meaning.
    pub fn persisted(&self) -> String {
        match self {
            Self::Prefix(prefix) => prefix.clone(),
            Self::Pattern(pattern) => format!("/{}/", pattern.as_str()),
        }
    }

    /// Whether `rel`, the path recovered from the opened descriptor, is excluded under the opened
    /// volume's rules for what counts as one name. Obsidian stores the rule's spelling, but APFS
    /// keeps resolving a name after a case-only rename on a case-insensitive volume (R21G-1) and
    /// after a canonical-spelling change on either kind of volume (R22A-1, R23A-3). So both sides
    /// meet in `canonical` form first, and case is folded only where the volume folds it.
    pub fn excludes_on_volume(&self, rel: &str, case_sensitive: bool) -> bool {
        let rel = canonical(rel);
        match self {
            // The rule's *source* is composed, so a decomposed literal in it meets the composed
            // path. It is never lowercased, which would turn `\S` into `\s`, and never
            // width-folded, which turned the literal `（社外秘）` into a group and `［社外秘］` into a
            // character class (R23A-2). Case is the regex engine's job. A source that does not
            // build excludes everything: failing closed.
            Self::Pattern(re) => regex::RegexBuilder::new(&canonical(re.as_str()))
                .case_insensitive(!case_sensitive)
                .build()
                .map_or(true, |compiled| compiled.is_match(&rel)),
            Self::Prefix(prefix) => {
                let prefix = canonical(prefix);
                let (rel, prefix) = if case_sensitive {
                    (rel, prefix)
                } else {
                    (rel.to_lowercase(), prefix.to_lowercase())
                };
                rel.starts_with(&prefix) || rel == prefix.trim_end_matches('/')
            }
        }
    }

    /// Whether the vault-relative path `rel` (with `/` separators) is excluded, byte for byte.
    /// This is the local walk's and index's test, run on every entry, so it reuses the compiled
    /// regex. What may reach a provider is decided by [`Self::excludes_on_volume`] at the gate
    /// (decision 11), never by this.
    pub fn excludes(&self, rel: &str) -> bool {
        match self {
            Self::Pattern(re) => re.is_match(rel),
            // Obsidian's own test is a plain prefix, so `Templates` also hides
            // `TemplatesOld/` — and excluding more than asked is the direction that keeps a
            // private folder private. A trailing `/` is how its folder picker writes one.
            Self::Prefix(prefix) => rel.starts_with(prefix.as_str()) || rel == prefix.trim_end_matches('/'),
        }
    }
}

/// The one form an exclusion rule and a note's path are compared in: Unicode canonical
/// composition (NFC), and nothing more.
///
/// APFS treats canonically equivalent names as one name but keeps whichever spelling made the
/// entry, and the spellings differ in ordinary use: Finder stores Hangul as conjoining jamo, an
/// HFS+ conversion or a sync client can leave a Vietnamese name decomposed with two stacked marks,
/// and Obsidian writes the rule composed (R23A-1). A rule and the descriptor's path must therefore
/// meet in one canonical form before a mismatch can let a note through (R22A-1).
///
/// Not `store::normalize::for_index`, which this was until review 23. That is the search fold,
/// matched to SQLite's tokenizer: it composes a starter with a single mark and never Hangul, so a
/// jamo-spelled `일기/` excluded in syllables still reached the provider (R23A-1, R23G-1). It also
/// width-folds, which APFS does not, so excluding `Ａrchive/` refused `Archive/Plan.md` (R23G-2).
/// Canonical composition never changes which file a name refers to; a compatibility fold does.
fn canonical(text: &str) -> String {
    text.nfc().collect()
}

/// Where a new note goes — `newFileLocation` and `newFileFolderPath`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewFileLocation {
    /// The vault root. Also what `"current"` (beside the open note) means for Dibs, which
    /// has no open note.
    Root,
    Folder(String),
}

/// Obsidian's `newLinkFormat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkFormat {
    Shortest,
    Relative,
    Absolute,
}

/// Today's note: where it goes, what it is called, what it starts from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DailyConfig {
    /// Vault-relative, no leading or trailing `/`. Empty is the root.
    pub folder: String,
    /// A Moment pattern (`moment.rs`).
    pub format: String,
    /// Vault-relative, with or without `.md`.
    pub template: Option<String>,
    /// Which settings these came from, for Settings › Obsidian.
    pub source: &'static str,
    /// Whether `obsidian://daily` would create **this** note: the core Daily notes plugin is on
    /// and these are its settings. With Periodic Notes in charge, the URI still opens the core
    /// plugin's note — another folder, another name, another template — so it is never used.
    pub hand_off: bool,
}

impl Default for DailyConfig {
    fn default() -> Self {
        Self {
            folder: String::new(),
            format: "YYYY-MM-DD".to_owned(),
            template: None,
            source: "Obsidian's defaults",
            hand_off: false,
        }
    }
}

/// The core Templates plugin's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplatesConfig {
    pub folder: Option<String>,
    pub date_format: String,
    pub time_format: String,
}

impl Default for TemplatesConfig {
    fn default() -> Self {
        Self { folder: None, date_format: "YYYY-MM-DD".to_owned(), time_format: "HH:mm".to_owned() }
    }
}

/// Templater, when it is installed and switched on (`plugins/templater-obsidian/data.json`).
///
/// What matters to Dibs is one switch: **"Trigger Templater on new file creation"**. With it
/// on, Templater runs every `<% %>` it finds in a file that appears in the vault — a note
/// Dibs creates included — as JavaScript, with the user's permissions. So nothing Dibs
/// creates may hold `<%` while it is on, and a note Dibs creates empty is given time to be
/// filled by a folder template before anything is appended to it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TemplaterConfig {
    /// Installed and in `community-plugins.json`.
    pub enabled: bool,
    pub trigger_on_create: bool,
    /// `folder_templates`, when `enable_folder_templates` is on: (folder, template).
    pub folder_templates: Vec<(String, String)>,
}

impl TemplaterConfig {
    /// Whether creating a file runs the code in it.
    pub fn runs_on_create(&self) -> bool {
        self.enabled && self.trigger_on_create
    }

    fn from_value(data: &Value) -> Self {
        let on = |k: &str| data.get(k).and_then(Value::as_bool).unwrap_or(false);
        let folder_templates = if on("enable_folder_templates") {
            data.get("folder_templates")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(|e| Some((folder(str_of(e, "folder")?).unwrap_or_default(), str_of(e, "template")?.to_owned())))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        Self { enabled: true, trigger_on_create: on("trigger_on_file_creation"), folder_templates }
    }
}

/// Everything Dibs reads from `.obsidian/`.
#[derive(Debug, Clone)]
pub struct ObsidianSettings {
    pub ignore_filters: Vec<IgnoreFilter>,
    /// Whether `app.json` was absent or read completely. When false, callers must retain the
    /// last persisted filters or exclude the whole vault.
    pub ignore_filters_read: bool,
    /// Whether every excluded-files pattern can be evaluated with the same safe result.
    pub ignore_filters_usable: bool,
    pub new_file_location: NewFileLocation,
    pub attachment_folder: Option<String>,
    pub use_markdown_links: bool,
    pub link_format: LinkFormat,
    pub daily: DailyConfig,
    pub templates: TemplatesConfig,
    pub templater: TemplaterConfig,
    /// What could not be read, in words — never a file's contents.
    pub warnings: Vec<String>,
}

impl Default for ObsidianSettings {
    fn default() -> Self {
        Self {
            ignore_filters: Vec::new(),
            ignore_filters_read: true,
            ignore_filters_usable: true,
            new_file_location: NewFileLocation::Root,
            attachment_folder: None,
            use_markdown_links: false,
            link_format: LinkFormat::Shortest,
            daily: DailyConfig::default(),
            templates: TemplatesConfig::default(),
            templater: TemplaterConfig::default(),
            warnings: Vec::new(),
        }
    }
}

/// A vault-relative folder as Obsidian writes it: `/` separators, no leading `/` or `./`, no
/// trailing `/`. `None` for the root.
fn folder(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches("./").trim_matches('/');
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn str_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

impl ObsidianSettings {
    fn unreadable_warning(relative: &Path, reason: impl std::fmt::Display, exclusions_unknown: bool) -> String {
        let consequence = if exclusions_unknown {
            "Dibs keeps the last excluded-files rules, or pauses indexing if none were saved, and treats Templater as running for safety"
        } else {
            "Dibs uses safe defaults for that file and treats Templater as running for safety"
        };
        format!(
            "Dibs could not read your Obsidian settings ({}: {reason}); {consequence}",
            relative.display()
        )
    }

    fn unreadable(relative: &Path, reason: impl std::fmt::Display) -> Self {
        let mut settings = Self {
            ignore_filters_read: false,
            templater: TemplaterConfig { enabled: true, trigger_on_create: true, ..TemplaterConfig::default() },
            ..Self::default()
        };
        settings.warnings.push(Self::unreadable_warning(relative, reason, true));
        settings
    }

    /// Read `<root>/.obsidian/`. Never fails; see the module docs.
    pub fn read(root: &Path) -> Self {
        let config_root = root.join(".obsidian");
        match std::fs::symlink_metadata(&config_root) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Self::default(),
            Err(error) => return Self::unreadable(Path::new(".obsidian"), error),
            Ok(_) => {
                if let Err(error) = config_root.canonicalize() {
                    // A broken shared-config symlink is present, so this differs from a vault
                    // which has never had a `.obsidian` directory (THREAT-MODEL-FS review 16).
                    return Self::unreadable(Path::new(".obsidian"), error);
                }
            }
        }
        Self::read_files(|relative| {
            read_config_bounded(&root.join(relative), super::scan::MAX_NOTE_BYTES)
        })
    }

    /// Read Obsidian configuration while preserving the identity of the vault root that
    /// authorised the operation. Intentional symlinks below `.obsidian` still resolve once.
    pub fn read_anchored(anchor: &Anchor) -> Self {
        Self::read_anchored_with_app_stamp(anchor).0
    }

    pub(crate) fn read_anchored_with_app_stamp(anchor: &Anchor) -> (Self, Option<ReadStamp>) {
        match anchor.inspect(Path::new(".obsidian")) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return (Self::default(), None);
            }
            Err(error) => return (Self::unreadable(Path::new(".obsidian"), error), None),
            Ok(_) => {}
        }
        let mut app_stamp = None;
        let settings = Self::read_files(|relative| {
            if relative == Path::new(".obsidian/app.json") {
                let (bytes, stamp) = read_config_bounded_anchored_versioned(
                    anchor,
                    relative,
                    super::scan::MAX_NOTE_BYTES,
                )?;
                app_stamp = Some(stamp);
                Ok(bytes)
            } else {
                read_config_bounded_anchored(anchor, relative, super::scan::MAX_NOTE_BYTES)
            }
        });
        (settings, app_stamp)
    }

    fn read_files(mut read_file: impl FnMut(&Path) -> Result<Vec<u8>, ReadError>) -> Self {
        let mut warnings = Vec::new();
        let mut unreadable = false;
        let mut ignore_filters_read = true;
        let mut read = |name: &str| -> Option<Value> {
            let relative = Path::new(".obsidian").join(name);
            let bytes = match read_file(&relative) {
                Ok(bytes) => bytes,
                // Review 17: only an absent `.obsidian` means there are no exclusions. An
                // absent app.json inside it can be the remove/install window of a sync-client
                // replacement, so treating that as an empty list exposes previously excluded notes.
                Err(ReadError::Io(error))
                    if error.kind() == std::io::ErrorKind::NotFound && name != "app.json" =>
                {
                    return None;
                }
                Err(error) => {
                    unreadable = true;
                    if name == "app.json" {
                        ignore_filters_read = false;
                    }
                    warnings.push(Self::unreadable_warning(&relative, error, name == "app.json"));
                    return None;
                }
            };
            match serde_json::from_slice::<Value>(&bytes) {
                Ok(value) => Some(value),
                Err(_) => {
                    unreadable = true;
                    if name == "app.json" {
                        ignore_filters_read = false;
                    }
                    warnings.push(Self::unreadable_warning(
                        &relative,
                        "the file is not complete JSON",
                        name == "app.json",
                    ));
                    None
                }
            }
        };
        let app = read("app.json");
        let daily = read("daily-notes.json");
        let templates = read("templates.json");
        let core = read("core-plugins.json");
        let community = read("community-plugins.json");
        let periodic = read("plugins/periodic-notes/data.json");
        let templater = read("plugins/templater-obsidian/data.json");
        drop(read);
        let mut settings = Self::from_values(
            app.as_ref(),
            daily.as_ref(),
            templates.as_ref(),
            core.as_ref(),
            community.as_ref(),
            periodic.as_ref(),
        );
        settings.ignore_filters_read = ignore_filters_read;
        settings.templater = if unreadable {
            TemplaterConfig { enabled: true, trigger_on_create: true, ..TemplaterConfig::default() }
        } else {
            Self::templater_from(community.as_ref(), templater.as_ref())
        };
        settings.warnings.extend(warnings);
        settings
    }

    /// Templater's settings, when it is installed (its `data.json`) and enabled.
    pub fn templater_from(community: Option<&Value>, data: Option<&Value>) -> TemplaterConfig {
        let enabled = community
            .and_then(Value::as_array)
            .is_some_and(|list| list.iter().any(|v| v.as_str() == Some("templater-obsidian")));
        match (enabled, data) {
            (true, Some(d)) => TemplaterConfig::from_value(d),
            // Enabled with no `data.json` yet: Templater's own default leaves the trigger off.
            (true, None) => TemplaterConfig { enabled: true, ..TemplaterConfig::default() },
            _ => TemplaterConfig::default(),
        }
    }

    /// The same, from already-parsed files — the testable half.
    pub fn from_values(
        app: Option<&Value>,
        daily: Option<&Value>,
        templates: Option<&Value>,
        core: Option<&Value>,
        community: Option<&Value>,
        periodic: Option<&Value>,
    ) -> Self {
        let mut out = Self::default();

        if app.is_some_and(|value| !value.is_object()) {
            out.ignore_filters_usable = false;
            out.warnings.push(
                "Dibs can't read your Obsidian excluded-files settings because app.json is not an object; vault search is paused until it changes"
                    .to_owned(),
            );
        }
        if let Some(app) = app.filter(|value| value.is_object()) {
            if let Some(value) = app.get("userIgnoreFilters") {
                match value.as_array() {
                    Some(filters) => {
                        for value in filters {
                            let Some(raw) = value.as_str() else {
                                out.ignore_filters_usable = false;
                                out.warnings.push(
                                    "Dibs can't read your Obsidian excluded-files settings because userIgnoreFilters contains a value that is not text; vault search is paused until it changes"
                                        .to_owned(),
                                );
                                continue;
                            };
                            match IgnoreFilter::parse(raw) {
                                Some(f) => out.ignore_filters.push(f),
                                None if raw.trim().is_empty() => {}
                                None => {
                                    out.ignore_filters_usable = false;
                                    out.warnings.push(format!(
                                        "Dibs can't use the excluded-files pattern “{raw}”; vault search is paused until it changes"
                                    ));
                                }
                            }
                        }
                    }
                    None => {
                        out.ignore_filters_usable = false;
                        out.warnings.push(
                            "Dibs can't read your Obsidian excluded-files settings because userIgnoreFilters is not a list; vault search is paused until it changes"
                                .to_owned(),
                        );
                    }
                }
            }
            out.new_file_location = match str_of(app, "newFileLocation") {
                Some("folder") => str_of(app, "newFileFolderPath")
                    .and_then(folder)
                    .map(NewFileLocation::Folder)
                    .unwrap_or(NewFileLocation::Root),
                _ => NewFileLocation::Root,
            };
            out.attachment_folder = str_of(app, "attachmentFolderPath").and_then(folder);
            out.use_markdown_links = app.get("useMarkdownLinks").and_then(Value::as_bool).unwrap_or(false);
            out.link_format = match str_of(app, "newLinkFormat") {
                Some("relative") => LinkFormat::Relative,
                Some("absolute") => LinkFormat::Absolute,
                _ => LinkFormat::Shortest,
            };
        }

        if let Some(t) = templates {
            out.templates = TemplatesConfig {
                folder: str_of(t, "folder").and_then(folder),
                date_format: str_of(t, "dateFormat").filter(|s| !s.trim().is_empty()).unwrap_or("YYYY-MM-DD").to_owned(),
                time_format: str_of(t, "timeFormat").filter(|s| !s.trim().is_empty()).unwrap_or("HH:mm").to_owned(),
            };
        }

        let core_on = |id: &str| -> bool {
            match core {
                // Older Obsidian: a list of the enabled ids.
                Some(Value::Array(list)) => list.iter().any(|v| v.as_str() == Some(id)),
                // 1.4 and later: an object of id → bool.
                Some(Value::Object(map)) => map.get(id).and_then(Value::as_bool).unwrap_or(false),
                // No file: Obsidian's default set, which includes daily notes and templates.
                _ => matches!(id, "daily-notes" | "templates"),
            }
        };
        let community_on = |id: &str| -> bool {
            community
                .and_then(Value::as_array)
                .is_some_and(|list| list.iter().any(|v| v.as_str() == Some(id)))
        };

        out.daily = DailyConfig { hand_off: core_on("daily-notes"), ..DailyConfig::default() };
        if let Some(d) = daily {
            out.daily.folder = str_of(d, "folder").and_then(folder).unwrap_or_default();
            if let Some(f) = str_of(d, "format").filter(|s| !s.trim().is_empty()) {
                out.daily.format = f.to_owned();
            }
            out.daily.template = str_of(d, "template").and_then(folder);
            out.daily.source = "Daily notes";
        }

        // Periodic Notes replaces the core plugin's daily note when its own daily is on.
        if community_on("periodic-notes") {
            if let Some(p) = periodic.and_then(periodic_daily) {
                out.daily = p;
            }
        }
        out
    }
}

/// Periodic Notes' daily settings, in either of the shapes it has shipped: 0.x's
/// `{daily: {enabled, folder, format, template}}` and 1.x's calendar sets.
fn periodic_daily(data: &Value) -> Option<DailyConfig> {
    let from = |d: &Value, template_key: &str| -> Option<DailyConfig> {
        if !d.get("enabled").and_then(Value::as_bool).unwrap_or(false) {
            return None;
        }
        Some(DailyConfig {
            folder: str_of(d, "folder").and_then(folder).unwrap_or_default(),
            format: str_of(d, "format").filter(|s| !s.trim().is_empty()).unwrap_or("YYYY-MM-DD").to_owned(),
            template: str_of(d, template_key).and_then(folder),
            source: "Periodic Notes",
            hand_off: false,
        })
    };
    if let Some(d) = data.get("daily") {
        return from(d, "template");
    }
    let sets = data.get("calendarSets")?.as_array()?;
    let active = str_of(data, "activeCalendarSet");
    let set = sets
        .iter()
        .find(|s| active.is_some() && str_of(s, "id") == active)
        .or_else(|| sets.first())?;
    from(set.get("day")?, "templatePath")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_most_recently_opened_existing_vault_is_chosen() {
        let json = r#"{"vaults":{
            "aaa":{"path":"/Users/me/old","ts":1000},
            "bbb":{"path":"/Users/me/src/obsidianvault","ts":3000,"open":true},
            "ccc":{"path":"/Volumes/Gone/vault","ts":9000}
        }}"#;
        let exists = |p: &Path| p != Path::new("/Volumes/Gone/vault");
        let chosen = most_recent(json, exists).expect("a vault");
        assert_eq!(chosen.root, PathBuf::from("/Users/me/src/obsidianvault"));
        assert_eq!(chosen.id, "bbb");
        assert_eq!(known_vaults(json).len(), 3);
    }

    #[test]
    fn a_garbled_or_empty_obsidian_json_finds_nothing_and_does_not_panic() {
        for json in ["", "{", "[]", r#"{"vaults":[]}"#, r#"{"vaults":{"x":{"path":""}}}"#, r#"{"vaults":{"x":{"ts":5}}}"#] {
            assert!(most_recent(json, |_| true).is_none(), "{json}");
        }
    }

    #[test]
    fn ignore_filters_are_prefixes_or_slashed_regexes() {
        let archive = IgnoreFilter::parse("Archive/").unwrap();
        assert!(archive.excludes("Archive/2024/old.md"));
        assert!(!archive.excludes("Archived.md"));
        assert!(archive.excludes("Archive"));
        let file = IgnoreFilter::parse("Inbox/scratch.md").unwrap();
        assert!(file.excludes("Inbox/scratch.md"));
        assert!(!file.excludes("Inbox/other.md"));
        let bare = IgnoreFilter::parse("Templates").unwrap();
        assert!(bare.excludes("Templates/Daily.md"));
        assert!(bare.excludes("TemplatesOld/x.md"), "Obsidian's test is a plain prefix");
        let re = IgnoreFilter::parse("/\\.excalidraw\\.md$/").unwrap();
        assert!(re.excludes("Drawings/plan.excalidraw.md"));
        assert!(!re.excludes("plan.md"));
        assert!(IgnoreFilter::parse("  ").is_none());
    }

    #[test]
    fn exclusions_follow_the_opened_volumes_case_semantics() {
        // R21G-1: a case-only Finder/Obsidian rename must not disclose a note on default APFS,
        // while a case-sensitive volume keeps Obsidian's normal regex and prefix semantics.
        for filter in [IgnoreFilter::parse("private/").unwrap(), IgnoreFilter::parse("/^private\\//").unwrap()] {
            assert!(filter.excludes_on_volume("Private/Plan.md", false));
            assert!(!filter.excludes_on_volume("Private/Plan.md", true));
        }
    }

    #[test]
    fn exclusions_match_every_canonical_spelling_of_a_name_on_either_kind_of_volume() {
        // R22A-1, R23A-5 (review 23): APFS preserves an NFC or NFD directory-entry spelling while
        // treating the two as one name, so the gate must compare Obsidian's rule and the
        // descriptor's path in one canonical form. `é` alone could not catch R23A-1, because it is
        // the one shape the search fold also composes; this set adds Hangul jamo and letters with
        // two marks, and asserts the relationship for every pair of spellings.
        for name in [
            "Caf\u{e9}",
            "Z\u{fc}rich",
            "B\u{ed} m\u{1ead}t",
            "Ti\u{1ebf}ng Vi\u{1ec7}t",
            "Ph\u{1edf}",
            "\u{c77c}\u{ae30}",
            "\u{ac00}\u{c871}",
            "\u{1f4d}\u{3bc}\u{3b7}\u{3c1}\u{3bf}\u{3c2}",
            "\u{1df}",
        ] {
            let spellings = [name.nfc().collect::<String>(), name.nfd().collect::<String>()];
            assert_ne!(spellings[0], spellings[1], "{name:?} has one spelling, so it tests nothing");
            for rule in &spellings {
                let filters = [
                    IgnoreFilter::parse(&format!("{rule}/")).unwrap(),
                    IgnoreFilter::parse(&format!("/^{}\\//", regex::escape(rule))).unwrap(),
                ];
                for path in &spellings {
                    let path = format!("{path}/Plan.md");
                    for filter in &filters {
                        for case_sensitive in [false, true] {
                            assert!(
                                filter.excludes_on_volume(&path, case_sensitive),
                                "{rule:?} did not exclude {path:?} (case-sensitive: {case_sensitive})"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_hangul_exclusion_matches_its_folder_in_jamo_or_syllables_either_way_round() {
        // R23A-1, R23G-1 (review 23): Finder stores `일기` as conjoining jamo and Obsidian writes the
        // rule in syllables, or a sync client leaves the reverse; the search fold never composes
        // Hangul, so the excluded note was sent.
        let diary = ("\u{c77c}\u{ae30}", "\u{110b}\u{1175}\u{11af}\u{1100}\u{1175}");
        let ga = ("\u{ac00}", "\u{1100}\u{1161}");
        for (syllables, jamo) in [diary, ga] {
            for (rule, path) in [(syllables, jamo), (jamo, syllables)] {
                for filter in [
                    IgnoreFilter::parse(&format!("{rule}/")).unwrap(),
                    IgnoreFilter::parse(&format!("/^{rule}\\//")).unwrap(),
                ] {
                    let path = format!("{path}/Plan.md");
                    assert!(filter.excludes_on_volume(&path, false), "{rule:?} did not exclude {path:?}");
                }
            }
        }
    }

    #[test]
    fn a_vietnamese_exclusion_matches_letters_with_two_marks_in_any_canonical_order() {
        // R23A-1, R23G-1 (review 23): `ậ` is `a` and two marks, and the search fold stopped after
        // the first, so a decomposed `Bí mật/` from HFS+ or a zip was sent. The marks in the other
        // order are the same name too, which only canonical reordering finds.
        let composed = "B\u{ed} m\u{1ead}t";
        let decomposed = "Bi\u{301} ma\u{323}\u{302}t";
        let reordered = "Bi\u{301} ma\u{302}\u{323}t";
        for (rule, path) in [(composed, decomposed), (decomposed, composed), (composed, reordered), (reordered, decomposed)] {
            for filter in [
                IgnoreFilter::parse(&format!("{rule}/")).unwrap(),
                IgnoreFilter::parse(&format!("/^{rule}\\//")).unwrap(),
            ] {
                let path = format!("{path}/Plan.md");
                assert!(filter.excludes_on_volume(&path, false), "{rule:?} did not exclude {path:?}");
            }
        }
        // `ở` is `o`, a horn and a hook above.
        let pho = IgnoreFilter::parse("Ph\u{1edf}/").unwrap();
        assert!(pho.excludes_on_volume("Pho\u{31b}\u{309}/Plan.md", false));
    }

    #[test]
    fn a_full_width_regex_rule_keeps_its_literal_meaning_and_never_matches_its_ascii_lookalike() {
        // R23A-2 (review 23): width-folding the rule's source made `（社外秘）` a group, so the folder
        // it names was sent, and made `［社外秘］` a character class that refused unrelated notes.
        let confidential = IgnoreFilter::parse("/^会議\u{ff08}社外秘\u{ff09}/").unwrap();
        assert!(confidential.excludes_on_volume("会議\u{ff08}社外秘\u{ff09}/2026/x.md", false));
        assert!(!confidential.excludes_on_volume("会議(社外秘)/2026/x.md", false), "ASCII parentheses are another name");
        let bracketed = IgnoreFilter::parse("/\u{ff3b}社外秘\u{ff3d}/").unwrap();
        assert!(bracketed.excludes_on_volume("議事録/\u{ff3b}社外秘\u{ff3d}.md", false));
        for unrelated in ["社内/議事録.md", "海外旅行.md"] {
            assert!(!bracketed.excludes_on_volume(unrelated, false), "{unrelated} was refused");
        }
        let archive = IgnoreFilter::parse("/^\u{ff21}rchive\\//").unwrap();
        assert!(archive.excludes_on_volume("\u{ff41}rchive/Plan.md", false), "full-width letters still fold case");
        assert!(!archive.excludes_on_volume("Archive/Plan.md", false));
    }

    #[test]
    fn a_note_whose_name_differs_from_a_rule_only_in_width_is_still_allowed() {
        // R23G-2 (review 23): APFS keeps `Ａrchive` and `Archive` as two names, but the search fold
        // made them one, so excluding either folder refused the other's notes.
        let full_width = IgnoreFilter::parse("\u{ff21}rchive/").unwrap();
        assert!(full_width.excludes_on_volume("\u{ff21}rchive/Plan.md", false));
        assert!(!full_width.excludes_on_volume("Archive/Plan.md", false));
        let ascii = IgnoreFilter::parse("Archive/").unwrap();
        for allowed in ["\u{ff21}rchive/Plan.md", "\u{ff21}\u{ff32}\u{ff23}\u{ff28}\u{ff29}\u{ff36}\u{ff25}/Plan.md"] {
            assert!(!ascii.excludes_on_volume(allowed, false), "{allowed} was refused");
        }
        // R23A-4: folded, `＼下` became `\下`, an escape the regex parser rejects, and a rule that
        // does not build refuses every note as "excluded in Obsidian".
        let backslash = IgnoreFilter::parse("/メモ\u{ff3c}下書き/").unwrap();
        assert!(backslash.excludes_on_volume("メモ\u{ff3c}下書き/x.md", false));
        assert!(!backslash.excludes_on_volume("Inbox/Plan.md", false));
    }

    #[test]
    fn a_case_sensitive_volume_matches_canonical_spellings_but_keeps_case_distinct() {
        // R23A-3 (review 23): case-sensitive APFS still resolves NFC and NFD as one name, and the
        // gate compared bytes there, so a decomposed excluded folder was sent.
        let cafe = IgnoreFilter::parse("Caf\u{e9}/").unwrap();
        assert!(cafe.excludes_on_volume("Cafe\u{301}/Plan.md", true));
        assert!(!cafe.excludes_on_volume("CAFE\u{301}/Plan.md", true), "case is still a different name here");
    }

    #[test]
    fn persisted_filters_parse_with_the_same_boundary() {
        // Last-good rules are useful only if writing and re-reading them preserves whether an
        // entry is a path prefix or a regular expression.
        for raw in ["Private/", "/^Journal\\/20[0-9]{2}\\//"] {
            let original = IgnoreFilter::parse(raw).expect("valid filter");
            let restored = IgnoreFilter::parse(&original.persisted()).expect("persisted filter parses");
            for path in ["Private/note.md", "Journal/2026/day.md", "Journal/day.md", "Public/note.md"] {
                assert_eq!(restored.excludes(path), original.excludes(path), "{raw} changed for {path}");
            }
        }
    }

    #[test]
    fn app_json_drives_new_files_attachments_and_link_style() {
        let app = json!({
            "userIgnoreFilters": ["Archive/", "/^Private\\//"],
            "newFileLocation": "folder",
            "newFileFolderPath": "Inbox/",
            "attachmentFolderPath": "./assets",
            "useMarkdownLinks": true,
            "newLinkFormat": "absolute"
        });
        let s = ObsidianSettings::from_values(Some(&app), None, None, None, None, None);
        assert_eq!(s.ignore_filters.len(), 2);
        assert_eq!(s.new_file_location, NewFileLocation::Folder("Inbox".into()));
        assert_eq!(s.attachment_folder.as_deref(), Some("assets"));
        assert!(s.use_markdown_links);
        assert_eq!(s.link_format, LinkFormat::Absolute);
    }

    #[test]
    fn a_non_object_app_json_makes_exclusions_unusable() {
        for value in [json!(null), json!([]), json!("x")] {
            let settings = ObsidianSettings::from_values(Some(&value), None, None, None, None, None);
            assert!(!settings.ignore_filters_usable, "{value}");
            assert!(settings.warnings.iter().any(|warning| warning.contains("app.json is not an object")));
        }
    }

    #[test]
    fn defaults_are_obsidians_own_when_nothing_is_configured() {
        let s = ObsidianSettings::from_values(None, None, None, None, None, None);
        assert_eq!(s.new_file_location, NewFileLocation::Root);
        assert!(!s.use_markdown_links);
        assert_eq!(s.daily.format, "YYYY-MM-DD");
        assert_eq!(s.daily.folder, "");
        assert!(s.daily.hand_off, "with no core-plugins.json the daily notes plugin is on by default");
        assert_eq!(s.templates.time_format, "HH:mm");
    }

    #[test]
    fn daily_notes_and_templates_json_are_read() {
        let daily = json!({"folder": "Journal/Daily/", "format": "YYYY/MM/YYYY-MM-DD", "template": "Templates/Daily"});
        let templates = json!({"folder": "Templates", "dateFormat": "DD.MM.YYYY", "timeFormat": ""});
        let core = json!({"daily-notes": true, "templates": true});
        let s = ObsidianSettings::from_values(None, Some(&daily), Some(&templates), Some(&core), None, None);
        assert_eq!(s.daily.folder, "Journal/Daily");
        assert_eq!(s.daily.format, "YYYY/MM/YYYY-MM-DD");
        assert_eq!(s.daily.template.as_deref(), Some("Templates/Daily"));
        assert!(s.daily.hand_off);
        assert_eq!(s.templates.folder.as_deref(), Some("Templates"));
        assert_eq!(s.templates.date_format, "DD.MM.YYYY");
        assert_eq!(s.templates.time_format, "HH:mm", "an empty format means the default");
    }

    #[test]
    fn a_disabled_core_plugin_is_reported_in_both_shapes() {
        let list = json!(["file-explorer", "templates"]);
        let map = json!({"daily-notes": false});
        for core in [list, map] {
            let s = ObsidianSettings::from_values(None, None, None, Some(&core), None, None);
            assert!(!s.daily.hand_off);
        }
    }

    #[test]
    fn periodic_notes_daily_wins_only_when_installed_and_enabled() {
        let core_daily = json!({"folder": "Daily", "format": "YYYY-MM-DD"});
        let v0 = json!({"daily": {"enabled": true, "folder": "Periodic/Daily", "format": "DD-MM-YYYY", "template": "T/day.md"}});
        let v1 = json!({"activeCalendarSet": "b", "calendarSets": [
            {"id": "a", "day": {"enabled": true, "folder": "A", "format": "YYYY"}},
            {"id": "b", "day": {"enabled": true, "folder": "B", "format": "YYYY-MM-DD", "templatePath": "T/b"}}
        ]});
        let installed = json!(["periodic-notes", "templater-obsidian"]);

        let s = ObsidianSettings::from_values(None, Some(&core_daily), None, None, Some(&installed), Some(&v0));
        assert_eq!((s.daily.folder.as_str(), s.daily.format.as_str(), s.daily.source), ("Periodic/Daily", "DD-MM-YYYY", "Periodic Notes"));
        let s = ObsidianSettings::from_values(None, Some(&core_daily), None, None, Some(&installed), Some(&v1));
        assert_eq!((s.daily.folder.as_str(), s.daily.template.as_deref()), ("B", Some("T/b")));
        // Installed data but the plugin is not in community-plugins.json: the core plugin's.
        let s = ObsidianSettings::from_values(None, Some(&core_daily), None, None, Some(&json!([])), Some(&v0));
        assert_eq!(s.daily.folder, "Daily");
        // Periodic's daily switched off: the core plugin's.
        let off = json!({"daily": {"enabled": false, "folder": "X"}});
        let s = ObsidianSettings::from_values(None, Some(&core_daily), None, None, Some(&installed), Some(&off));
        assert_eq!(s.daily.folder, "Daily");
    }

    #[test]
    fn templater_runs_on_create_only_when_installed_enabled_and_triggered() {
        let data = json!({"trigger_on_file_creation": true, "enable_folder_templates": true,
            "folder_templates": [{"folder": "Daily/", "template": "Templates/Day.md"}]});
        let on = ObsidianSettings::templater_from(Some(&json!(["templater-obsidian"])), Some(&data));
        assert!(on.runs_on_create());
        assert_eq!(on.folder_templates, vec![("Daily".to_owned(), "Templates/Day.md".to_owned())]);
        assert!(!ObsidianSettings::templater_from(Some(&json!([])), Some(&data)).runs_on_create(), "installed, not enabled");
        let off = json!({"trigger_on_file_creation": false});
        assert!(!ObsidianSettings::templater_from(Some(&json!(["templater-obsidian"])), Some(&off)).runs_on_create());
        assert!(!ObsidianSettings::templater_from(Some(&json!(["templater-obsidian"])), None).runs_on_create());
    }

    #[test]
    fn periodic_notes_never_hands_off_to_the_core_plugins_uri() {
        let installed = json!(["periodic-notes"]);
        let v0 = json!({"daily": {"enabled": true, "folder": "P", "format": "YYYY-MM-DD", "template": "T/day"}});
        let core = json!({"daily-notes": true});
        let s = ObsidianSettings::from_values(None, None, None, Some(&core), Some(&installed), Some(&v0));
        assert_eq!(s.daily.source, "Periodic Notes");
        assert!(!s.daily.hand_off, "obsidian://daily would open the core plugin's note, not this one");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_obsidian_folder_keeps_its_filters_and_templater_gate() {
        // A1: sharing `.obsidian` between vaults is an intentional user configuration. Resolving
        // that chosen config path once must not turn excluded files or the code-execution gate off.
        let vault = tempfile::tempdir().unwrap();
        let shared = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(shared.path().join("plugins/templater-obsidian")).unwrap();
        std::fs::write(shared.path().join("app.json"), r#"{"userIgnoreFilters":["Private/"]}"#).unwrap();
        std::fs::write(shared.path().join("community-plugins.json"), r#"["templater-obsidian"]"#).unwrap();
        std::fs::write(
            shared.path().join("plugins/templater-obsidian/data.json"),
            r#"{"trigger_on_file_creation":true}"#,
        )
        .unwrap();
        std::os::unix::fs::symlink(shared.path(), vault.path().join(".obsidian")).unwrap();

        let settings = ObsidianSettings::read(vault.path());

        assert!(settings.ignore_filters.iter().any(|filter| filter.excludes("Private/note.md")));
        assert!(settings.templater.runs_on_create());
        assert!(settings.warnings.is_empty(), "{:?}", settings.warnings);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_templater_plugin_folder_keeps_the_code_execution_gate_on() {
        // Plugin developers and shared-config setups link just one plugin folder. The leaf config
        // is still bounded and regular after that complete path is resolved.
        let vault = tempfile::tempdir().unwrap();
        let plugin = tempfile::tempdir().unwrap();
        let obsidian = vault.path().join(".obsidian");
        std::fs::create_dir_all(obsidian.join("plugins")).unwrap();
        std::fs::write(obsidian.join("app.json"), "{}").unwrap();
        std::fs::write(obsidian.join("community-plugins.json"), r#"["templater-obsidian"]"#).unwrap();
        std::fs::write(plugin.path().join("data.json"), r#"{"trigger_on_file_creation":true}"#).unwrap();
        std::os::unix::fs::symlink(plugin.path(), obsidian.join("plugins/templater-obsidian")).unwrap();

        let settings = ObsidianSettings::read(vault.path());

        assert!(settings.templater.runs_on_create());
        assert!(settings.warnings.is_empty(), "{:?}", settings.warnings);
    }

    #[test]
    fn reading_a_vault_with_a_half_written_file_warns_and_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".obsidian")).unwrap();
        std::fs::write(dir.path().join(".obsidian/app.json"), "{\"useMarkdownLinks\": tr").unwrap();
        std::fs::write(dir.path().join(".obsidian/daily-notes.json"), r#"{"folder":"Daily"}"#).unwrap();
        let s = ObsidianSettings::read(dir.path());
        assert!(!s.use_markdown_links);
        assert_eq!(s.daily.folder, "Daily");
        assert!(s.templater.runs_on_create(), "unreadable settings must not turn the code-execution gate off");
        assert_eq!(s.warnings.len(), 1, "{:?}", s.warnings);
        assert!(s.warnings[0].starts_with("Dibs could not read your Obsidian settings ("), "{:?}", s.warnings);
        assert!(!s.warnings[0].contains("useMarkdownLinks"), "a warning never quotes the file");
    }
}
