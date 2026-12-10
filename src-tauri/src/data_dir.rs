//! Where Dibs keeps its history: Tauri's `app_config_dir`, the folder under
//! `~/Library/Application Support` named for the bundle id (`tauri.conf.json`'s `identifier`).
//!
//! It is the one folder a launch opens. Nothing chooses between folders: the move of a history out
//! of the folder the app had before 0.5.0 went with the upgrade path from it (the 0.5.1 design,
//! `docs/superpowers/specs/2026-12-08-dibs-0-5-1-one-name-design.md`, decision 2), so a history
//! still there stays where it was, unread, and Dibs begins its own here. What 0.5.1 still carries
//! over from 0.5.0 — the history's file name, the Keychain's names — it carries over inside this
//! folder (`bridge_0_5_0`).
use std::path::{Path, PathBuf};

/// This launch's data folder: Tauri's `app_config_dir`, the bundle id's.
pub fn current<R: tauri::Runtime, M: tauri::Manager<R>>(app: &M) -> tauri::Result<PathBuf> {
    app.path().app_config_dir()
}

/// The data folder, for the guards that keep every file verb off the app's own folders
/// (`files::Files`, `ipc::commands::dibs_own_folders`). `tauri_dir` is Tauri's `app_config_dir`.
pub fn own_folders(tauri_dir: &Path) -> Vec<PathBuf> {
    vec![tauri_dir.to_path_buf()]
}
