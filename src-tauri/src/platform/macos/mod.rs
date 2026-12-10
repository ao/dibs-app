//! macOS platform implementations.
//!
//! This is the ONLY module permitted to import `objc2`, `core_graphics`, or
//! `core_foundation`. `tests/architecture.rs` enforces that, so Linux support
//! later is a sibling module rather than an archaeology project.

/// The shell's enable dialog, in front of the panel (`platform::in_front`).
pub mod alert;
pub mod bundles;
pub mod clipboard;
pub mod dataless;
pub mod double_tap;
/// The file verbs' AppKit side: Quick Look over the panel, PDF text, Open with (`files::system`).
pub mod file_ops;
pub mod focused_app;
pub mod hotkeys;
pub mod image;
pub mod keylayout;
/// The Swift bridge (`src-tauri/swift/`): Apple frameworks with no Objective-C face, starting
/// with FoundationModels. The only Rust that names a Swift symbol (`tests/architecture.rs`).
pub mod native;
pub mod natural_language;
pub mod panel;
pub mod paster;
pub mod permissions;
pub mod save_dialog;
/// The `!` scope's folder chip and its notification (`shell/`).
pub mod shell;
/// Sync's Keychain, hardware id and iCloud Drive placeholders (`sync::service`).
pub mod sync_support;
pub mod system;
/// System Settings from the field (`settings_panes/`): languages, facts, opening a pane, and the
/// Keep Awake, Wi‑Fi and screen saver verbs' calls.
pub mod system_settings;
pub mod vision;
/// Vision text recognition with line positions, for tables (`actions::structure`).
pub mod vision_text;
pub mod windows;
/// A sticky's window: its frame in points, level, Spaces, and coming front without the keyboard.
pub mod stickies;

pub use bundles::MacBundles;
pub use clipboard::MacClipboard;
pub use focused_app::MacFocusedApp;
pub use hotkeys::MacHotkeys;
pub use natural_language::MacEmbedder;
pub use panel::MacPanel;
pub use paster::MacPaster;
pub use save_dialog::{MacFolderDialog, MacSaveDialog};
pub use system::MacSystemControls;
pub use vision::MacRecognizer;
pub use windows::MacWindows;
