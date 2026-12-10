//! Boards: clips put together under a name, reached by `@boards` and filled by "Add to board…"
//! (design `docs/superpowers/specs/2026-10-29-boards-and-snippets-design.md` §3).
//!
//! | File | Holds |
//! |---|---|
//! | `store::boards` | the tables, the one write path, the limits, the purge, sync's executors |
//! | [`order`] | the fractional keys a board list and a board's clips are ordered by — pure |
//! | [`index`] | which clips are on a board, in memory, for the ⌘K verbs' `applies_to` |
//! | [`verbs`] | "Add to board…" and "Remove from board…" |
//! | [`commands`] | the panel's IPC |
//!
//! Sync (phase 2, design §5) goes through `store::boards::apply_synced` and its removal; nothing
//! here names `sync/`.

pub mod commands;
pub mod index;
pub mod order;
pub mod verbs;

#[cfg(test)]
mod census_tests;
