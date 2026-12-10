//! Flycut's saved clippings: its preferences file, a property list (XML or binary), key `store`.
//!
//! `~/Library/Preferences/com.generalarcade.flycut.plist` for the GitHub and Homebrew build, which
//! is not sandboxed; the App Store build keeps the same file inside its container. `store` holds
//! `jcList` and `favoritesList`, each clipping `{Contents, Type, Position, AppLocalizedName?,
//! AppBundleURL?, Timestamp?}` (`FlycutOperator.m`'s `saveStore:toKey:onDict:`), `Position` 0 the
//! newest. Text only.
//!
//! **Flycut writes it when it quits**, by default: with `savePreference` below 2 the clippings made
//! since it started are in its memory and nowhere else, and with 0 it empties `store` on quit. So
//! the row says to quit Flycut first, and an empty store says so rather than "nothing found".

use super::item::{read_within, Cleared, ReadItem, SourceFlavor, SourceItem, Unreadable};
use super::{check_source_file, ImportError};
use crate::capture::classify::UTI_TEXT;
use crate::platform::AppInfo;
use plist::Value;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The largest preferences file read: 64 MiB. Flycut keeps at most a few hundred clippings; a file
/// larger than this is not one Flycut wrote, and is refused unread.
pub const MAX_PLIST_BYTES: u64 = 64 * 1024 * 1024;
/// Events and string bytes a parse may produce before it is abandoned. A binary property list can
/// name one object from many places, and a reader that expands every reference turns a few
/// kilobytes into an exponential tree: the budget is what the file could hold if nothing were
/// shared, with room for the strings Apple's writer does share (every clipping's `Type`).
const MAX_EVENTS: u64 = 4_000_000;
const MAX_EXPANDED_BYTES: u64 = 4 * MAX_PLIST_BYTES;

pub struct Flycut {
    clippings: Vec<Value>,
    favourites: usize,
    /// When the file was written — the time of a clipping Flycut saved without one.
    written: SystemTime,
}

/// Read Flycut's preferences file: a regular file, not a link, at most [`MAX_PLIST_BYTES`] — read
/// through `take`, so a file that grows past the cap after it was measured is still refused.
pub fn open(plist_file: &Path) -> Result<Flycut, ImportError> {
    let file = check_source_file(plist_file, Some(MAX_PLIST_BYTES))?;
    let written = file.metadata().and_then(|m| m.modified()).unwrap_or_else(|_| SystemTime::now());
    let mut bytes = Vec::new();
    file.take(MAX_PLIST_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| ImportError::reading(plist_file, &e))?;
    if bytes.len() as u64 > MAX_PLIST_BYTES {
        return Err(ImportError::TooLarge);
    }
    within_budget(&bytes)?;
    let prefs = Value::from_reader(std::io::Cursor::new(bytes)).map_err(|_| ImportError::UnknownLayout)?;
    let store = prefs
        .as_dictionary()
        .ok_or(ImportError::UnknownLayout)?
        .get("store")
        .and_then(Value::as_dictionary)
        .ok_or(ImportError::Empty)?;
    let list = |key: &str| store.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
    let mut favourites = list("favoritesList");
    let mut recent = list("jcList");
    favourites.sort_by_key(position);
    recent.sort_by_key(position);
    if favourites.is_empty() && recent.is_empty() {
        return Err(ImportError::Empty);
    }
    let count = favourites.len();
    favourites.extend(recent);
    Ok(Flycut { clippings: favourites, favourites: count, written })
}

/// Walk the file once, counting, before the parse that builds anything — so a file whose references
/// expand past the budget costs the budget and no more. Through serde, the one door `plist` opens
/// onto its reader without an unstable feature: [`Walk`] visits every value and keeps nothing.
fn within_budget(bytes: &[u8]) -> Result<(), ImportError> {
    within(bytes, MAX_EVENTS, MAX_EXPANDED_BYTES)
}

