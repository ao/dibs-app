//! Today's note, and notes made from a template.
//!
//! ## Today's note, when it does not exist yet
//!
//! - **No template**: Dibs creates it (`O_EXCL`) empty, then appends.
//! - **A core template** (`{{date}}`, `{{time}}`, `{{title}}`, `{{date:FORMAT}}`): Dibs fills
//!   it the way the Templates plugin does and creates the note from it.
//! - **A Templater template, with Templater on**: Dibs cannot run Templater, and a note
//!   created from the raw template would keep its `<% %>` for good. So creation is handed to
//!   Obsidian — `obsidian://daily`, in the background — but only when that URI makes **this**
//!   note: the core Daily notes plugin on, and its settings the ones Dibs read
//!   (`DailyConfig::hand_off`). With Periodic Notes in charge it is refused instead. Dibs then
//!   waits, at most [`HANDOFF_WAIT`], for the note to appear *and settle*: none of the
//!   template's own `<% %>` tags left in it, and unchanged for [`SETTLE`]. Templater replaces
//!   the whole file after Obsidian creates it, so an append that landed in between would be
//!   overwritten. Only the template's tags are waited out — a note may hold `<% %>` text of its
//!   own (an EJS snippet, say) and still be done.
//! - **A Templater template with Templater off** is what Obsidian itself would write: the core
//!   placeholders filled, the rest kept. Dibs creates it the same way.
//!
//! ## Templater's "trigger on new file creation"
//!
//! With it on, Templater runs, as code, every `<% %>` in a file that appears in the vault. So a
//! note Dibs creates must not hold one ([`DailyError::TemplaterWouldRun`]), and a daily note
//! Dibs creates empty is left [`SETTLE_CREATED`] for a folder template to fill it before the
//! append goes in after it.
//!
//! ## The naming check
//!
//! A daily note is found by computing its name, and only a pattern with **words** in it —
//! month and day names, ordinals, AM/PM — can come out differently in Obsidian's language
//! than in Dibs's English. For those, before **creating** a note, Dibs looks for its
//! own name for any of the last [`NAMING_LOOKBACK_DAYS`] days; if none exists but the folder holds
//! names the pattern could have written (`moment::pattern`), the two disagree, and it refuses
//! rather than make a second daily note. A digits-only pattern like `YYYY-MM-DD` is never
//! checked: it is the same in every language.

use super::config::{DailyConfig, ObsidianSettings, TemplatesConfig};
use super::moment::{self, LocalTime, MomentError};
use super::scan;
use super::write::{self, Target, WriteError};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

/// How long Dibs waits for Obsidian to create today's note from a Templater template.
pub const HANDOFF_WAIT: Duration = Duration::from_secs(15);
/// How long a handed-off note must stay unchanged before Dibs appends to it.
pub const SETTLE: Duration = Duration::from_millis(600);
/// How long a note Dibs created empty is left for Templater's folder template, when
/// Templater runs on creation.
pub const SETTLE_CREATED: Duration = Duration::from_secs(2);
/// A Templater daily note created less than this long ago may not have been rewritten yet.
pub const FRESH: Duration = Duration::from_secs(5);
pub const NAMING_LOOKBACK_DAYS: i64 = 60;

