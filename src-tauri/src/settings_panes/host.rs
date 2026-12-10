//! What only the Mac can answer, behind one seam: `platform/macos/system_settings.rs` is the
//! real one, [`super::fake::FakeHost`] the tests'.
//!
//! The trait is the feature's own rather than `platform::mod`'s, as `recall::ocr::Recognizer` is:
//! nothing else asks these questions.

use super::facts::Facts;

/// Where ↵ goes. Made only by [`super::SettingsPanes`] from its own catalogue — never from text
/// the webview sent — so the host is handed a URL Rust wrote or a path Rust found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenTarget {
    /// `x-apple.systempreferences:<bundle>[?<anchor>]` ([`super::ids::settings_url`]).
    Url(String),
    /// A third-party `.prefPane`, opened as a file with System Settings.
    PrefPane(std::path::PathBuf),
}

pub trait SettingsHost: Send + Sync {
    /// The best of `available` localizations for this user, chosen the way macOS chooses —
    /// `+[NSBundle preferredLocalizationsFromArray:forPreferences:]` with the user's languages, so
    /// a pane is named as System Settings names it even though Dibs itself is English-only.
    fn localization(&self, available: &[String]) -> Option<String>;

    /// The user's preferred languages, for the catalogue's staleness check.
    fn languages(&self) -> Vec<String>;

    /// The facts predicates name.
    fn facts(&self) -> Facts;

    /// A boolean preference a pane's `values_from_preferences` names: `Some(false)` when it is
    /// unset, `None` only when it cannot be read.
    fn preference(&self, domain: &str, key: &str) -> Option<bool>;

    /// The panes an administrator turned off (`DisabledSystemSettings`, macOS 13+, and the older
    /// `DisabledPreferencePanes`'s ids).
    fn disabled(&self) -> Vec<String>;

    /// Whether an Apple Account is signed in, for panes that need one (AppleCare & Warranty).
    fn signed_in(&self) -> Option<bool>;

    /// Open it, without a process of Dibs's own.
    fn open(&self, target: &OpenTarget) -> Result<(), String>;

    /// The icon for a declared type (`com.apple.graphic-icon.battery`) as PNG, `edge` pixels square.
    fn type_icon_png(&self, uti: &str, edge: u32) -> Option<Vec<u8>>;

    /// The macOS build, for the staleness check.
    fn os_build(&self) -> Option<String>;
}
