//! The trail a normally-launched copy of Dibs leaves: a log file, and what a panic writes
//! into it.
//!
//! ## Why this exists
//!
//! Until now `tracing_subscriber::fmt()` wrote only to stdout, and every way the app is
//! actually launched — LaunchServices, the login item, `./run.sh` — discards stdout. So the
//! log a support question starts from did not exist: `docs/superpowers/CONTINUE-sync-and-
//! convergence.md` records that the one panel diagnostic anyone has read was obtained by
//! running the bundle's executable by hand with its output redirected. A crash left nothing
//! at all — not even the panic message, which the default hook prints to the same stderr.
//!
//! ## What is written, and where
//!
//! `~/Library/Logs/Dibs/dibs.log`, which is where Console.app's *Log Reports* looks, so a
//! user can find it without being told: the folder is the product's name ([`LOG_FOLDER`]). (Before
//! 0.5.0 the folder had the app's former name; those logs are left where they are.) Capped at [`LOG_CAP_BYTES`], rolled over to
//! `dibs.1.log` … `dibs.<KEEP>.log`, so a chatty week costs at most
//! `(LOG_KEEP + 1) × LOG_CAP_BYTES` and never grows without bound on a disk that is not ours.
//! Opened in append mode, never truncated: **the log of the session that crashed must survive
//! the launch after it**, which is the one launch where somebody goes looking.
//!
//! The file records what a *shipped* build logs ([`SHIPPED_FILTER`], `dibs_lib=info,warn`)
//! even in a debug build, whose terminal shows `debug` — see that constant for why. `RUST_LOG`
//! overrides both, deliberately, for someone who is debugging.
//!
//! ## What is never written (AGENTS.md §1.4)
//!
//! Clip content and secrets. The log is only as clean as its call sites, and the audit of
//! those is in this change's hand-back. The panic hook is the one place that prints text
//! nobody chose to log: Rust's own panic messages quote values. `unwrap()` on an `Err` prints
//! the error's `Debug`, `assert_eq!` prints both sides, and a char-boundary slice panic prints
//! the character it landed in — measured on rustc 1.96: *"end byte index 9 is not a char
//! boundary; it is inside 'é' (bytes 8..10 of string)"*; older toolchains printed up to 256
//! bytes of the string itself. In a clipboard manager the value is usually a clip. So the
//! message goes through [`redact`], which removes everything quoted, before it reaches disk.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

/// The live log's file name: the product's name in lower case, like the folder it is in. Up to
/// 0.4.1 it was the name before 0.5.1, in a folder of that name; no released build wrote that name
/// into `Logs/Dibs`, which is new in 0.5.0, so nothing has to find an old file name here.
pub const LOG_FILE: &str = "dibs.log";

/// Roll over past this size. At `info` a day of use is a few hundred lines, so this is weeks
/// of history and well under anything a user would notice on disk.
pub const LOG_CAP_BYTES: u64 = 4 * 1024 * 1024;

/// Rolled-over files kept beside the live one.
pub const LOG_KEEP: usize = 2;

/// The live log file of this process, once [`init_tracing`] has opened one.
static LIVE_LOG: OnceLock<PathBuf> = OnceLock::new();

/// Where this session is logging, or `None` when it has no file log.
pub fn live_log() -> Option<&'static Path> {
    LIVE_LOG.get().map(PathBuf::as_path)
}

/// The log's folder in `~/Library/Logs`: the product's name, `productName` in `tauri.conf.json`,
/// as 0.4.1's was its own (a test holds the two together).
pub const LOG_FOLDER: &str = "Dibs";

/// `~/Library/Logs/Dibs` ([`LOG_FOLDER`]), or `None` with no home to put it in.
///
/// Not `app_log_dir()`: that needs a running Tauri app, and the log has to exist before one
/// does — the single-instance handover and anything that fails in `setup` happen first. Nor its
/// folder: Tauri names that for the bundle identifier, `~/Library/Logs/com.ataiva.dibs`, which
/// nobody would recognise as this app's in Console or Finder.
pub fn default_log_dir(home: Option<&Path>) -> Option<PathBuf> {
    let home = home.filter(|h| h.is_absolute())?;
    Some(home.join("Library").join("Logs").join(LOG_FOLDER))
}

/// `dibs.log` for `n == 0`, else `dibs.<n>.log`.
pub fn rotated_path(dir: &Path, n: usize) -> PathBuf {
    if n == 0 {
        dir.join(LOG_FILE)
    } else {
        dir.join(format!("dibs.{n}.log"))
    }
}

/// An append-only log file that rolls over at a size cap.
///
/// A `MakeWriter` for `tracing_subscriber::fmt`, which formats each event into a buffer and
/// writes it with one call — so a rollover always happens between two events, never through
/// one. Unbuffered on purpose: a line that was logged before a crash is on disk, not in a
/// buffer that died with the process.
pub struct RotatingLog {
    dir: PathBuf,
    cap: u64,
    keep: usize,
    state: Mutex<Option<Open>>,
}

struct Open {
    file: File,
}