#[derive(Debug, thiserror::Error)]
pub enum DailyError {
    #[error(transparent)]
    Format(#[from] MomentError),
    #[error(transparent)]
    Write(#[from] WriteError),
    #[error("today's note would be called “{name}”, but none of the daily notes already in “{folder}” is named that way, so Dibs's reading of the format may not match Obsidian's — nothing was written. Create today's note in Obsidian once, and Dibs will append to it")]
    NamingDisagrees { name: String, folder: String },
    #[error("today's note uses a Templater template, and the Daily notes core plugin is off, so Obsidian cannot be asked to create it — nothing was written. Create today's note in Obsidian, then try again")]
    CannotHandOff,
    #[error("today's note comes from Periodic Notes with a Templater template, which only Obsidian can run and Dibs cannot ask it to — nothing was written. Create today's note in Obsidian, then try again")]
    PeriodicTemplater,
    #[error("Templater runs new notes as code, and this one would hold “<%” — nothing was written. Turn off “Trigger Templater on new file creation”, or take the <% out")]
    TemplaterWouldRun,
    #[error("Obsidian did not finish creating today's note in time — nothing was written. Try again once it is open")]
    HandOffTimedOut,
    #[error("the template “{name}” is in the cloud and is not downloaded on this Mac; download it in Finder, then try again")]
    TemplateNotDownloaded { name: String },
    #[error("the template “{name}” could not be read: {why}")]
    Template { name: String, why: String },
}

/// Today's note's path from the vault root.
pub fn today_rel(cfg: &DailyConfig, now: &LocalTime) -> Result<String, MomentError> {
    let name = moment::format(&cfg.format, now)?;
    let name = name.trim().trim_matches('/');
    let rel = if cfg.folder.is_empty() { format!("{name}.md") } else { format!("{}/{name}.md", cfg.folder) };
    Ok(rel)
}

/// Whether a template uses Templater's syntax.
pub fn is_templater(text: &str) -> bool {
    text.contains("<%") && text.contains("%>")
}

/// A template's text, by its vault-relative path with or without `.md`.
pub fn read_template(root: &Path, rel: &str) -> Result<String, DailyError> {
    read_template_with(root, rel, true)
}

/// Status and template catalogues do not name a file for use, so rendering them must not download
/// an evicted template. The explicit create/append path above is the user-named reader.
pub(crate) fn read_template_in_background(root: &Path, rel: &str) -> Result<String, DailyError> {
    read_template_with(root, rel, false)
}

fn template_read_error(name: &str, failure: WriteError) -> DailyError {
    match failure {
        WriteError::NotDownloaded => DailyError::TemplateNotDownloaded { name: name.to_owned() },
        other => DailyError::Template { name: name.to_owned(), why: other.to_string() },
    }
}

fn read_template_with(root: &Path, rel: &str, user_named: bool) -> Result<String, DailyError> {
    let with_ext = if scan::is_markdown(rel) { rel.to_owned() } else { format!("{rel}.md") };
    let error = |why: String| DailyError::Template { name: rel.to_owned(), why };
    let target = Target::resolve(root, &with_ext).map_err(|failure| error(failure.to_string()))?;
    let read = if user_named {
        target.read_user_named_bounded(scan::MAX_NOTE_BYTES)
    } else {
        target.read_bounded(scan::MAX_NOTE_BYTES)
    };
    let bytes = read.map_err(|failure| template_read_error(rel, failure))?;
    String::from_utf8(bytes).map_err(|_| error("it is not plain text Dibs can read".to_owned()))
}

/// Fill a core-Templates template: `{{title}}`, `{{date}}`, `{{time}}`, and `{{date:FMT}}` /
/// `{{time:FMT}}` with a Moment pattern. A placeholder this cannot fill — an unknown name or
/// a pattern `moment.rs` refuses — is left exactly as written, which is what the Templates
/// plugin does with a name it does not know.
pub fn fill(template: &str, title: &str, now: &LocalTime, cfg: &TemplatesConfig) -> String {
    let mut out = String::with_capacity(template.len() + 32);
    let mut rest = template;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let after = &rest[open + 2..];
        let Some(close) = after.find("}}") else {
            out.push_str(&rest[open..]);
            return out;
        };
        let inner = after[..close].trim();
        let (name, pattern) = match inner.split_once(':') {
            Some((n, p)) => (n.trim().to_ascii_lowercase(), Some(p.trim())),
            None => (inner.to_ascii_lowercase(), None),
        };
        let value = match (name.as_str(), pattern) {
            ("title", None) => Some(title.to_owned()),
            ("date", p) => moment::format(p.unwrap_or(&cfg.date_format), now).ok(),
            ("time", p) => moment::format(p.unwrap_or(&cfg.time_format), now).ok(),
            _ => None,
        };
        match value {
            Some(v) => out.push_str(&v),
            None => out.push_str(&rest[open..open + 2 + close + 2]),
        }
        rest = &after[close + 2..];
    }
    out.push_str(rest);
    out
}

/// Templater's own tags in a template — `<% … %>`, `<%* … %>` — which a processed note no
/// longer holds.
pub fn templater_tags(template: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = template;
    while let Some(open) = rest.find("<%") {
        let Some(close) = rest[open..].find("%>") else { break };
        let tag = &rest[open..open + close + 2];
        if !out.iter().any(|t| t == tag) {
            out.push(tag.to_owned());
        }
        rest = &rest[open + close + 2..];
    }
    out
}

/// What appending to today's note will take.
#[derive(Debug)]
pub enum Plan {
    /// It exists: write to it.
    Existing(Target),
    /// It exists, made from a Templater template within [`FRESH`] — a second "append to today"
    /// right after the first, a retry after a timed-out hand-off, a note Obsidian opened on its
    /// own at launch: wait until none of the template's `tags` are left, then write.
    Settling { target: Target, tags: Vec<String> },
    /// It does not: create it holding `contents` (`O_EXCL`), then — when Templater runs on
    /// creation — leave it [`SETTLE_CREATED`] for a folder template, then write.
    Create { target: Target, contents: String, then_settle: bool },
    /// It does not, and its template is Templater's: ask Obsidian, wait out the `tags`, write.
    HandOff { target: Target, tags: Vec<String> },
}

/// Everything deciding today's note needs, with the clock passed in.
pub struct Today<'a> {
    pub root: &'a Path,
    pub settings: &'a ObsidianSettings,
    pub now: LocalTime,
    /// The wall clock, for "created moments ago".
    pub wall: SystemTime,
}

