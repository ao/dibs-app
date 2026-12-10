//! What of an import the history has room for, decided before anything is written.
//!
//! The history's own budgets, applied to what comes in rather than by evicting what was here: an
//! import never takes a clip the user had to make room for one they had elsewhere (`capture::
//! record_import` evicts nothing). So the count left is the room, and an item older than the
//! history keeps is not brought, since the next eviction pass would only take it again. Pins skip
//! both, as they skip eviction. The byte budget is the pipeline's, item by item.

use super::item::SourceItem;
use crate::settings::Settings;
use crate::store::clips::EvictionPolicy;
use crate::store::{transfer, Store, StoreError};
use std::time::{Duration, SystemTime};

/// Whether an item may be tried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admit {
    Try,
    /// Older than `clipboard.purgeAfterDays` keeps.
    TooOld,
    /// `clipboard.historySize` is reached.
    NoRoom,
}

/// The count and age budgets as an import sees them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    /// Places left under `clipboard.historySize`; `None` when it is unlimited.
    count_room: Option<u64>,
    /// The oldest last copy the history keeps; `None` when it keeps every age.
    oldest: Option<SystemTime>,
}

impl Budget {
    /// The budgets the eviction pass enforces ([`EvictionPolicy::from_settings`], so an unreadable
    /// `settings.json` is no budget here either), less what the history already holds.
    pub fn from(settings: &Settings, store: &Store, now: SystemTime) -> Result<Self, StoreError> {
        let policy = EvictionPolicy::from_settings(settings);
        let count_room = match policy.max_items {
            0 => None,
            max => Some(max.saturating_sub(transfer::evictable_count(store)?)),
        };
        let oldest = match policy.purge_after_days {
            0 => None,
            days => now.checked_sub(Duration::from_secs(u64::from(days) * 86_400)),
        };
        Ok(Self { count_room, oldest })
    }

    pub fn admit(&self, item: &SourceItem) -> Admit {
        if item.pinned {
            return Admit::Try;
        }
        if self.oldest.is_some_and(|oldest| item.last_copied < oldest) {
            return Admit::TooOld;
        }
        if self.count_room == Some(0) {
            return Admit::NoRoom;
        }
        Admit::Try
    }

    /// An unpinned item was added, and holds one of the places.
    pub fn took_a_place(&mut self) {
        if let Some(room) = &mut self.count_room {
            *room = room.saturating_sub(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::item::SourceFlavor;
    use serde_json::json;

    fn item(age_days: u64, pinned: bool, now: SystemTime) -> SourceItem {
        let at = now - Duration::from_secs(age_days * 86_400);
        SourceItem {
            flavors: vec![SourceFlavor { uti: "public.utf8-plain-text".into(), len: 1, bytes: Some(b"x".to_vec()) }],
            declared: vec![],
            files: vec![],
            app: None,
            first_copied: at,
            last_copied: at,
            copies: 1,
            pinned,
            pin_letter: None,
        }
    }

    #[test]
    fn the_count_left_is_the_room_and_pins_need_none() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        settings.set("clipboard.historySize", json!(1)).unwrap();
        let store = Store::open_in_memory().unwrap();
        let now = SystemTime::now();

        let mut budget = Budget::from(&settings, &store, now).unwrap();
        assert_eq!(budget.admit(&item(0, false, now)), Admit::Try);
        budget.took_a_place();
        assert_eq!(budget.admit(&item(0, false, now)), Admit::NoRoom);
        assert_eq!(budget.admit(&item(0, true, now)), Admit::Try, "a pin is outside the count, as in eviction");
    }

    #[test]
    fn an_item_older_than_the_history_keeps_is_not_tried_unless_pinned() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(dir.path());
        settings.set("clipboard.purgeAfterDays", json!(30)).unwrap();
        let store = Store::open_in_memory().unwrap();
        let now = SystemTime::now();

        let budget = Budget::from(&settings, &store, now).unwrap();
        assert_eq!(budget.admit(&item(29, false, now)), Admit::Try);
        assert_eq!(budget.admit(&item(31, false, now)), Admit::TooOld);
        assert_eq!(budget.admit(&item(31, true, now)), Admit::Try);
    }
}
