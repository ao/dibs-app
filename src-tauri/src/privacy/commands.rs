//! `privacy_facts`: what Settings › Privacy states, from the tables (`privacy::facts`).

use super::PrivacyFacts;

/// Static data, and async all the same: no command that could grow into work runs on the main
/// thread (COMMON bug class 6). Nothing in it is a secret or a clip's content.
#[tauri::command(async)]
pub fn privacy_facts() -> PrivacyFacts {
    super::facts()
}
