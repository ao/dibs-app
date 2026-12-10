//! Snippets: text the user wrote, pasted by name with `;name` in the field, with placeholders
//! (design `docs/superpowers/specs/2026-10-29-boards-and-snippets-design.md` §4).
//!
//! | File | Holds |
//! |---|---|
//! | `store::snippets` | the table, the one write path, the hidden flag's reads, `{clipboard}`'s read |
//! | [`names`] | what a name may be, and its identity |
//! | [`template`] | a body, read: its text and its placeholders — pure, linear, fuzzed |
//! | [`tr35`] | Unicode date patterns, the subset a snippet needs — pure |
//! | [`expand`] | a body, filled in — pure, all or nothing |
//! | [`verbs`] | "New snippet from clip…" |
//! | [`commands`] | the panel's IPC: list, edit, check, preview, paste, copy |
//!
//! **What the webview never holds:** the text that is pasted. It sends a snippet's id and the
//! answers to its questions; Rust expands and pastes (`commands::snippet_paste`), so a page cannot
//! type arbitrary text into the app in front through this door, and a hidden snippet's body
//! reaches no surface at all (`store::snippets`).

pub mod commands;
pub mod expand;
pub mod names;
pub mod template;
pub mod tr35;
pub mod verbs;