/// [`within_budget`]'s walk, with a budget of the caller's: at most `max_events` values and
/// `max_bytes` of strings and data. Also what Maccy's and Clipy's legacy file lists are walked by
/// before they are parsed (`maccy::legacy_paths`, finding F3-8).
pub(crate) fn within(bytes: &[u8], max_events: u64, max_bytes: u64) -> Result<(), ImportError> {
    SPENT.with(|s| s.set(Spent { max_events, max_bytes, ..Spent::default() }));
    let walked = plist::from_bytes::<Walk>(bytes);
    let over = SPENT.with(|s| s.get().over);
    match walked {
        _ if over => Err(ImportError::TooLarge),
        Ok(_) => Ok(()),
        Err(_) => Err(ImportError::UnknownLayout),
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Spent {
    events: u64,
    bytes: u64,
    over: bool,
    max_events: u64,
    max_bytes: u64,
}

thread_local! {
    static SPENT: std::cell::Cell<Spent> = const {
        std::cell::Cell::new(Spent { events: 0, bytes: 0, over: false, max_events: 0, max_bytes: 0 })
    };
}

/// Count one value of `bytes`, and refuse once past either budget.
fn spend<E: serde::de::Error>(bytes: usize) -> Result<(), E> {
    SPENT.with(|s| {
        let mut spent = s.get();
        spent.events += 1;
        spent.bytes += bytes as u64;
        spent.over = spent.events > spent.max_events || spent.bytes > spent.max_bytes;
        s.set(spent);
        if spent.over {
            Err(E::custom("past the parse budget"))
        } else {
            Ok(())
        }
    })
}

/// Every value in a property list, visited and dropped.
struct Walk;

impl<'de> serde::Deserialize<'de> for Walk {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(WalkVisitor)
    }
}

struct WalkVisitor;

impl<'de> serde::de::Visitor<'de> for WalkVisitor {
    type Value = Walk;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("any property list value")
    }
    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Walk, E> {
        spend(8).map(|()| Walk)
    }
    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Walk, E> {
        spend(8).map(|()| Walk)
    }
    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Walk, E> {
        spend(8).map(|()| Walk)
    }
    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Walk, E> {
        spend(8).map(|()| Walk)
    }
    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Walk, E> {
        spend(v.len()).map(|()| Walk)
    }
    fn visit_bytes<E: serde::de::Error>(self, v: &[u8]) -> Result<Walk, E> {
        spend(v.len()).map(|()| Walk)
    }
    fn visit_unit<E: serde::de::Error>(self) -> Result<Walk, E> {
        spend(8).map(|()| Walk)
    }
    fn visit_none<E: serde::de::Error>(self) -> Result<Walk, E> {
        spend(8).map(|()| Walk)
    }
    fn visit_some<D: serde::Deserializer<'de>>(self, d: D) -> Result<Walk, D::Error> {
        Walk::deserialize_from(d)
    }
    fn visit_newtype_struct<D: serde::Deserializer<'de>>(self, d: D) -> Result<Walk, D::Error> {
        Walk::deserialize_from(d)
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Walk, A::Error> {
        spend::<A::Error>(8)?;
        while seq.next_element::<Walk>()?.is_some() {}
        Ok(Walk)
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Walk, A::Error> {
        spend::<A::Error>(8)?;
        while map.next_entry::<Walk, Walk>()?.is_some() {}
        Ok(Walk)
    }
}

impl Walk {
    fn deserialize_from<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Walk, D::Error> {
        <Walk as serde::Deserialize>::deserialize(d)
    }
}

fn position(clipping: &Value) -> i64 {
    clipping.as_dictionary().map_or(i64::MAX, position_in)
}

fn position_in(clipping: &plist::Dictionary) -> i64 {
    clipping.get("Position").and_then(Value::as_signed_integer).unwrap_or(i64::MAX)
}

impl Flycut {
    pub fn count(&self) -> u32 {
        u32::try_from(self.clippings.len()).unwrap_or(u32::MAX)
    }

    /// Favourites first, as pins, then the clippings, newest first.
    pub fn items<'a>(&'a self, cleared: &'a Cleared<'a>) -> impl Iterator<Item = ReadItem> + 'a {
        self.clippings
            .iter()
            .enumerate()
            .map(move |(at, clipping)| self.item(clipping, at < self.favourites, cleared))
    }

    fn item(&self, clipping: &Value, pinned: bool, cleared: &Cleared<'_>) -> ReadItem {
        let clipping = clipping.as_dictionary().ok_or(Unreadable::Row)?;
        let contents = clipping.get("Contents").and_then(Value::as_string).ok_or(Unreadable::Row)?;
        let text = |key: &str| clipping.get(key).and_then(Value::as_string).map(str::to_owned);
        let bundle_id = text("AppBundleURL").as_deref().and_then(bundle_path).and_then(|p| crate::actions::apps::bundle_identifier(&p));
        let name = text("AppLocalizedName").filter(|n| !n.is_empty());
        let app = (bundle_id.is_some() || name.is_some()).then_some(AppInfo { bundle_id, name });
        // A clipping saved with no time keeps its place: the file's time, less a second per place.
        let at = match clipping.get("Timestamp").and_then(Value::as_signed_integer) {
            Some(seconds) if seconds > 0 => UNIX_EPOCH + Duration::from_secs(seconds as u64),
            _ => {
                let place = u64::try_from(position_in(clipping)).unwrap_or(0).min(1_000_000);
                self.written.checked_sub(Duration::from_secs(place)).unwrap_or(UNIX_EPOCH)
            }
        };
        let mut item = SourceItem {
            flavors: vec![SourceFlavor { uti: UTI_TEXT.into(), len: contents.len() as u64, bytes: None }],
            declared: Vec::new(),
            files: Vec::new(),
            app,
            first_copied: at,
            last_copied: at,
            copies: 1,
            pinned,
            pin_letter: None,
        };
        // Already in memory — the whole file was parsed — but kept only when the gate clears it, as
        // every reader keeps only what it clears.
        let bundle = item.app.as_ref().and_then(|a| a.bundle_id.clone());
        let allowed = cleared(&item.types(), bundle.as_deref());
        if let Some((_, bound)) = allowed.iter().find(|(uti, _)| uti == UTI_TEXT) {
            if read_within(UTI_TEXT, item.flavors[0].len, *bound)? {
                item.flavors[0].bytes = Some(contents.as_bytes().to_vec());
            }
        }
        Ok(item)
    }
}