impl Open {
    /// Whether this handle is still the file at `path`.
    ///
    /// It stops being so when **another process** rolls the log over — and one always can:
    /// every second launch logs its startup line here before it hands off and exits
    /// (instance.rs). A handle kept past that writes the rest of this session into
    /// `dibs.1.log`, while About reveals `dibs.log` and the panic hook appends there.
    /// Also false when the folder was deleted, so the log starts again rather than writing
    /// into a file nobody can open.
    #[cfg(unix)]
    fn is_at(&self, path: &Path) -> bool {
        use std::os::unix::fs::MetadataExt;
        match (self.file.metadata(), std::fs::metadata(path)) {
            (Ok(ours), Ok(live)) => ours.dev() == live.dev() && ours.ino() == live.ino(),
            _ => false,
        }
    }

    #[cfg(not(unix))]
    fn is_at(&self, _path: &Path) -> bool {
        true
    }

    /// The file's real length — including what other processes appended, which a count of
    /// our own writes would miss.
    fn len(&self) -> u64 {
        self.file.metadata().map_or(0, |m| m.len())
    }
}

impl RotatingLog {
    /// Create the directory if need be, and open the live file for appending.
    pub fn open(dir: &Path, cap: u64, keep: usize) -> io::Result<Self> {
        crate::private_files::create_dir_all(dir)?;
        let open = open_append(&rotated_path(dir, 0))?;
        Ok(Self {
            dir: dir.to_path_buf(),
            cap,
            keep,
            state: Mutex::new(Some(open)),
        })
    }

    /// The live file — what the About panel reveals and what the panic hook appends to.
    pub fn path(&self) -> PathBuf {
        rotated_path(&self.dir, 0)
    }

    /// Two `stat`s per line on top of the write. At `info` that is a few hundred lines a
    /// day, and it is what keeps the file About reveals the one this session is writing.
    fn append(&self, buf: &[u8]) -> io::Result<usize> {
        // A poisoned lock means a write panicked; the file handle is still fine.
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let live = self.path();
        if state.as_ref().is_some_and(|open| !open.is_at(&live)) {
            *state = None;
        }
        if state.is_none() {
            // The folder may be what went missing.
            crate::private_files::create_dir_all(&self.dir)?;
            *state = Some(open_append(&live)?);
        }
        let needs_rollover = state.as_ref().is_some_and(|open| {
            let len = open.len();
            len > 0 && len + buf.len() as u64 > self.cap
        });
        if needs_rollover {
            // Dropped first, so the rename below moves a closed file.
            *state = None;
            self.roll_over();
            *state = Some(open_append(&live)?);
        }
        let open = state.as_mut().expect("opened just above");
        open.file.write(buf)
    }

    /// `dibs.<keep-1>.log` → `dibs.<keep>.log` … `dibs.log` → `dibs.1.log`.
    ///
    /// Errors are ignored one by one: a rename that fails leaves a file a little larger than
    /// the cap, which is a better outcome than losing the line that triggered it.
    fn roll_over(&self) {
        let _ = std::fs::remove_file(rotated_path(&self.dir, self.keep));
        for n in (0..self.keep).rev() {
            let _ = std::fs::rename(rotated_path(&self.dir, n), rotated_path(&self.dir, n + 1));
        }
    }
}

fn open_append(path: &Path) -> io::Result<Open> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    // Owner-only: it is a record of what this user did, on a machine that may have others.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    Ok(Open {
        file: options.open(path)?,
    })
}

impl io::Write for &RotatingLog {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.append(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for RotatingLog {
    type Writer = &'a RotatingLog;

    fn make_writer(&'a self) -> Self::Writer {
        self
    }
}

/// What every log file records unless `RUST_LOG` says otherwise: what a shipped build logs.
///
/// Deliberately **not** the terminal's filter. A debug build prints `dibs_lib=debug` to
/// stdout, and the signed build used day to day is a debug build (`tauri build --debug`,
/// `scripts/dev-bundle.sh`), so a file that inherited it would write to disk exactly what
/// `lib.rs`'s comment on its default filter keeps out of a shipped build: the AI layer's request
/// specs at debug (redacted, but `redacted_url` keeps a URL's path) and the ignore pattern a clip
/// just matched (`capture/pipeline.rs`). `lib.rs` uses this for its release arm too, so the two
/// cannot drift.
pub const SHIPPED_FILTER: &str = "dibs_lib=info,warn";

/// `RUST_LOG` when it parses, else `default` — the rule `EnvFilter::try_from_default_env` had,
/// with the variable passed in so a test does not depend on the environment it runs in.
fn filter(rust_log: Option<&str>, default: &str) -> tracing_subscriber::EnvFilter {
    rust_log
        .and_then(|directives| tracing_subscriber::EnvFilter::try_new(directives).ok())
        .unwrap_or_else(|| tracing_subscriber::EnvFilter::new(default))
}

/// The subscriber: the terminal under `terminal_default`, the file (when there is one) under
/// [`SHIPPED_FILTER`], and `RUST_LOG` overriding both.
fn layered<W>(
    rust_log: Option<&str>,
    terminal_default: &str,
    log: Option<RotatingLog>,
    terminal: W,
) -> impl tracing::Subscriber + Send + Sync + 'static
where
    W: for<'a> tracing_subscriber::fmt::MakeWriter<'a> + Send + Sync + 'static,
{
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::Layer;

    let file_layer = log.map(|log| {
        tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(log)
            .with_filter(filter(rust_log, SHIPPED_FILTER))
    });
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(terminal)
                .with_filter(filter(rust_log, terminal_default)),
        )
        .with(file_layer)
}

/// Install the global subscriber: stdout as before, plus the file in `dir` when it opens.
///
/// Returns the live log file's path, or `None` when there is no file log this session — in
/// which case the About panel draws no "Reveal" control, because it would reveal nothing.
pub fn init_tracing(terminal_default: &str, dir: Option<&Path>) -> Option<PathBuf> {
    use tracing_subscriber::util::SubscriberInitExt;

    let (log, failure) = match dir.map(|dir| (dir, RotatingLog::open(dir, LOG_CAP_BYTES, LOG_KEEP))) {
        Some((_, Ok(log))) => (Some(log), None),
        Some((dir, Err(e))) => (None, Some(format!("{}: {e}", dir.display()))),
        None => (None, Some("no home directory".to_string())),
    };
    let path = log.as_ref().map(RotatingLog::path);

    let rust_log = std::env::var("RUST_LOG").ok();
    layered(rust_log.as_deref(), terminal_default, log, std::io::stdout).init();

    if let Some(failure) = failure {
        // Not fatal: a copy that cannot write its log should still capture. Said here, where
        // the only reader is a terminal, because there is nowhere better to say it.
        tracing::warn!("no log file this session ({failure}); logging to stdout only");
    }
    if let Some(path) = &path {
        let _ = LIVE_LOG.set(path.clone());
    }
    path
}

/// The facts a panic report is built from, taken off the hook's `PanicHookInfo`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PanicFacts {
    pub message: Option<String>,
    pub location: Option<String>,
    pub thread: Option<String>,
}

