//! Measurement mode: when Dibs started, opened its history, began capturing, and when the panel
//! reached the screen — written to a file the launcher names, so the published numbers
//! (`docs/numbers.md`) are measured rather than felt.
//!
//! **Off unless asked for.** Only a launch with `DIBS_MEASURE=<absolute path>` in its
//! environment (`open --env`, which `scripts/measure-app.mjs` does) writes anything; without it
//! [`enabled`] answers false, [`mark`] does nothing, and the page installs no listener
//! (`src/surfaces/clipboard/measure.ts`). The precedent is `DIBS_SHOW_ON_START` in `lib.rs`: a
//! test hook in a release build, read once from the environment, because the build that is
//! measured has to be the build that ships — a debug build's numbers describe nothing a user runs.
//!
//! **Names and numbers, never content.** A line is one JSON object: the mark's name, from
//! [`Mark`] or [`PAGE_MARKS`]; the wall time; the pid; and for the page's marks only numbers,
//! under the names in [`PAGE_FIELDS`]. A keystroke's mark carries the query's *length*, never its
//! text, and the page cannot add a field this file does not list (AGENTS.md §1.4; bug class 7).
//!
//! **Measurement never breaks the app.** A path that is relative, a symbolic link or not a regular
//! file is refused and measurement stays off; a write that fails turns it off for the rest of the
//! launch. Either is said once in the log, and the harness, which finds no marks, says why on its
//! own screen.
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// The variable that turns measurement on, holding the absolute path of the file to append to.
pub const ENV: &str = "DIBS_MEASURE";

/// The launch's own milestones, written by Rust.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// The process entered `run()`: the first line of Dibs's own code.
    Main,
    /// The history is open (`store::recovery::open_or_recover` returned), migrations and all.
    StoreOpened,
    /// Clipboard capture is running: a copy made now is recorded.
    Ready,
}

impl Mark {
    /// The name in the line, which `scripts/lib/measure-report.mjs` reads.
    pub fn name(self) -> &'static str {
        match self {
            Mark::Main => "main",
            Mark::StoreOpened => "storeOpened",
            Mark::Ready => "ready",
        }
    }
}

/// The marks the page may write (`measure_mark`), and no others. camelCase like the line's other
/// keys — and so no snake_case literal in the front end reads as a command (`tests/ipc_contract.rs`).
pub const PAGE_MARKS: [&str; 3] = ["listPainted", "shownPainted", "keystrokePainted"];

/// The fields a page mark may carry, each a finite number, and no others. `queryLength` is how
/// long the query was — the one fact about it a mark may hold.
pub const PAGE_FIELDS: [&str; 5] = ["typedAt", "paintedAt", "queryLength", "rows", "pageMs"];

/// What [`commands::measure_mark`] answers while measurement is off, so a stray caller is seen in
/// development rather than writing into nothing.
const OFF: &str = "measurement mode is off: Dibs was not started with DIBS_MEASURE set";

/// An open marks file. Shared by the launch's marks and the page's command.
pub struct Sink {
    /// `None` once a write has failed: measurement is off for the rest of the launch.
    file: Mutex<Option<File>>,
}

impl Sink {
    /// Open `path` to append to, creating it `0600`. **Never through a symbolic link**
    /// (`O_NOFOLLOW`), and never waiting on a FIFO with no reader (`O_NONBLOCK`, then a check that
    /// what opened is a regular file): an open that blocked here would hold the launch on the main
    /// thread before a window exists (bug class 10).
    pub fn open(path: &Path) -> Result<Sink, String> {
        let file = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .map_err(|e| format!("could not open the measurement file: {e}"))?;
        let is_file = file
            .metadata()
            .map_err(|e| format!("could not read the measurement file: {e}"))?
            .is_file();
        if !is_file {
            return Err("the measurement file is not a regular file".into());
        }
        Ok(Sink { file: Mutex::new(Some(file)) })
    }

    /// Whether a line written now would be kept.
    pub fn live(&self) -> bool {
        self.file.lock().map(|file| file.is_some()).unwrap_or(false)
    }