impl<'a> Today<'a> {
    pub fn now(root: &'a Path, settings: &'a ObsidianSettings) -> Self {
        Self { root, settings, now: LocalTime::now(), wall: SystemTime::now() }
    }
}

/// Decide how to reach today's note.
pub fn plan(t: &Today<'_>) -> Result<Plan, DailyError> {
    let cfg = &t.settings.daily;
    let templater = &t.settings.templater;
    let rel = today_rel(cfg, &t.now)?;
    let target = Target::resolve(t.root, &rel)?;
    let template = match cfg.template.as_deref() {
        Some(name) => Some(read_template(t.root, name)?),
        None => None,
    };
    // Templater's syntax matters only when Templater is there to run it.
    let templater_template = template.as_deref().filter(|text| templater.enabled && is_templater(text));
    if target.exists() {
        if let Some(text) = templater_template {
            if young(&target, t.wall) {
                return Ok(Plan::Settling { target, tags: templater_tags(text) });
            }
        }
        return Ok(Plan::Existing(target));
    }
    if moment::locale_dependent(&cfg.format) && !naming_agrees(t.root, cfg, &t.now) {
        return Err(DailyError::NamingDisagrees {
            name: rel.rsplit('/').next().unwrap_or(&rel).trim_end_matches(".md").to_owned(),
            folder: if cfg.folder.is_empty() { "the vault's top folder".to_owned() } else { cfg.folder.clone() },
        });
    }
    if let Some(text) = templater_template {
        if !cfg.hand_off {
            return Err(if cfg.source == "Periodic Notes" { DailyError::PeriodicTemplater } else { DailyError::CannotHandOff });
        }
        return Ok(Plan::HandOff { target, tags: templater_tags(text) });
    }
    let title = rel.rsplit('/').next().unwrap_or(&rel).trim_end_matches(".md").to_owned();
    let contents = template.as_deref().map(|text| fill(text, &title, &t.now, &t.settings.templates)).unwrap_or_default();
    if templater.runs_on_create() && contents.contains("<%") {
        return Err(DailyError::TemplaterWouldRun);
    }
    Ok(Plan::Create { target, contents, then_settle: templater.runs_on_create() })
}

/// Whether Dibs's name for today's note agrees with the daily notes already there.
///
/// Agrees when any of the last [`NAMING_LOOKBACK_DAYS`] days' notes exists under Dibs's
/// name, or when nothing in the folder is a name the pattern could have written in any
/// language. Disagrees only when such names exist and none is Dibs's.
pub fn naming_agrees(root: &Path, cfg: &DailyConfig, now: &LocalTime) -> bool {
    for back in 1..=NAMING_LOOKBACK_DAYS {
        if let Ok(rel) = today_rel(cfg, &now.plus_days(-back)) {
            if scan::absolute(root, &rel).is_file() {
                return true;
            }
        }
    }
    let Ok(shape) = moment::pattern(&cfg.format) else { return true };
    let folder = if cfg.folder.is_empty() { root.to_path_buf() } else { scan::absolute(root, &cfg.folder) };
    // As deep as the pattern's own folders, and no deeper.
    let depth = cfg.format.matches('/').count() + 1;
    let looks_daily = walkdir::WalkDir::new(&folder)
        .max_depth(depth)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| e.depth() == 0 || !e.file_name().to_string_lossy().starts_with('.'))
        .flatten()
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| scan::relative(&folder, e.path()))
        .filter(|rel| scan::is_markdown(rel) && !rel.contains(".sync-conflict-"))
        .any(|rel| shape.is_match(&rel[..rel.len() - 3]));
    !looks_daily
}