impl PanicFacts {
    pub fn from_hook(info: &std::panic::PanicHookInfo<'_>) -> Self {
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned());
        Self {
            message,
            location: info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column())),
            thread: std::thread::current().name().map(str::to_string),
        }
    }
}

/// One panic, as it is written to the log. Pure, so its shape is a test.
///
/// The message is [`redact`]ed; everything else is metadata about the code, not the user.
pub fn panic_report(facts: &PanicFacts, build: &str, when: &str, pid: u32, backtrace: &str) -> String {
    let message = facts
        .message
        .as_deref()
        .map(redact)
        .unwrap_or_else(|| "(a panic payload that is not text)".to_string());
    let mut report = String::new();
    report.push_str(&format!("──── Dibs panicked ──── {when}\n"));
    report.push_str(&format!("build:     {build}\n"));
    report.push_str(&format!("pid:       {pid}\n"));
    report.push_str(&format!(
        "thread:    {}\n",
        facts.thread.as_deref().unwrap_or("(unnamed)")
    ));
    report.push_str(&format!(
        "location:  {}\n",
        facts.location.as_deref().unwrap_or("(unknown)")
    ));
    report.push_str(&format!("message:   {message}\n"));
    report.push_str("backtrace:\n");
    report.push_str(backtrace.trim_end());
    report.push_str("\n──── end of panic ────\n");
    report
}

/// Replace every quoted span in a panic message with its length.
///
/// What std quotes is what it is printing *a value*: `"…"` in a `Debug` string, `'é'` in a
/// `Debug` char, and `` of `…` `` in a slice panic on toolchains before 1.96 — and the one value
/// it prints unquoted, a list of integers, goes through [`collapse_number_lists`]. In this app any
/// of those can be a clip. The shape
/// of the message survives — which index, which bounds, which call — and that is what a bug
/// report needs; the value is what §1.4 forbids. An unclosed quote redacts to the end rather
/// than guessing where the value stopped.
pub fn redact(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    let mut rest = message;
    while let Some(start) = rest.find(['`', '"', '\'']) {
        let quote = rest[start..].chars().next().expect("found above");
        let body = &rest[start + 1..];
        // An apostrophe in prose ("can't") is not a char literal. Only a short, space-free
        // body closed by another `'` is taken for one.
        if quote == '\'' {
            let looks_like_char = body
                .find('\'')
                .is_some_and(|end| end > 0 && end <= 12 && !body[..end].contains(char::is_whitespace));
            if !looks_like_char {
                out.push_str(&rest[..start + 1]);
                rest = body;
                continue;
            }
        }
        out.push_str(&rest[..start]);
        match find_closing(body, quote) {
            // std's own vocabulary, which is code rather than a value. Without these the
            // commonest panic in any Rust program reads "called ‹16 bytes redacted› on an
            // ‹3 bytes redacted› value".
            Some(end) if quote == '`' && STD_WORDS.contains(&&body[..end]) => {
                out.push_str(&rest[start..start + end + 2]);
                rest = &body[end + 1..];
            }
            Some(end) => {
                out.push_str(&format!("‹{} bytes redacted›", end));
                rest = &body[end + 1..];
            }
            None => {
                out.push_str(&format!("‹{} bytes redacted›", body.len()));
                rest = "";
            }
        }
    }
    out.push_str(rest);
    collapse_number_lists(&out)
}

/// `[104, 117, 110]` → `‹3 numbers redacted›`, in the `{:?}` or the `{:#?}` layout.
///
/// That is what a `Vec<u8>` of clip bytes looks like in `Debug` — `String::from_utf8(clip)
/// .unwrap()` prints `FromUtf8Error { bytes: [104, 117, …] }` — and it carries no quote for the
/// pass above to find. Only a bracket holding nothing but comma-separated integers is taken for
/// one, so `[3..5]`, `[a, b]` and `[]` keep their text.
fn collapse_number_lists(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let body = &rest[open + 1..];
        match number_list(body) {
            Some((count, consumed)) => {
                out.push_str(&format!("‹{count} numbers redacted›"));
                rest = &body[consumed..];
            }
            None => {
                out.push('[');
                rest = body;
            }
        }
    }
    out.push_str(rest);
    out
}