    /// Append one line. A failure is logged once and turns the sink off: a measurement that
    /// cannot be written is lost, and the app goes on as if it had never been asked for.
    pub fn write_line(&self, line: &str) {
        let Ok(mut guard) = self.file.lock() else { return };
        let Some(file) = guard.as_mut() else { return };
        // One `write_all` of the whole line: with `O_APPEND` a write lands at the end in one
        // piece, so the page's command and a launch mark on another thread never interleave.
        let mut bytes = Vec::with_capacity(line.len() + 1);
        bytes.extend_from_slice(line.as_bytes());
        bytes.push(b'\n');
        if let Err(e) = file.write_all(&bytes) {
            *guard = None;
            tracing::warn!("measurement mode: a mark could not be written, so it is off for this launch: {e}");
        }
    }

    /// Append `mark`, stamped now, with this process's pid.
    pub fn mark(&self, mark: Mark) {
        self.write_line(&line(mark.name(), wall_ms(), std::process::id(), &BTreeMap::new()));
    }
}

/// What the environment asked for, decided once.
enum State {
    Off,
    /// Asked for, and refused, for this reason (no content: the reason names no path).
    Refused(String),
    On(Sink),
}

static STATE: OnceLock<State> = OnceLock::new();
/// The refusal is logged once, at the first mark after logging is up.
static REFUSAL_LOGGED: AtomicBool = AtomicBool::new(false);

/// Read [`ENV`] and open its file. Once per process; later calls do nothing. The first line of
/// `run()`, before logging exists, so that [`Mark::Main`] is as early as Dibs's own code goes.
pub fn init_from_env() {
    STATE.get_or_init(|| match sink_path(std::env::var_os(ENV).as_deref()) {
        Ok(None) => State::Off,
        Ok(Some(path)) => match Sink::open(&path) {
            Ok(sink) => State::On(sink),
            Err(why) => State::Refused(why),
        },
        Err(why) => State::Refused(why),
    });
}

fn live_sink() -> Option<&'static Sink> {
    match STATE.get() {
        Some(State::On(sink)) if sink.live() => Some(sink),
        _ => None,
    }
}

/// Whether this launch is being measured.
pub fn enabled() -> bool {
    live_sink().is_some()
}

/// Write a launch mark. Nothing when measurement is off.
pub fn mark(mark: Mark) {
    match STATE.get() {
        Some(State::On(sink)) => sink.mark(mark),
        // Said once, and only once there is a log to say it in: `Main` is marked before
        // `run()` has set logging up, and a warning sent then would go nowhere.
        Some(State::Refused(why)) if tracing::dispatcher::has_been_set() && !REFUSAL_LOGGED.swap(true, Ordering::Relaxed) => {
            tracing::warn!("{ENV} was set but measurement is off: {why}");
        }
        _ => {}
    }
}

/// Milliseconds since the Unix epoch, with a fraction: the clock `Date.now()` and the probe read,
/// so a mark here and a key posted by `scripts/probes/measure-keys.swift` can be subtracted.
pub fn wall_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

/// One mark as one JSON object on one line: `event`, `wallMs`, `pid`, then `fields`. Pure.
///
/// A whole number is written as an integer (`"queryLength":3`), the rest as they are. The three
/// fixed keys are written last, so no field can stand in for one of them.
pub fn line(event: &str, wall_ms: f64, pid: u32, fields: &BTreeMap<String, f64>) -> String {
    let mut object = serde_json::Map::new();
    for (name, value) in fields {
        object.insert(name.clone(), number(*value));
    }
    object.insert("event".into(), event.into());
    object.insert("wallMs".into(), number(wall_ms));
    object.insert("pid".into(), pid.into());
    serde_json::Value::Object(object).to_string()
}

fn number(value: f64) -> serde_json::Value {
    // 2^53: past it an f64 no longer holds every integer, and an `i64` would claim a precision
    // the value never had.
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        serde_json::Value::from(value as i64)
    } else {
        serde_json::Value::from(value)
    }
}

/// A page mark as a line, or why it is refused: a name outside [`PAGE_MARKS`], a field outside
/// [`PAGE_FIELDS`], or a number that is not finite. Pure.
///
/// **The refusal never repeats what it refused.** A caller that put a query where a name goes
/// would otherwise have its text echoed back, and from there into whatever logged the error.
pub fn page_line(name: &str, wall_ms: f64, pid: u32, fields: &BTreeMap<String, f64>) -> Result<String, String> {
    if !PAGE_MARKS.contains(&name) {
        return Err(format!("not one of the page's marks ({})", PAGE_MARKS.join(", ")));
    }
    if fields.keys().any(|field| !PAGE_FIELDS.contains(&field.as_str())) {
        return Err(format!("a field outside the page's fields ({})", PAGE_FIELDS.join(", ")));
    }
    if !wall_ms.is_finite() || fields.values().any(|value| !value.is_finite()) {
        return Err("a mark's numbers must be finite".into());
    }
    Ok(line(name, wall_ms, pid, fields))
}

