//! What the file verbs ask of macOS, behind two seams so every verb is tested without a Mac:
//!
//! - [`FileShell`] — the AppKit, Quick Look and PDFKit calls (`platform/macos/file_ops.rs`):
//!   Quick Look in front of the panel, a PDF's text, which applications open a file, whether one
//!   is installed.
//! - [`Runner`] — the fixed programs: `/usr/bin/open`, `/usr/bin/ditto`, `/usr/sbin/diskutil`. A
//!   program and its arguments, never a shell, so a file named `$(rm -rf ~)` is a name and nothing
//!   else; `FakeRunner` records what would have run.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// An application a file can be opened with. Crosses IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct AppChoice {
    pub name: String,
    /// The bundle, as macOS found it. Sent back with the choice, and checked again: it must be
    /// one of the applications macOS lists for that file.
    pub path: String,
    /// The one a double-click uses.
    pub default: bool,
}

pub trait FileShell: Send + Sync {
    /// Quick Look `path`, in front of the panel — or, when it is already showing, show `path` in it.
    fn quick_look(&self, path: &Path) -> Result<(), String>;
    /// Put Quick Look away (⌘Y again, ⎋, the panel hiding).
    fn close_quick_look(&self) {}
    /// A PDF's text, at most `max_chars`, or `None` when it has none (a scan) or will not open.
    fn pdf_text(&self, path: &Path, max_chars: usize) -> Option<String>;
    /// The applications that can open `path`, its default first.
    fn apps_for(&self, path: &Path) -> Vec<AppChoice>;
    /// Whether an application with this bundle id is installed.
    fn installed(&self, bundle: &str) -> bool;
}

/// Starts a fixed program with arguments and says how it ended.
pub trait Runner: Send + Sync {
    /// Run to the end; `Ok` on exit status 0, else its stderr's first line.
    fn run(&self, program: &str, args: &[OsString]) -> Result<(), String>;
}

/// The real one: a process with nothing inherited but `PATH`, its stdin closed.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemRunner;

impl Runner for SystemRunner {
    fn run(&self, program: &str, args: &[OsString]) -> Result<(), String> {
        let out = std::process::Command::new(program)
            .args(args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| format!("could not start {program}: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            let err = String::from_utf8_lossy(&out.stderr);
            Err(err.lines().next().unwrap_or("it failed").trim().to_owned())
        }
    }
}

/// A shell for a machine with no Quick Look, no PDFKit and no applications: every verb that needs
/// one says so.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoShell;

impl FileShell for NoShell {
    fn quick_look(&self, _path: &Path) -> Result<(), String> {
        Err("Quick Look is not available here.".into())
    }
    fn pdf_text(&self, _path: &Path, _max_chars: usize) -> Option<String> {
        None
    }
    fn apps_for(&self, _path: &Path) -> Vec<AppChoice> {
        Vec::new()
    }
    fn installed(&self, _bundle: &str) -> bool {
        false
    }
}

/// Records every call, answers what it is told.
#[derive(Default)]
pub struct FakeShell {
    pub looked: Mutex<Vec<PathBuf>>,
    pub closed: std::sync::atomic::AtomicUsize,
    pub pdf: Option<String>,
    pub apps: Vec<AppChoice>,
    pub bundles: Vec<String>,
}

impl FileShell for FakeShell {
    fn quick_look(&self, path: &Path) -> Result<(), String> {
        self.looked.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(path.to_path_buf());
        Ok(())
    }
    fn close_quick_look(&self) {
        self.closed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    fn pdf_text(&self, _path: &Path, max_chars: usize) -> Option<String> {
        self.pdf.as_ref().map(|t| t.chars().take(max_chars).collect())
    }
    fn apps_for(&self, _path: &Path) -> Vec<AppChoice> {
        self.apps.clone()
    }
    fn installed(&self, bundle: &str) -> bool {
        self.bundles.iter().any(|b| b == bundle)
    }
}

/// Records what would have run; fails a program it is told to.
#[derive(Default)]
pub struct FakeRunner {
    pub ran: Mutex<Vec<(String, Vec<OsString>)>>,
    pub fail: Option<String>,
}

impl FakeRunner {
    pub fn ran(&self) -> Vec<(String, Vec<OsString>)> {
        self.ran.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }
}

impl Runner for FakeRunner {
    fn run(&self, program: &str, args: &[OsString]) -> Result<(), String> {
        self.ran.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((program.to_owned(), args.to_vec()));
        match &self.fail {
            Some(p) if p == program => Err("it failed".into()),
            _ => Ok(()),
        }
    }
}

/// Code editors, in the order one is preferred when several are installed.
pub const EDITORS: &[(&str, &str)] = &[
    ("com.microsoft.VSCode", "Visual Studio Code"),
    ("dev.zed.Zed", "Zed"),
    ("com.todesktop.230313mzl4w4u92", "Cursor"),
    ("com.sublimetext.4", "Sublime Text"),
    ("com.sublimetext.3", "Sublime Text"),
    ("com.barebones.bbedit", "BBEdit"),
    ("com.panic.Nova", "Nova"),
    ("com.macromates.TextMate", "TextMate"),
];

/// The editor to open things in: the first installed of [`EDITORS`].
pub fn editor(shell: &dyn FileShell) -> Option<(&'static str, &'static str)> {
    EDITORS.iter().copied().find(|(bundle, _)| shell.installed(bundle))
}