/// When `body` — what follows a `[` — is integers separated by commas and closed by `]`
/// (a trailing comma allowed, as `{:#?}` writes one), how many, and how many bytes up to and
/// including the `]`.
fn number_list(body: &str) -> Option<(usize, usize)> {
    let bytes = body.as_bytes();
    let skip_space = |mut i: usize| {
        while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        i
    };
    let mut i = 0;
    let mut count = 0;
    loop {
        i = skip_space(i);
        if count > 0 && bytes.get(i) == Some(&b']') {
            return Some((count, i + 1));
        }
        if bytes.get(i) == Some(&b'-') {
            i += 1;
        }
        let digits = i;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if i == digits {
            return None;
        }
        count += 1;
        i = skip_space(i);
        match bytes.get(i) {
            Some(b',') => i += 1,
            Some(b']') => return Some((count, i + 1)),
            _ => return None,
        }
    }
}

/// Backticked spans in std's panic messages that are std's words, not the program's values.
const STD_WORDS: &[&str] = &[
    "Result::unwrap()",
    "Result::unwrap_err()",
    "Result::expect()",
    "Option::unwrap()",
    "Option::expect()",
    "Err",
    "Ok",
    "None",
    "Some",
    "left == right",
    "left != right",
];

/// The byte offset of the quote that closes a span, skipping `\`-escaped ones inside `"…"`.
fn find_closing(body: &str, quote: char) -> Option<usize> {
    let mut escaped = false;
    for (i, c) in body.char_indices() {
        if escaped {
            escaped = false;
        } else if c == '\\' && quote != '`' {
            escaped = true;
        } else if c == quote {
            return Some(i);
        }
    }
    None
}

/// Write a report to the log file, independently of the tracing writer.
///
/// A fresh append handle rather than `tracing::error!`, because a panic can happen *inside*
/// the tracing writer while it holds its lock, and a hook that logged through it would
/// deadlock the panicking thread instead of reporting it.
pub fn append_report(log_file: &Path, report: &str) -> io::Result<()> {
    let mut open = open_append(log_file)?;
    open.file.write_all(report.as_bytes())
}

/// Write every panic to the log before the default hook runs.
///
/// Before, not instead: the default hook's stderr output is still what a developer sees in
/// the terminal under `./run.sh dev`. The capture poller catches a panicking iteration and
/// carries on, and this still records it — a panic that did not take the app down is exactly
/// the one nobody would otherwise know happened.
pub fn install_panic_hook(log_file: PathBuf, build: String) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let facts = PanicFacts::from_hook(info);
        let backtrace = std::backtrace::Backtrace::force_capture().to_string();
        let report = panic_report(&facts, &build, &now(), std::process::id(), &backtrace);
        // Nothing to do with a failure here: this *is* the error path.
        let _ = append_report(&log_file, &report);
        previous(info);
    }));
}

/// The environment variable that asks for [`panic_probe`].
pub const PANIC_PROBE_VAR: &str = "DIBS_PANIC_ON_START";

/// `DIBS_PANIC_ON_START=1`: panic once, on a thread of its own, as
/// the app starts.
///
/// The only way to watch [`install_panic_hook`] work in the real app, which has no panic a
/// user can reach on purpose — so without it "a panic leaves a report" is verifiable only in
/// `tests/panic_log.rs`. The thread dies and the app carries on starting, so it costs nothing
/// to try. Its message quotes a value, as std's own panics do, so the report also shows the
/// redaction working: the log must carry `‹N bytes redacted›`, never the value.
///
/// Debug builds only, and the signed bundle used day to day is one (`tauri build --debug`).
/// A shipped build would survive it — the release profile keeps `panic = "unwind"`
/// (`Cargo.toml`, for the poller's `catch_unwind`), so only the probe's own thread dies — but a
/// shipped build carries no switches whose only purpose is a test.
pub fn panic_probe(requested: bool) -> Option<std::thread::JoinHandle<()>> {
    if !(cfg!(debug_assertions) && requested) {
        return None;
    }
    std::thread::Builder::new()
        .name("dibs-panic-probe".into())
        .spawn(|| {
            let value = "a value the log must not contain";
            panic!("{PANIC_PROBE_VAR} asked for this panic: {value:?}");
        })
        .ok()
}

/// Now, in the same RFC 3339 form as the tracing lines around the report.
fn now() -> String {
    use tracing_subscriber::fmt::time::FormatTime;
    let mut out = String::new();
    let _ = tracing_subscriber::fmt::time::SystemTime
        .format_time(&mut tracing_subscriber::fmt::format::Writer::new(&mut out));
    out
}

/// The log file, managed for the About panel's "Reveal log in Finder".
///
/// Managed only when the file log actually opened, so `app_info` reports no path and the
/// panel draws no control in a session that has nothing to reveal (AGENTS.md §1.1).
pub struct LogFile {
    pub path: PathBuf,
    pub bundles: std::sync::Arc<dyn crate::platform::Bundles>,
}