/// The file `raw` (the variable's value) names, if it names one Dibs will write: `Ok(None)`
/// when it is unset; an error when it is relative, a symbolic link, or something other than a
/// regular file (a FIFO would hold the launch until something read it). A file that does not exist
/// yet is fine: it is created.
pub fn sink_path(raw: Option<&OsStr>) -> Result<Option<PathBuf>, String> {
    let Some(raw) = raw else { return Ok(None) };
    let path = PathBuf::from(raw);
    if !path.is_absolute() {
        return Err(format!("{ENV} must be an absolute path"));
    }
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(format!("{ENV} names a symbolic link")),
        Ok(meta) if !meta.is_file() => Err(format!("{ENV} names something other than a regular file")),
        Ok(_) => Ok(Some(path)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Some(path)),
        Err(e) => Err(format!("{ENV} could not be checked: {e}")),
    }
}

/// The page's two commands: `measure::commands::*` in `lib.rs`'s `invoke_handler`.
pub mod commands {
    use super::{enabled, live_sink, page_line, OFF};
    use std::collections::BTreeMap;

    /// Whether this launch is being measured — the page asks once, and installs its listeners only
    /// on `true`.
    #[tauri::command]
    pub async fn measure_enabled() -> bool {
        enabled()
    }

    /// Write one of the page's marks. Off, it answers an error that says so; a name or a field
    /// outside the lists is refused without being repeated ([`page_line`]). The append is off the
    /// async runtime's threads, like any file write a command makes.
    #[tauri::command]
    pub async fn measure_mark(name: String, wall_ms: f64, fields: BTreeMap<String, f64>) -> Result<(), String> {
        if !enabled() {
            return Err(OFF.into());
        }
        let line = page_line(&name, wall_ms, std::process::id(), &fields)?;
        tauri::async_runtime::spawn_blocking(move || {
            if let Some(sink) = live_sink() {
                sink.write_line(&line);
            }
        })
        .await
        .map_err(|e| format!("the mark was not written: {e}"))
    }
}

/// Why `seed_history` (`examples/seed_history.rs`) will not fill a folder with 100,000 clips. It is
/// for a spare account's empty history, and a seed into a real one would bury it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeedRefusal {
    NotAbsolute,
    Symlink,
    /// Not the folder Dibs opens on this account, Tauri's for the bundle id (`data_dir::current`),
    /// so the app would never see the seed.
    NotWhatDibsOpens { opens: PathBuf },
    /// A copy of Dibs runs under this account, and would be writing the history too.
    Running,
    NotEmpty { clips: u64, notes: u32, snippets: u32 },
    /// The seeder was built where git could not name its commit — a `git archive` tree, a source
    /// download — so `.seeded.json` could not say which build seeded the history, and the harness
    /// would refuse it at the first seeded launch: after the seed, in a history no longer empty.
    NoCommit,
}

/// Whether `dir` may be seeded, given its history's `(clips, notes, snippets)`, whether a copy of
/// Dibs is running, and the commit the seeder was built from (`DIBS_BUILD_COMMIT`, empty when git could
/// not name it). Reads only `dir`'s own metadata.
pub fn seed_target(dir: &Path, counts: (u64, u32, u32), running: bool, commit: &str) -> Result<(), SeedRefusal> {
    // First, before the folder: a seed no build can be matched to is refused before it writes
    // anything, rather than measured by nobody after ten minutes of writing (review N4).
    if commit.trim().is_empty() {
        return Err(SeedRefusal::NoCommit);
    }
    if !dir.is_absolute() {
        return Err(SeedRefusal::NotAbsolute);
    }
    if std::fs::symlink_metadata(dir).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Err(SeedRefusal::Symlink);
    }
    // The folder the launch opens is the one named for the bundle id (`data_dir::current`), beside
    // this one: any other name is a folder the app would never read.
    let opens = crate::instance::config_identifier().map(|id| dir.parent().unwrap_or(dir).join(id));
    if opens.as_deref() != Some(dir) {
        return Err(SeedRefusal::NotWhatDibsOpens { opens: opens.unwrap_or_default() });
    }
    if running {
        return Err(SeedRefusal::Running);
    }
    let (clips, notes, snippets) = counts;
    if clips > 0 || notes > 0 || snippets > 0 {
        return Err(SeedRefusal::NotEmpty { clips, notes, snippets });
    }
    Ok(())
}

