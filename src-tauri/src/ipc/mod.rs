//! The webview's only route to the core.
//!
//! `events` carries state changes outward; `commands` carries requests inward.
//! Nothing else in the crate should call `app.emit` with a bare string literal —
//! use the constants in [`events`] so a rename is a compile error rather than a
//! silently dead listener.

pub mod answered;
pub mod commands;
pub mod events;