impl LogFile {
    /// Show the live log, selected, in Finder.
    pub fn reveal(&self) -> crate::platform::Result<()> {
        self.bundles.reveal(&self.path)
    }
}

/// Capturing `tracing` output in a unit test — without the flake.
///
/// ## The flake
///
/// tracing-core caches, per callsite and for the whole process, whether any subscriber wants
/// it, and recomputes the max level only when a dispatcher registers (tracing-core 0.1.36
/// `callsite.rs:407-421`, `:484-506`). While at most one dispatcher is registered, a callsite's
/// **first** hit takes its interest from *the hitting thread's* default (`callsite.rs:544-549`,
/// `Rebuilder::JustOne`) — and a test thread with no subscriber has the no-op one, which caches
/// `never`. So a test capturing a `warn!` lost it whenever another test, on a thread with no
/// subscriber, reached the same `warn!` first. `capture/filter.rs`'s unparseable-pattern test
/// failed that way in a full suite: another filter test reaches the same warning.
///
/// ## The cure
///
/// One global subscriber, installed once per test binary before any capture, interested in
/// every callsite at every level and keeping nothing ([`always_listening`]). Every rebuild then
/// combines its `always` with whatever a test's own subscriber says — `always` with anything is
/// at least `sometimes`, which defers to the thread's current subscriber — so no callsite can
/// be cached as `never`, and the max level stays TRACE. Each test still captures through a
/// subscriber scoped to its own thread, so tests never see each other's lines.
#[cfg(test)]
pub(crate) mod test_logs {
    use std::sync::{Arc, Mutex, Once};
    use tracing::level_filters::LevelFilter;
    use tracing::span::{Attributes, Id, Record};
    use tracing::subscriber::Interest;
    use tracing::{Event, Metadata, Subscriber};

    /// Wants everything, keeps nothing.
    struct Listening;

