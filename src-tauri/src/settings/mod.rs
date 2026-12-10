//! Settings — schema-driven persistence for Dibs's ~60 preferences.
//!
//! `schema` is data, not code: adding a preference is one `SettingDef` entry
//! plus a label string, not a bespoke UI component. `store` is the runtime
//! that validates against that schema and persists only what the user
//! actually changed. See spec §5.3 and plan Task 10.

pub mod schema;
pub mod store;

pub use schema::{SettingDef, SettingKind, SCHEMA};
pub use store::{Settings, SettingsError};