/// A history's `(clips, notes, snippets)`, counted through a **read-only** connection, for
/// [`seed_target`] to judge before anything opens it to write. `Store::open` would set WAL and run
/// migrations first — a write into a history the seeder is about to refuse (review M6). A database
/// that is not there counts as empty and is not created; one that cannot be read is an error.
pub fn history_counts(db: &Path) -> Result<(u64, u32, u32), String> {
    if !db.exists() {
        return Ok((0, 0, 0));
    }
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = rusqlite::Connection::open_with_flags(db, flags)
        .map_err(|e| format!("could not open the history to read it: {e}"))?;
    let count = |table: &str| -> Result<i64, String> {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| row.get(0))
            .map_err(|e| format!("could not count the {table} in the history: {e}"))
    };
    Ok((count("clips")? as u64, count("notes")? as u32, count("snippets")? as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(pairs: &[(&str, f64)]) -> BTreeMap<String, f64> {
        pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    fn keys(line: &str) -> Vec<String> {
        let value: serde_json::Value = serde_json::from_str(line).expect("a mark is JSON");
        let mut keys: Vec<String> = value.as_object().expect("an object").keys().cloned().collect();
        keys.sort();
        keys
    }

    // The default every user runs: nothing set, nothing written. A regression here is a release
    // build that writes a file nobody asked for.
    #[test]
    fn measure_mode_is_off_without_the_variable() {
        assert_eq!(sink_path(None), Ok(None));
    }

    // A relative path would land wherever the app was launched from (`/` for an app), and a link
    // would let whoever placed it point the append at a file of the user's.
    #[test]
    fn a_relative_or_symlinked_measure_path_is_refused() {
        assert!(sink_path(Some(OsStr::new("marks.jsonl"))).is_err());
        assert!(sink_path(Some(OsStr::new(""))).is_err());

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("real.jsonl");
        std::fs::write(&target, b"").unwrap();
        let link = dir.path().join("link.jsonl");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(sink_path(Some(link.as_os_str())).is_err());
        // And the open itself will not follow one, should a link appear after the check.
        assert!(Sink::open(&link).is_err());
        // The file that is not there yet is fine: the launch creates it.
        assert_eq!(
            sink_path(Some(dir.path().join("new.jsonl").as_os_str())),
            Ok(Some(dir.path().join("new.jsonl")))
        );
    }

    // A FIFO opened for writing waits for a reader; at the top of `run()` that is a launch that
    // never shows a window.
    #[test]
    fn a_measure_path_that_is_not_a_regular_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("marks.fifo");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        // SAFETY: a NUL-terminated path that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert!(sink_path(Some(fifo.as_os_str())).is_err());
        assert!(sink_path(Some(dir.path().as_os_str())).is_err(), "a folder is not a marks file");
    }

    // The harness parses exactly these keys (`scripts/lib/measure-report.mjs`'s `parseMarks`).
    #[test]
    fn a_mark_line_is_one_json_object_with_its_event_time_and_pid() {
        let text = line(Mark::Ready.name(), 1_762_264_000_123.4, 4242, &BTreeMap::new());
        assert!(!text.contains('\n'), "one mark, one line");
        assert_eq!(keys(&text), ["event", "pid", "wallMs"]);
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["event"], "ready");
        assert_eq!(value["pid"], 4242);
        assert_eq!(value["wallMs"].as_f64(), Some(1_762_264_000_123.4));
    }

    // A page mark carries its own fields and the three fixed keys — and a field cannot replace
    // one of those, so `pid` is always this process's.
    #[test]
    fn a_page_mark_carries_its_fields_and_the_fixed_keys_only() {
        let text = page_line(
            "keystrokePainted",
            10.5,
            7,
            &fields(&[("typedAt", 1.25), ("paintedAt", 80.0), ("queryLength", 3.0), ("rows", 200.0)]),
        )
        .unwrap();
        assert_eq!(keys(&text), ["event", "paintedAt", "pid", "queryLength", "rows", "typedAt", "wallMs"]);
        assert!(text.contains("\"queryLength\":3"), "a whole number is written whole: {text}");
    }

    // The page names its marks from a fixed list: anything else, whatever it holds, is not written
    // and not repeated back.
    #[test]
    fn a_page_mark_outside_the_list_is_refused() {
        let refused = page_line("clip_text", 1.0, 1, &BTreeMap::new()).unwrap_err();
        assert!(!refused.contains("clip_text"), "the refusal repeats what it refused: {refused}");
        for name in PAGE_MARKS {
            assert!(page_line(name, 1.0, 1, &BTreeMap::new()).is_ok(), "{name} is the page's own");
        }
    }

    // The one route by which a query could reach the file: a field named for it.
    #[test]
    fn a_page_mark_carrying_a_field_outside_the_list_is_refused() {
        let refused = page_line("listPainted", 1.0, 1, &fields(&[("query", 1.0)])).unwrap_err();
        assert!(!refused.contains("\"query\""), "{refused}");
        assert!(page_line("listPainted", 1.0, 1, &fields(&[("rows", 200.0), ("pageMs", 12.5)])).is_ok());
    }

    // NaN and ∞ have no JSON form (serde writes `null`), so the harness would parse a hole as a
    // number. Refused at the door instead.
    #[test]
    fn a_page_mark_with_a_non_finite_number_is_refused() {
        assert!(page_line("listPainted", 1.0, 1, &fields(&[("rows", f64::NAN)])).is_err());
        assert!(page_line("listPainted", f64::INFINITY, 1, &BTreeMap::new()).is_err());
    }

    // The harness names one file per launch, and a settle run reads it while the app writes:
    // truncating would lose the marks of the launch before.
    #[test]
    fn marks_are_appended_never_truncated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("marks.jsonl");
        std::fs::write(&path, "{\"event\":\"before\"}\n").unwrap();
        let sink = Sink::open(&path).unwrap();
        sink.mark(Mark::Main);
        sink.mark(Mark::StoreOpened);
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "{text}");
        assert_eq!(lines[0], "{\"event\":\"before\"}");
        assert!(lines[1].contains("\"event\":\"main\""));
        assert!(lines[2].contains("\"event\":\"storeOpened\""));
        use std::os::unix::fs::PermissionsExt;
        let fresh = dir.path().join("fresh.jsonl");
        Sink::open(&fresh).unwrap();
        assert_eq!(std::fs::metadata(&fresh).unwrap().permissions().mode() & 0o777, 0o600);
    }

    fn support() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    /// A seeder built in a git checkout, which names its commit.
    const COMMIT: &str = "abc1234";

    // Review focus 4: one row of any kind is somebody's history, and 100,000 clips on top of it
    // would bury it.
    #[test]
    fn the_seeder_refuses_a_store_with_anything_in_it() {
        let support = support();
        let dir = bundle_folder(&support);
        for counts in [(1, 0, 0), (0, 1, 0), (0, 0, 1)] {
            assert_eq!(
                seed_target(&dir, counts, false, COMMIT),
                Err(SeedRefusal::NotEmpty { clips: counts.0, notes: counts.1, snippets: counts.2 }),
                "{counts:?}"
            );
        }
    }

    // A running copy of Dibs writes the same database; two writers is the data-loss case `depth_probe`
    // refuses for the same reason.
    #[test]
    fn the_seeder_refuses_while_dibs_runs() {
        let support = support();
        let dir = bundle_folder(&support);
        assert_eq!(seed_target(&dir, (0, 0, 0), true, COMMIT), Err(SeedRefusal::Running));
    }

    #[test]
    fn the_seeder_accepts_the_empty_store_a_first_launch_left() {
        let support = support();
        let dir = bundle_folder(&support);
        std::fs::create_dir(&dir).unwrap();
        assert_eq!(seed_target(&dir, (0, 0, 0), false, COMMIT), Ok(()));
    }

    /// Tauri's folder for the bundle id, under `support`: the one folder Dibs opens (`data_dir::current`).
    fn bundle_folder(support: &tempfile::TempDir) -> PathBuf {
        support.path().join(crate::instance::config_identifier().expect("tauri.conf.json names the bundle id"))
    }

    // The one folder a seed may go into is the one Dibs opens, Tauri's for the bundle id. Any other
    // is refused, and the refusal names that one: a folder named nearly like it, and the folder
    // named for the bundle id before 0.5.1 — which the launch used to open instead while the history
    // had not been moved out of it, so a seed into the bundle id's own folder beside it was refused,
    // and one into the other would have been measured as an empty history.
    #[test]
    fn a_seed_into_any_folder_but_the_bundle_id_s_is_refused() {
        let support = support();
        let opens = bundle_folder(&support);
        let near_miss = support.path().join(format!("{}.other", opens.file_name().unwrap().to_string_lossy()));
        std::fs::create_dir(&near_miss).unwrap();
        let old = support.path().join(crate::bridge_0_5_0::OLD_BUNDLE_ID);
        std::fs::create_dir(&old).unwrap();
        assert_eq!(
            seed_target(&near_miss, (0, 0, 0), false, COMMIT),
            Err(SeedRefusal::NotWhatDibsOpens { opens: opens.clone() })
        );
        assert_eq!(
            seed_target(&old, (0, 0, 0), false, COMMIT),
            Err(SeedRefusal::NotWhatDibsOpens { opens: opens.clone() }),
            "a seed into 0.5.0's folder would be measured as an empty history"
        );
        std::fs::create_dir(&opens).unwrap();
        assert_eq!(seed_target(&opens, (0, 0, 0), false, COMMIT), Ok(()), "the folder Dibs opens was refused");
        // By its whole path: the same name, relative, is not that folder.
        let relative = Path::new("relative").join(opens.file_name().unwrap());
        assert_eq!(seed_target(&relative, (0, 0, 0), false, COMMIT), Err(SeedRefusal::NotAbsolute));
    }

    #[test]
    fn the_seeder_refuses_a_symlinked_folder() {
        let support = support();
        let real = support.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = bundle_folder(&support);
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert_eq!(seed_target(&link, (0, 0, 0), false, COMMIT), Err(SeedRefusal::Symlink));
    }

    // Review N4: a seeder built without git (a `git archive` tree, a source download) seeded for ten
    // minutes and wrote `"commit": ""`; the harness refused that history at its first launch, and the
    // seeder then refused it as not empty. It is refused before it writes anything.
    #[test]
    fn the_seeder_refuses_to_start_when_it_cannot_name_its_commit() {
        let support = support();
        let dir = bundle_folder(&support);
        std::fs::create_dir(&dir).unwrap();
        for commit in ["", " \n"] {
            assert_eq!(seed_target(&dir, (0, 0, 0), false, commit), Err(SeedRefusal::NoCommit), "{commit:?}");
        }
        assert_eq!(seed_target(&dir, (0, 0, 0), false, COMMIT), Ok(()));
    }

    /// A history in rollback-journal mode with the three tables and one note: `Store::open` would turn
    /// it to WAL (rewriting its header) and migrate it; a read-only count leaves every byte.
    fn old_history(dir: &Path) -> PathBuf {
        let db = dir.join("dibs.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode = DELETE;
             CREATE TABLE clips (id TEXT);
             CREATE TABLE notes (id TEXT);
             CREATE TABLE snippets (id TEXT);
             INSERT INTO notes VALUES ('n1');",
        )
        .unwrap();
        drop(conn);
        db
    }

    // Review M6: run by mistake against a real history, with Dibs quit, the seeder opened the history read-write —
    // WAL, and a migration if it was newer — and only then refused it.
    #[test]
    fn the_seeder_counts_a_history_without_writing_to_it() {
        let dir = tempfile::tempdir().unwrap();
        let db = old_history(dir.path());
        let before = std::fs::read(&db).unwrap();
        assert_eq!(history_counts(&db), Ok((0, 1, 0)));
        assert_eq!(std::fs::read(&db).unwrap(), before, "the count wrote to the history");
        assert!(!dir.path().join("dibs.db-wal").exists(), "the count opened a write-ahead log");
    }

    #[test]
    fn a_history_that_is_not_there_counts_as_empty_and_is_not_created() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        assert_eq!(history_counts(&db), Ok((0, 0, 0)));
        assert!(!db.exists());
    }
}