    impl Subscriber for Listening {
        fn register_callsite(&self, _: &'static Metadata<'static>) -> Interest {
            Interest::always()
        }
        fn enabled(&self, _: &Metadata<'_>) -> bool {
            true
        }
        fn max_level_hint(&self) -> Option<LevelFilter> {
            Some(LevelFilter::TRACE)
        }
        fn new_span(&self, _: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }
        fn record(&self, _: &Id, _: &Record<'_>) {}
        fn record_follows_from(&self, _: &Id, _: &Id) {}
        fn event(&self, _: &Event<'_>) {}
        fn enter(&self, _: &Id) {}
        fn exit(&self, _: &Id) {}
    }

    /// Install [`Listening`] as the global default, once. Every capture calls this first.
    pub(crate) fn always_listening() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            tracing::subscriber::set_global_default(Listening)
                .expect("no other test in this binary sets a global subscriber");
        });
    }

    /// What one test's subscriber wrote.
    #[derive(Clone, Default)]
    pub(crate) struct CapturedLogs(Arc<Mutex<Vec<u8>>>);

    impl CapturedLogs {
        pub(crate) fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
        }
    }

    impl std::io::Write for CapturedLogs {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for CapturedLogs {
        type Writer = Self;
        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    /// Capture this thread's lines at `level` and above until the guard drops — for an async
    /// test on a current-thread runtime, where the closure form cannot span an `.await`.
    pub(crate) fn capture_until_dropped(
        level: tracing::Level,
    ) -> (CapturedLogs, tracing::subscriber::DefaultGuard) {
        always_listening();
        let logs = CapturedLogs::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(logs.clone())
            .with_max_level(level)
            .with_ansi(false)
            .finish();
        let guard = tracing::subscriber::set_default(subscriber);
        (logs, guard)
    }

    /// Run `f`, capturing what this thread logs at `level` and above.
    pub(crate) fn capture<T>(level: tracing::Level, f: impl FnOnce() -> T) -> (T, String) {
        let (logs, guard) = capture_until_dropped(level);
        let value = f();
        drop(guard);
        (value, logs.text())
    }

    /// The flake itself, made deterministic: while a capture is in place, another thread — with
    /// no subscriber — reaches the callsite first. Without the global listener that thread's
    /// no-op default cached the callsite as `never` for the whole process, and the capture
    /// missed its own line: run alone, every time; in a full suite, whenever no other test's
    /// subscriber happened to be registered at that moment.
    #[test]
    fn a_line_is_captured_though_another_thread_reached_its_callsite_first() {
        fn emit() {
            tracing::warn!("one callsite, reached from two threads");
        }
        let ((), text) = capture(tracing::Level::WARN, || {
            std::thread::spawn(emit).join().expect("the other thread");
            emit();
        });
        assert_eq!(
            text.matches("one callsite, reached from two threads").count(),
            1,
            "missed, or the other thread's line leaked in: {text:?}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 0.5.0: the folder is the product's name, as it was before; the folder from before 0.5.0
    /// keeps its logs. A relationship with `tauri.conf.json`, so the next rename cannot leave the
    /// logs in a folder named for the last one.
    #[test]
    fn the_log_folder_is_named_for_the_product() {
        let conf: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let product = conf["productName"].as_str().expect("productName");
        assert_eq!(LOG_FOLDER, product);
        let dir = default_log_dir(Some(Path::new("/Users/me"))).expect("a folder");
        assert_eq!(dir.file_name().and_then(|n| n.to_str()), Some(product));
        assert_eq!(dir.parent(), Some(Path::new("/Users/me/Library/Logs")));
    }

    /// 0.5.0: the log file is the product's name too, `dibs.log`, and so is every rollover, so a
    /// bug report a user attaches says which app wrote it. The regression it catches is a rename
    /// that moves the live file and leaves the rollovers on the old stem, which About's "Reveal
    /// log" would then show beside files it never mentions.
    #[test]
    fn the_log_and_its_rollovers_are_named_for_the_product() {
        let stem = LOG_FOLDER.to_lowercase();
        let dir = Path::new("/Users/me/Library/Logs/Dibs");
        assert_eq!(LOG_FILE, format!("{stem}.log"));
        assert_eq!(rotated_path(dir, 0), dir.join(format!("{stem}.log")));
        for n in 1..=LOG_KEEP {
            assert_eq!(rotated_path(dir, n), dir.join(format!("{stem}.{n}.log")));
        }
    }

    /// `brew uninstall --zap` names the folder too, by the same name, or it leaves the log of a
    /// user who believes the app gone. And no other log folder: it named 0.4.1's as well, under
    /// the product name before 0.5.0, and Homebrew's catalogue has an unrelated app of that name
    /// whose logs, on a case-insensitive volume, the default, are that same folder, so zap
    /// trashed them whole (review S1). The equality below is the whole check: any second folder,
    /// in any case, fails it. 0.4.1's log is left to the user (docs/distribution.md).
    #[test]
    fn the_casks_zap_names_the_log_folder_and_no_other() {
        let cask = include_str!("../../packaging/homebrew/Casks/dibs.rb");
        let zap = &cask[cask.find("zap trash:").expect("the cask has a zap")..];
        let logs: Vec<&str> = zap
            .lines()
            .filter_map(|line| line.trim().strip_prefix("\"~/Library/Logs/")?.split('"').next())
            .collect();
        assert_eq!(logs, [LOG_FOLDER], "the zap leaves the log folder, or names another app's");
    }

    #[test]
    fn the_log_lives_where_console_looks_for_a_users_logs() {
        assert_eq!(
            default_log_dir(Some(Path::new("/Users/me"))),
            Some(PathBuf::from("/Users/me/Library/Logs/Dibs"))
        );
        // A relative HOME would put the log wherever the app happened to start.
        assert_eq!(default_log_dir(Some(Path::new("me"))), None);
        assert_eq!(default_log_dir(None), None);
    }

    /// The launch after a crash is the one where somebody reads the log, so opening it must
    /// never cost the previous session's lines.
    #[test]
    fn reopening_the_log_keeps_the_previous_sessions_lines() {
        let dir = tempfile::tempdir().expect("temp dir");
        {
            let log = RotatingLog::open(dir.path(), 1024, 2).expect("open");
            (&log).write_all(b"the session that crashed\n").expect("write");
        }
        let log = RotatingLog::open(dir.path(), 1024, 2).expect("reopen");
        (&log).write_all(b"the next launch\n").expect("write");

        let text = std::fs::read_to_string(log.path()).expect("read");
        assert_eq!(text, "the session that crashed\nthe next launch\n");
    }

    /// The cap is a promise about someone else's disk: the newest lines are in the live file,
    /// the oldest are gone, and nothing beyond `keep` rolled files exists.
    #[test]
    fn a_log_at_its_cap_rolls_over_and_keeps_only_the_newest_files() {
        let dir = tempfile::tempdir().expect("temp dir");
        let log = RotatingLog::open(dir.path(), 100, 2).expect("open");
        for n in 0..40 {
            (&log)
                .write_all(format!("line {n:02} padded to thirty bytes\n").as_bytes())
                .expect("write");
        }

        let live = std::fs::read_to_string(rotated_path(dir.path(), 0)).expect("live");
        assert!(live.ends_with("line 39 padded to thirty bytes\n"), "{live}");
        assert!(rotated_path(dir.path(), 1).exists());
        assert!(rotated_path(dir.path(), 2).exists());
        assert!(!rotated_path(dir.path(), 3).exists(), "kept more than asked");

        let total: u64 = (0..=2)
            .map(|n| std::fs::metadata(rotated_path(dir.path(), n)).map_or(0, |m| m.len()))
            .sum();
        assert!(total <= 3 * 100, "{total} bytes on disk for a 3 × 100 byte budget");
        let oldest = std::fs::read_to_string(rotated_path(dir.path(), 2)).expect("oldest");
        assert!(!oldest.contains("line 00"), "the oldest line survived: {oldest}");
    }

    /// One event larger than the cap is still written — losing the line that explains a crash
    /// to honour a size limit would be the wrong way round.
    #[test]
    fn an_event_larger_than_the_cap_is_written_rather_than_dropped() {
        let dir = tempfile::tempdir().expect("temp dir");
        let log = RotatingLog::open(dir.path(), 10, 1).expect("open");
        (&log).write_all(b"this line is longer than ten bytes\n").expect("write");
        let live = std::fs::read_to_string(log.path()).expect("live");
        assert_eq!(live, "this line is longer than ten bytes\n");
    }

    /// Two processes write this file: the running copy, and every second launch, which logs
    /// its startup line before it hands off and exits (instance.rs). When that line is the one
    /// that crosses the cap, the *second* process renames the file — and a running process
    /// that kept its handle went on writing its session into `dibs.1.log`, while About
    /// revealed `dibs.log` and the panic hook appended there: one session's evidence split
    /// across two files, with the live one missing it.
    #[test]
    fn a_log_rolled_over_by_another_process_is_followed_to_the_new_live_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let running = RotatingLog::open(dir.path(), 100, 2).expect("open");
        (&running).write_all(b"running, before\n").expect("write");

        // Opened after the running process has written, as a real second launch is.
        let second_launch = RotatingLog::open(dir.path(), 100, 2).expect("open");
        (&second_launch).write_all(&[b'x'; 99]).expect("write");
        (&running).write_all(b"running, after\n").expect("write");

        let live = std::fs::read_to_string(rotated_path(dir.path(), 0)).expect("live");
        assert!(live.contains("running, after"), "the running process wrote elsewhere: {live:?}");
        let everything: String = (0..=2)
            .filter_map(|n| std::fs::read_to_string(rotated_path(dir.path(), n)).ok())
            .collect();
        assert!(everything.contains("running, before"), "a line was lost: {everything:?}");
        assert!(everything.contains(&"x".repeat(99)), "a line was lost: {everything:?}");
    }

    /// Deleting `~/Library/Logs/Dibs` to clear it is a reasonable thing to do. Logging then
    /// starts again in a new file, instead of going on into one nobody can open.
    #[test]
    fn a_log_folder_deleted_while_running_is_recreated() {
        let dir = tempfile::tempdir().expect("temp dir");
        let folder = dir.path().join(LOG_FOLDER);
        let log = RotatingLog::open(&folder, 1024, 1).expect("open");
        (&log).write_all(b"before\n").expect("write");

        std::fs::remove_dir_all(&folder).expect("delete the folder");
        (&log).write_all(b"after\n").expect("write");

        let live = std::fs::read_to_string(log.path()).expect("the log was recreated");
        assert_eq!(live, "after\n");
    }

    #[test]
    #[cfg(unix)]
    fn the_log_is_readable_by_its_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("temp dir");
        let log = RotatingLog::open(dir.path(), 1024, 1).expect("open");
        let mode = std::fs::metadata(log.path()).expect("stat").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    /// The folder too, not only the file: `~/Library/Logs` is 0755, so a 0755 `Dibs/`
    /// under it lists the log's name and size to every account on the Mac. It is made by
    /// `private_files::create_dir_all`, the one place the app's directories come from.
    #[test]
    fn the_log_folder_is_listable_by_its_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().expect("temp dir");
        crate::private_files::assert_the_default_would_be_loose(root.path());
        let dir = root.path().join("Logs").join(LOG_FOLDER);
        let _log = RotatingLog::open(&dir, 1024, 1).expect("open");
        let mode = std::fs::metadata(&dir).expect("stat").permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "the log folder came out {:o}", mode & 0o777);
    }

    /// Both message shapes std has used for a char-boundary panic, and `unwrap()` on an error
    /// that carries a value. In a clipboard manager the value is somebody's clip.
    #[test]
    fn a_panic_message_keeps_its_shape_and_loses_every_quoted_value() {
        let std_slice_panic = "byte index 5 is not a char boundary; it is inside 'é' \
             (bytes 4..6) of `my password is hunter2é and more`";
        let redacted = redact(std_slice_panic);
        assert!(!redacted.contains("hunter2"), "{redacted}");
        assert!(!redacted.contains('é'), "{redacted}");
        assert!(redacted.starts_with("byte index 5 is not a char boundary; it is inside ‹"));
        assert!(redacted.contains("(bytes 4..6) of ‹"), "{redacted}");

        let unwrap_panic = r#"called `Result::unwrap()` on an `Err` value: Parse("sk-live-123 \"quoted\" tail")"#;
        let redacted = redact(unwrap_panic);
        assert!(!redacted.contains("sk-live-123"), "{redacted}");
        assert!(!redacted.contains("tail"), "an escaped quote ended the span early: {redacted}");
        assert!(redacted.contains("Parse("), "{redacted}");
        // std's own words are code, not values, and survive.
        assert!(
            redacted.starts_with("called `Result::unwrap()` on an `Err` value: Parse(‹"),
            "{redacted}"
        );

        // Prose apostrophes are not char literals, and a message with nothing quoted is untouched.
        assert_eq!(redact("can't open the store's file"), "can't open the store's file");
        assert_eq!(
            redact("index out of bounds: the len is 3 but the index is 7"),
            "index out of bounds: the len is 3 but the index is 7"
        );
        // An unclosed quote redacts to the end rather than guessing.
        assert!(!redact("value: \"secret that never ends").contains("secret"));
    }

    /// `String::from_utf8(clip).unwrap()` prints a clip with no quotes at all:
    /// `FromUtf8Error { bytes: [104, 117, …] }` is every byte of it, in decimal, and a
    /// quote-based redactor walks straight past it. So a list made only of integers is collapsed
    /// to its length, in either `Debug` layout, and the rest of the message keeps its shape.
    #[test]
    fn a_list_of_numbers_in_a_panic_message_is_collapsed_to_its_length() {
        let mut invalid = b"hunter2".to_vec();
        invalid.push(0xff);
        let error = String::from_utf8(invalid).unwrap_err();

        let flat = redact(&format!("called `Result::unwrap()` on an `Err` value: {error:?}"));
        assert!(!flat.contains("104"), "{flat}");
        assert!(flat.contains("bytes: ‹8 numbers redacted›"), "{flat}");
        assert!(flat.contains("valid_up_to: 7"), "the shape did not survive: {flat}");

        let pretty = redact(&format!("{error:#?}"));
        assert!(!pretty.contains("104"), "{pretty}");
        assert!(pretty.contains("‹8 numbers redacted›"), "{pretty}");

        // Brackets that hold anything but a list of integers are not a value of this kind.
        for untouched in ["a range [3..5] of [a, b]", "[] is empty", "index [x]"] {
            assert_eq!(redact(untouched), untouched);
        }
    }

    #[test]
    fn a_panic_report_names_the_build_the_place_and_the_redacted_message() {
        let facts = PanicFacts {
            message: Some("bad clip \"top secret\"".to_string()),
            location: Some("src/capture/pipeline.rs:120:9".to_string()),
            thread: Some("tokio-runtime-worker".to_string()),
        };
        let report = panic_report(
            &facts,
            "build 00042 · 9f3c1ab",
            "2026-10-13T10:00:00Z",
            4242,
            "   0: dibs_lib::capture::pipeline::capture_once\n",
        );
        for expected in [
            "build 00042 · 9f3c1ab",
            "2026-10-13T10:00:00Z",
            "4242",
            "tokio-runtime-worker",
            "src/capture/pipeline.rs:120:9",
            "bad clip ‹",
            "dibs_lib::capture::pipeline::capture_once",
        ] {
            assert!(report.contains(expected), "missing {expected:?} in:\n{report}");
        }
        assert!(!report.contains("top secret"), "{report}");
    }

    /// The signed build the user runs every day is a *debug* build (`tauri build --debug`), so
    /// a file that inherited the terminal's `dibs_lib=debug` would put on disk the debug lines
    /// `lib.rs` keeps out of a shipped build — the AI layer's request specs, the ignore pattern a
    /// clip just matched. The file logs what a shipped build logs; `RUST_LOG` is the one way to
    /// widen it, on purpose, for someone who is debugging.
    #[test]
    fn the_file_logs_what_a_shipped_build_logs_whatever_the_terminal_shows() {
        // Its own subscriber, because the layered filters are what is under test — so only the
        // global listener, which keeps another thread from caching these callsites as unwanted.
        test_logs::always_listening();
        let dir = tempfile::tempdir().expect("temp dir");
        let log = RotatingLog::open(dir.path(), 1 << 20, 1).expect("open");
        let path = log.path();
        let subscriber = layered(None, "dibs_lib=debug,warn", Some(log), std::io::sink);
        tracing::subscriber::with_default(subscriber, || {
            tracing::debug!("a developer's debug line");
            tracing::info!("an info line");
        });
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("an info line"), "{text}");
        assert!(!text.contains("a developer's debug line"), "{text}");

        let dir = tempfile::tempdir().expect("temp dir");
        let log = RotatingLog::open(dir.path(), 1 << 20, 1).expect("open");
        let path = log.path();
        let subscriber = layered(Some("dibs_lib=debug"), SHIPPED_FILTER, Some(log), std::io::sink);
        tracing::subscriber::with_default(subscriber, || {
            tracing::debug!("asked for with RUST_LOG");
        });
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("asked for with RUST_LOG"), "{text}");
    }

    /// The probe is how anyone sees the panic hook work in the real app, which has no panic a
    /// user can reach on purpose. One that quietly did nothing would read as "the hook wrote
    /// nothing", which is the failure it exists to rule out. And unasked, it must do nothing.
    #[test]
    fn the_panic_probe_panics_on_its_own_thread_only_when_asked() {
        assert!(panic_probe(false).is_none());
        let probe = panic_probe(true).expect("a debug build runs the probe");
        assert_eq!(probe.thread().name(), Some("dibs-panic-probe"));
        assert!(probe.join().is_err(), "the probe thread did not panic");
    }

    #[test]
    fn a_report_is_appended_after_what_the_log_already_held() {
        let dir = tempfile::tempdir().expect("temp dir");
        let log = RotatingLog::open(dir.path(), 1024, 1).expect("open");
        (&log).write_all(b"INFO the last thing before the panic\n").expect("write");
        append_report(&log.path(), "──── Dibs panicked ────\n").expect("append");
        let text = std::fs::read_to_string(log.path()).expect("read");
        assert_eq!(
            text,
            "INFO the last thing before the panic\n──── Dibs panicked ────\n"
        );
    }

    /// Properties over generated panic messages, run by every `cargo test`. The `redact` fuzz
    /// target in `src-tauri/fuzz/` holds the same claim for longer, with real panics too.
    mod properties {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn no_value_std_quotes_survives_redaction(before in any::<String>(), after in any::<String>()) {
                // §1.4: a panic message prints values, and a value here can be a clip. The marker
                // is the clip's; wherever it sits in the value, the report must not carry it.
                let value = format!("{before}MARKER{after}");
                for message in [
                    format!("called `Result::unwrap()` on an `Err` value: {value:?}"),
                    format!("assertion `left == right` failed\n  left: {value:?}\n right: {:?}", after),
                    format!("{:#?}", (value.as_str(), [&value])),
                ] {
                    let redacted = redact(&message);
                    prop_assert!(!redacted.contains("MARKER"), "{:?} → {:?}", message, redacted);
                }
            }
        }
    }
}