/// Created (or, where the file system keeps no creation time, modified) within [`FRESH`].
fn young(target: &Target, wall: SystemTime) -> bool {
    let Ok(meta) = std::fs::metadata(&target.path) else { return false };
    let born = meta.created().or_else(|_| meta.modified()).ok();
    born.and_then(|b| wall.duration_since(b).ok()).is_some_and(|age| age < FRESH)
}

/// Wait for a note to exist and settle: none of `tags` left in it, and unchanged for `settle`.
pub fn wait_for_settled(target: &Target, tags: &[String], timeout: Duration, settle: Duration, poll: Duration) -> Result<(), DailyError> {
    let deadline = Instant::now() + timeout;
    let mut last: Option<(scan::Stamp, Instant)> = None;
    while Instant::now() < deadline {
        if let Ok(facts) = target.inspect() {
            let stamp = scan::Stamp::from_facts(facts);
            let processed = target
                .read_bounded_checked(facts, scan::MAX_NOTE_BYTES)
                .map(|b| {
                    let text = String::from_utf8_lossy(&b);
                    tags.iter().all(|tag| !text.contains(tag.as_str()))
                })
                .unwrap_or(false);
            match last {
                Some((seen, since)) if seen == stamp && processed => {
                    if since.elapsed() >= settle {
                        return Ok(());
                    }
                }
                _ => last = Some((stamp, Instant::now())),
            }
        }
        std::thread::sleep(poll);
    }
    Err(DailyError::HandOffTimedOut)
}

/// How a URI or a file reaches the system: `(target, in the background)`.
pub type Open<'a> = &'a dyn Fn(&str, bool) -> std::io::Result<()>;