/// `AppBundleURL`, a `file://` URL of the app's bundle, as a path; `None` for anything else.
fn bundle_path(url: &str) -> Option<PathBuf> {
    url::Url::parse(url).ok().filter(|u| u.scheme() == "file")?.to_file_path().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use plist::Dictionary;

    fn within(bound: u64) -> impl Fn(&[String], Option<&str>) -> Vec<(String, u64)> {
        move |types: &[String], _: Option<&str>| types.iter().map(|t| (t.clone(), bound)).collect()
    }

    fn clipping(contents: &str, position: i64, timestamp: Option<i64>) -> Value {
        let mut d = Dictionary::new();
        d.insert("Contents".into(), Value::String(contents.into()));
        d.insert("Type".into(), Value::String("NSStringPboardType".into()));
        d.insert("Position".into(), Value::Integer(position.into()));
        if let Some(t) = timestamp {
            d.insert("Timestamp".into(), Value::Integer(t.into()));
        }
        Value::Dictionary(d)
    }

    fn prefs(recent: Vec<Value>, favourites: Vec<Value>) -> Value {
        let mut store = Dictionary::new();
        store.insert("version".into(), Value::String("0.7".into()));
        store.insert("jcList".into(), Value::Array(recent));
        store.insert("favoritesList".into(), Value::Array(favourites));
        let mut top = Dictionary::new();
        top.insert("store".into(), Value::Dictionary(store));
        top.insert("savePreference".into(), Value::Integer(1.into()));
        Value::Dictionary(top)
    }

    fn texts(flycut: &Flycut) -> Vec<String> {
        let gate = within(u64::MAX);
        flycut
            .items(&gate)
            .map(|i| String::from_utf8(i.unwrap().flavors[0].bytes.clone().unwrap()).unwrap())
            .collect()
    }

    #[test]
    fn a_flycut_history_reads_newest_first_with_favourites_pinned() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("com.generalarcade.flycut.plist");
        prefs(
            vec![clipping("older", 1, Some(1_700_000_000)), clipping("newest", 0, Some(1_700_000_100))],
            vec![clipping("kept", 0, Some(1_600_000_000))],
        )
        .to_file_xml(&path)
        .unwrap();

        let flycut = open(&path).unwrap();
        let gate = within(u64::MAX);
        let items: Vec<SourceItem> = flycut.items(&gate).map(Result::unwrap).collect();

        assert_eq!(texts(&flycut), ["kept", "newest", "older"]);
        assert!(items[0].pinned);
        assert!(!items[1].pinned);
        assert_eq!(items[1].last_copied, UNIX_EPOCH + Duration::from_secs(1_700_000_100));
        assert_eq!(flycut.count(), 3);
    }

    #[test]
    fn a_flycut_clipping_names_its_app_and_bundle_id() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("X.app");
        std::fs::create_dir_all(app.join("Contents")).unwrap();
        let mut info = Dictionary::new();
        info.insert("CFBundleIdentifier".into(), Value::String("com.example.x".into()));
        Value::Dictionary(info).to_file_xml(app.join("Contents/Info.plist")).unwrap();
        let mut c = clipping("from X", 0, Some(1_700_000_000));
        let url = url::Url::from_directory_path(&app).unwrap().to_string();
        c.as_dictionary_mut().unwrap().insert("AppBundleURL".into(), Value::String(url));
        c.as_dictionary_mut().unwrap().insert("AppLocalizedName".into(), Value::String("X".into()));
        let path = dir.path().join("com.generalarcade.flycut.plist");
        prefs(vec![c], vec![]).to_file_xml(&path).unwrap();

        let flycut = open(&path).unwrap();
        let gate = within(u64::MAX);
        let item = flycut.items(&gate).next().unwrap().unwrap();

        assert_eq!(item.app, Some(AppInfo { bundle_id: Some("com.example.x".into()), name: Some("X".into()) }));
    }

    #[test]
    fn a_clipping_with_no_timestamp_keeps_its_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("com.generalarcade.flycut.plist");
        prefs(vec![clipping("second", 1, None), clipping("first", 0, None)], vec![]).to_file_xml(&path).unwrap();
        let written = std::fs::metadata(&path).unwrap().modified().unwrap();

        let flycut = open(&path).unwrap();
        let gate = within(u64::MAX);
        let items: Vec<SourceItem> = flycut.items(&gate).map(Result::unwrap).collect();

        assert_eq!(texts(&flycut), ["first", "second"]);
        assert_eq!(items[0].last_copied, written);
        assert_eq!(items[1].last_copied, written - Duration::from_secs(1));
    }

    #[test]
    fn a_binary_preferences_file_reads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("com.generalarcade.flycut.plist");
        prefs(vec![clipping("binary", 0, Some(1_700_000_000))], vec![]).to_file_binary(&path).unwrap();

        assert_eq!(texts(&open(&path).unwrap()), ["binary"]);
    }

    #[test]
    fn an_oversized_preferences_file_is_refused_unread() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("com.generalarcade.flycut.plist");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(65 * 1024 * 1024).unwrap();

        assert_eq!(open(&path).err(), Some(ImportError::TooLarge));
    }

    #[test]
    fn a_property_list_whose_references_expand_past_the_budget_is_refused() {
        // A binary plist may name one object from many places. Twenty-four levels of an array
        // holding the level below twice is 2^24 strings — 16.7 million — from a 120-byte file, to
        // a reader that expands each reference; forty would be a trillion. Small enough that the
        // walk without its budget ends (and this fails), large enough to be four times it.
        let mut bytes = Vec::new();
        let levels = 24u8;
        // Objects: 0 = the string, 1..=levels = arrays, each of two refs to the one below; the
        // root is the top array.
        let mut offsets = Vec::new();
        bytes.extend_from_slice(b"bplist00");
        offsets.push(bytes.len());
        bytes.push(0x5A); // ASCII string of 10
        bytes.extend_from_slice(b"0123456789");
        for level in 1..=levels {
            offsets.push(bytes.len());
            bytes.push(0xA2); // array of 2
            bytes.push(level - 1);
            bytes.push(level - 1);
        }
        let table = bytes.len();
        for o in &offsets {
            bytes.extend_from_slice(&(*o as u16).to_be_bytes());
        }
        bytes.extend_from_slice(&[0; 6]);
        bytes.push(2); // offset size
        bytes.push(1); // ref size
        bytes.extend_from_slice(&(offsets.len() as u64).to_be_bytes());
        bytes.extend_from_slice(&(u64::from(levels)).to_be_bytes()); // root
        bytes.extend_from_slice(&(table as u64).to_be_bytes());

        assert_eq!(within_budget(&bytes), Err(ImportError::TooLarge));
    }

    #[test]
    fn preferences_with_no_store_say_flycut_saved_nothing() {
        // `savePreference` 0 empties `store` when Flycut quits; the row says to change that, not
        // that Flycut was not found.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("com.generalarcade.flycut.plist");
        let mut top = Dictionary::new();
        top.insert("store".into(), Value::Dictionary(Dictionary::new()));
        Value::Dictionary(top).to_file_xml(&path).unwrap();
        assert_eq!(open(&path).err(), Some(ImportError::Empty));

        let mut top = Dictionary::new();
        top.insert("rememberNum".into(), Value::Integer(40.into()));
        Value::Dictionary(top).to_file_xml(&path).unwrap();
        assert_eq!(open(&path).err(), Some(ImportError::Empty));
    }

    #[test]
    fn a_clipping_that_is_not_text_is_counted_unreadable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("com.generalarcade.flycut.plist");
        prefs(vec![clipping("fine", 0, Some(1)), Value::Integer(3.into())], vec![]).to_file_xml(&path).unwrap();

        let flycut = open(&path).unwrap();
        let gate = within(u64::MAX);
        let items: Vec<ReadItem> = flycut.items(&gate).collect();

        assert_eq!(items.iter().filter(|i| i.is_err()).count(), 1);
    }
}