/// Make sure today's note exists, creating it or handing it to Obsidian per [`plan`].
/// Returns the note and whether Dibs created it.
pub fn ensure_today(t: &Today<'_>, vault_ref: &str, open: Open<'_>, timeout: Duration) -> Result<(Target, bool), DailyError> {
    let poll = Duration::from_millis(100);
    match plan(t)? {
        Plan::Existing(target) => Ok((target, false)),
        Plan::Settling { target, tags } => {
            wait_for_settled(&target, &tags, timeout, SETTLE, poll)?;
            Ok((target, false))
        }
        Plan::Create { target, contents, then_settle } => match write::create(&target, &contents) {
            Ok(_) => {
                if then_settle {
                    wait_for_settled(&target, &[], timeout, SETTLE_CREATED, poll)?;
                }
                Ok((target, true))
            }
            // Obsidian made it in the meantime: theirs, settled if it needs to be.
            Err(WriteError::Exists) => match plan(t)? {
                Plan::Settling { target, tags } => {
                    wait_for_settled(&target, &tags, timeout, SETTLE, poll)?;
                    Ok((target, false))
                }
                _ => Ok((target, false)),
            },
            Err(e) => Err(e.into()),
        },
        Plan::HandOff { target, tags } => {
            // In the background: the note is Dibs's to write to next, and Obsidian coming to
            // the front onto it would put the user's typing there.
            open(&super::links::daily_uri(vault_ref), true).map_err(WriteError::Io)?;
            wait_for_settled(&target, &tags, timeout, SETTLE, poll)?;
            Ok((target, false))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::config::TemplaterConfig;
    use std::fs;

    fn cfg(folder: &str, format: &str, template: Option<&str>) -> DailyConfig {
        DailyConfig {
            folder: folder.into(),
            format: format.into(),
            template: template.map(Into::into),
            source: "Daily notes",
            hand_off: true,
        }
    }

    fn settings(daily: DailyConfig, templater: TemplaterConfig) -> ObsidianSettings {
        ObsidianSettings { daily, templater, ..ObsidianSettings::default() }
    }

    fn templater_on(trigger: bool) -> TemplaterConfig {
        TemplaterConfig { enabled: true, trigger_on_create: trigger, folder_templates: Vec::new() }
    }

    fn today() -> LocalTime {
        LocalTime::ymd(2026, 10, 27).with_time(9, 5, 0)
    }

    fn at<'a>(root: &'a Path, s: &'a ObsidianSettings) -> Today<'a> {
        Today { root, settings: s, now: today(), wall: SystemTime::now() }
    }

    fn never(_: &str, _: bool) -> std::io::Result<()> {
        panic!("nothing should be opened")
    }

    #[test]
    fn todays_path_follows_folder_and_format() {
        assert_eq!(today_rel(&cfg("", "YYYY-MM-DD", None), &today()).unwrap(), "2026-10-27.md");
        assert_eq!(today_rel(&cfg("Daily", "YYYY/MM/YYYY-MM-DD", None), &today()).unwrap(), "Daily/2026/10/2026-10-27.md");
    }

    #[test]
    fn core_template_placeholders_are_filled_and_unknown_ones_kept() {
        let t = "# {{title}}\ncreated {{date}} {{time}}\nweek {{date:GGGG-[W]WW}}\n{{date:LLL}} {{unknown}} {{ title }} {{";
        let out = fill(t, "2026-10-27", &today(), &TemplatesConfig::default());
        assert_eq!(out, "# 2026-10-27\ncreated 2026-10-27 09:05\nweek 2026-W44\n{{date:LLL}} {{unknown}} 2026-10-27 {{");
    }

    #[test]
    fn templater_syntax_and_tags_are_recognised() {
        assert!(is_templater("<% tp.date.now() %>"));
        assert!(is_templater("a <%* tR += 'x' %> b"));
        assert!(!is_templater("5 <% of"));
        assert!(!is_templater("{{date}}"));
        assert_eq!(templater_tags("# <% tp.file.title %>\n<%* x %> <% tp.file.title %>"), vec!["<% tp.file.title %>", "<%* x %>"]);
    }

    #[test]
    fn an_unavailable_daily_template_names_the_cloud_state_and_fix() {
        // A7: an explicit daily command may download its configured template. If that cannot
        // complete, the message must distinguish it from a missing or malformed template.
        let error = template_read_error("Templates/Daily", WriteError::NotDownloaded);

        assert_eq!(
            error.to_string(),
            "the template “Templates/Daily” is in the cloud and is not downloaded on this Mac; download it in Finder, then try again"
        );
    }

    #[test]
    fn a_missing_daily_note_is_created_from_its_core_template() {
        let v = tempfile::tempdir().unwrap();
        fs::create_dir_all(v.path().join("Templates")).unwrap();
        fs::write(v.path().join("Templates/Daily.md"), "# {{title}}\n\n## Log\n").unwrap();
        let s = settings(cfg("Daily", "YYYY-MM-DD", Some("Templates/Daily")), TemplaterConfig::default());
        let (target, created) = ensure_today(&at(v.path(), &s), "v", &never, HANDOFF_WAIT).unwrap();
        assert!(created);
        assert_eq!(target.rel, "Daily/2026-10-27.md");
        assert_eq!(fs::read_to_string(&target.path).unwrap(), "# 2026-10-27\n\n## Log\n");
        let (_, created) = ensure_today(&at(v.path(), &s), "v", &never, HANDOFF_WAIT).unwrap();
        assert!(!created);
    }

    #[test]
    fn a_missing_daily_note_without_a_template_is_created_empty() {
        let v = tempfile::tempdir().unwrap();
        let s = settings(cfg("", "YYYY-MM-DD", None), TemplaterConfig::default());
        let (target, created) = ensure_today(&at(v.path(), &s), "v", &never, HANDOFF_WAIT).unwrap();
        assert!(created);
        assert_eq!(fs::read_to_string(&target.path).unwrap(), "");
    }

    #[test]
    fn the_owners_vault_shape_is_not_refused() {
        // The real vault: no daily-notes.json (Obsidian's defaults, the root and YYYY-MM-DD),
        // no note in the root named that way, and many dated names in folders below it. The
        // first version counted every name with a year in it as a daily note and refused.
        let v = tempfile::tempdir().unwrap();
        for rel in ["Journal/2025/2025-10-01 standup.md", "Projects/2026 plan.md", "Meetings/2026-10-20.md", "Inbox.md", "2026 goals.md"] {
            let p = scan::absolute(v.path(), rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, "x").unwrap();
        }
        let s = settings(DailyConfig::default(), TemplaterConfig::default());
        let plan = plan(&at(v.path(), &s)).unwrap();
        assert!(matches!(plan, Plan::Create { ref target, .. } if target.rel == "2026-10-27.md"), "{plan:?}");
    }

    #[test]
    fn a_worded_name_that_disagrees_with_the_notes_already_there_is_refused() {
        let v = tempfile::tempdir().unwrap();
        fs::create_dir_all(v.path().join("Daily")).unwrap();
        fs::write(v.path().join("Daily/2026 plan.md"), "not a daily note").unwrap();
        let s = settings(cfg("Daily", "dddd, D. MMMM YYYY", None), TemplaterConfig::default());
        assert!(matches!(plan(&at(v.path(), &s)), Ok(Plan::Create { .. })), "a name the pattern could not write is not a daily note");
        // Obsidian in German named last week's note this way; Dibs's English would not.
        fs::write(v.path().join("Daily/Dienstag, 20. Oktober 2026.md"), "x").unwrap();
        assert!(matches!(plan(&at(v.path(), &s)), Err(DailyError::NamingDisagrees { .. })));
        fs::write(v.path().join("Daily/Monday, 26. October 2026.md"), "x").unwrap();
        assert!(matches!(plan(&at(v.path(), &s)), Ok(Plan::Create { .. })));
    }

    fn templater_vault() -> (tempfile::TempDir, ObsidianSettings) {
        let v = tempfile::tempdir().unwrap();
        fs::create_dir_all(v.path().join("T")).unwrap();
        fs::write(v.path().join("T/daily.md"), "# <% tp.file.title %>\n").unwrap();
        (v, settings(cfg("Daily", "YYYY-MM-DD", Some("T/daily")), templater_on(false)))
    }

    #[test]
    fn a_templater_template_is_handed_to_obsidian_in_the_background_and_waited_for() {
        let (v, s) = templater_vault();
        let root = v.path().to_path_buf();
        let asked = std::sync::Mutex::new(Vec::<(String, bool)>::new());
        let open = |uri: &str, background: bool| -> std::io::Result<()> {
            asked.lock().unwrap().push((uri.to_owned(), background));
            let root = root.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                fs::create_dir_all(root.join("Daily")).unwrap();
                fs::write(root.join("Daily/2026-10-27.md"), "# <% tp.file.title %>\n").unwrap();
                std::thread::sleep(Duration::from_millis(400));
                // Templater's output, holding `<% %>` text of its own that is not the template's.
                fs::write(root.join("Daily/2026-10-27.md"), "# 2026-10-27\n<% an EJS sample %>\n").unwrap();
            });
            Ok(())
        };
        let started = Instant::now();
        let (target, created) = ensure_today(&at(&root, &s), "vault-id", &open, Duration::from_secs(10)).unwrap();
        assert!(!created, "Obsidian created it, not Dibs");
        let asked = asked.lock().unwrap();
        assert_eq!(asked.as_slice(), [("obsidian://daily?vault=vault-id&silent=true".to_owned(), true)]);
        assert!(started.elapsed() >= Duration::from_millis(600) + SETTLE - Duration::from_millis(50), "it waited for Templater");
        assert_eq!(fs::read_to_string(&target.path).unwrap(), "# 2026-10-27\n<% an EJS sample %>\n");
    }

    #[test]
    fn a_templater_note_made_moments_ago_is_waited_for_and_an_old_one_is_not() {
        let (v, s) = templater_vault();
        let root = v.path().to_path_buf();
        fs::create_dir_all(root.join("Daily")).unwrap();
        fs::write(root.join("Daily/2026-10-27.md"), "# <% tp.file.title %>\n").unwrap();
        assert!(matches!(plan(&at(&root, &s)), Ok(Plan::Settling { .. })));
        let note = root.join("Daily/2026-10-27.md");
        let rewrite = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            fs::write(note, "# 2026-10-27\n").unwrap();
        });
        let started = Instant::now();
        let (target, created) = ensure_today(&at(&root, &s), "v", &never, Duration::from_secs(10)).unwrap();
        rewrite.join().unwrap();
        assert!(!created);
        assert!(started.elapsed() >= Duration::from_millis(300) + SETTLE - Duration::from_millis(50));
        assert_eq!(fs::read_to_string(&target.path).unwrap(), "# 2026-10-27\n");
        // An hour later the same note — `<% %>` text and all — is simply written to.
        fs::write(root.join("Daily/2026-10-27.md"), "a note that quotes <% tp.file.title %>\n").unwrap();
        let later = Today { wall: SystemTime::now() + Duration::from_secs(3600), ..at(&root, &s) };
        assert!(matches!(plan(&later), Ok(Plan::Existing(_))));
    }

    #[test]
    fn a_templater_template_without_templater_is_created_as_obsidian_would() {
        let (v, mut s) = templater_vault();
        s.templater = TemplaterConfig::default();
        let (target, created) = ensure_today(&at(v.path(), &s), "v", &never, HANDOFF_WAIT).unwrap();
        assert!(created);
        assert_eq!(fs::read_to_string(&target.path).unwrap(), "# <% tp.file.title %>\n");
    }

    #[test]
    fn periodic_notes_with_a_templater_template_is_refused_not_handed_off() {
        let (v, mut s) = templater_vault();
        s.daily.source = "Periodic Notes";
        s.daily.hand_off = false;
        assert!(matches!(plan(&at(v.path(), &s)), Err(DailyError::PeriodicTemplater)));
        s.daily.source = "Daily notes";
        assert!(matches!(plan(&at(v.path(), &s)), Err(DailyError::CannotHandOff)));
    }

    #[test]
    fn with_templater_running_on_creation_an_empty_note_is_left_for_its_folder_template() {
        let v = tempfile::tempdir().unwrap();
        let root = v.path().to_path_buf();
        let s = settings(cfg("Daily", "YYYY-MM-DD", None), templater_on(true));
        let note = root.join("Daily/2026-10-27.md");
        // Templater, applying a folder template a moment after the note appears.
        let templater = std::thread::spawn(move || {
            for _ in 0..100 {
                if note.exists() {
                    std::thread::sleep(Duration::from_millis(300));
                    fs::write(&note, "# From the folder template\n").unwrap();
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let (target, created) = ensure_today(&at(&root, &s), "v", &never, Duration::from_secs(10)).unwrap();
        templater.join().unwrap();
        assert!(created);
        write::append(&target, "the clip", &write::Hooks::default()).unwrap();
        assert_eq!(fs::read_to_string(&target.path).unwrap(), "# From the folder template\n\nthe clip\n");
    }

    #[test]
    fn with_templater_running_on_creation_a_template_holding_its_syntax_is_never_created() {
        let v = tempfile::tempdir().unwrap();
        fs::write(v.path().join("t.md"), "{{date}} <% tp.system.exec('x') %>").unwrap();
        let mut s = settings(cfg("", "YYYY-MM-DD", Some("t")), TemplaterConfig::default());
        s.templater = TemplaterConfig { enabled: false, trigger_on_create: true, folder_templates: vec![] };
        assert!(matches!(plan(&at(v.path(), &s)), Ok(Plan::Create { .. })), "Templater off: nothing runs");
        // A core template whose output would hold `<%`, with Templater on and triggering: but a
        // template with Templater's syntax is Templater's, handed off, never created by Dibs.
        s.templater = templater_on(true);
        assert!(matches!(plan(&at(v.path(), &s)), Ok(Plan::HandOff { .. })));
        assert!(!v.path().join("2026-10-27.md").exists());
    }

    #[test]
    fn a_handoff_that_never_lands_writes_nothing() {
        let (v, s) = templater_vault();
        let err = ensure_today(&at(v.path(), &s), "v", &|_, _| Ok(()), Duration::from_millis(300)).unwrap_err();
        assert!(matches!(err, DailyError::HandOffTimedOut), "{err:?}");
        assert!(!v.path().join("Daily/2026-10-27.md").exists());
    }
}
