//! Maccy's history: a Core Data SQLite store (SwiftData since 2.0, the same file and model), read
//! read-only, WAL and all.
//!
//! `~/Library/Containers/org.p0deje.Maccy/Data/Library/Application Support/Maccy/Storage.sqlite`
//! (Maccy is sandboxed: `Maccy/Storage.swift`'s `applicationSupportDirectory` is inside its
//! container). Two tables from `Maccy/Storage.xcdatamodeld`:
//! - `ZHISTORYITEM(Z_PK, ZFIRSTCOPIEDAT, ZLASTCOPIEDAT, ZNUMBEROFCOPIES, ZPIN, ZAPPLICATION, ZTITLE)`,
//!   times in Core Data's seconds since 2001-01-01 UTC. `ZAPPLICATION` (a bundle id) and `ZTITLE`
//!   are absent before 1.0;
//! - `ZHISTORYITEMCONTENT(Z_PK, ZITEM, ZTYPE, ZVALUE)`, one row per pasteboard type, the bytes inline.
//!
//! Maccy never keeps a concealed or transient copy (`Clipboard.swift`), but every item still goes
//! through the gate: a reader does not get to decide that.

use super::item::{
    file_rows_within, modern_uti, read_within, Cleared, ReadItem, SourceFlavor, SourceItem, Unreadable, LEGACY_FILENAMES,
};
use super::{columns, open_source_db, require, ImportError};
use crate::capture::classify::UTI_FILE_URL;
use crate::platform::AppInfo;
use rusqlite::{Connection, OptionalExtension};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Core Data's epoch, 2001-01-01T00:00:00Z, in unix seconds.
pub const CORE_DATA_EPOCH: f64 = 978_307_200.0;

/// An open Maccy store.
pub struct Maccy {
    conn: Connection,
    has_app: bool,
}

/// The item's row, read before any of its contents.
struct Row {
    pk: i64,
    first: Option<f64>,
    last: Option<f64>,
    copies: Option<i64>,
    pin: Option<String>,
    app: Option<String>,
}

pub fn open(store_file: &Path) -> Result<Maccy, ImportError> {
    let conn = open_source_db(store_file)?;
    let items = columns(&conn, "ZHISTORYITEM")?;
    require(&items, &["Z_PK", "ZFIRSTCOPIEDAT", "ZLASTCOPIEDAT", "ZNUMBEROFCOPIES", "ZPIN"])?;
    require(&columns(&conn, "ZHISTORYITEMCONTENT")?, &["Z_PK", "ZITEM", "ZTYPE", "ZVALUE"])?;
    let has_app = items.iter().any(|c| c == "ZAPPLICATION");
    Ok(Maccy { conn, has_app })
}

impl Maccy {
    pub fn count(&self) -> Result<u32, ImportError> {
        let n: i64 = self.conn.query_row("SELECT COUNT(*) FROM ZHISTORYITEM", [], |r| r.get(0))?;
        Ok(u32::try_from(n.max(0)).unwrap_or(u32::MAX))
    }

    /// Every item, pinned first, then by last copy, newest first — so a history too big for the
    /// room leaves out its oldest. One item's contents are read at a time, and of those only the
    /// types `cleared` allows, each only within its bound: a length is read before any bytes.
    pub fn items<'a>(&'a self, cleared: &'a Cleared<'a>) -> Result<impl Iterator<Item = ReadItem> + 'a, ImportError> {
        let app = if self.has_app { "ZAPPLICATION" } else { "NULL" };
        let mut stmt = self.conn.prepare(&format!(
            "SELECT Z_PK, ZFIRSTCOPIEDAT, ZLASTCOPIEDAT, ZNUMBEROFCOPIES, ZPIN, {app}
               FROM ZHISTORYITEM
              ORDER BY (COALESCE(ZPIN, '') <> '') DESC, ZLASTCOPIEDAT DESC, Z_PK DESC"
        ))?;
        // The rows alone — times, counts, pins — are a few dozen bytes each; the contents are read
        // one item at a time below.
        let rows: Vec<rusqlite::Result<Row>> = stmt
            .query_map([], |r| {
                Ok(Row {
                    pk: r.get(0)?,
                    first: r.get(1)?,
                    last: r.get(2)?,
                    copies: r.get(3)?,
                    pin: r.get(4)?,
                    app: r.get(5)?,
                })
            })?
            .collect();
        Ok(rows.into_iter().map(move |row| match row {
            Ok(row) => self.item(row, cleared),
            Err(_) => Err(Unreadable::Row),
        }))
    }

    fn item(&self, row: Row, cleared: &Cleared<'_>) -> ReadItem {
        let last = core_data_time(row.last.ok_or(Unreadable::Row)?)?;
        let first = row.first.map(core_data_time).transpose()?.unwrap_or(last);
        let app = row.app.filter(|a| !a.is_empty());
        let pin_letter = row.pin.as_deref().and_then(|p| p.chars().next());

        let contents: Vec<(i64, String, u64)> = (|| -> rusqlite::Result<_> {
            let mut stmt = self.conn.prepare_cached(
                // `octet_length`: bytes, whether Core Data wrote a blob or (in a hand-made store) text, and
                // without reading the value.
                // A type name past 512 characters is no UTI; it is cut rather than read whole.
                "SELECT Z_PK, substr(ZTYPE, 1, 512), COALESCE(octet_length(ZVALUE), 0) FROM ZHISTORYITEMCONTENT WHERE ZITEM = ?1 ORDER BY Z_PK",
            )?;
            let rows = stmt.query_map([row.pk], |r| {
                Ok((r.get(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default(), r.get::<_, i64>(2)?.max(0) as u64))
            })?;
            rows.collect()
        })()
        .map_err(|_| Unreadable::Row)?;

        // A copy of several files is a `public.file-url` per file; the first is the flavour, and
        // every one is a file. The legacy name holds a property list of paths.
        let mut flavors: Vec<(i64, SourceFlavor)> = Vec::new();
        let mut file_rows: Vec<(i64, u64)> = Vec::new();
        let mut legacy_files: Option<(i64, u64)> = None;
        for (pk, raw, len) in contents {
            if raw == LEGACY_FILENAMES {
                legacy_files = Some((pk, len));
                continue;
            }
            let uti = modern_uti(&raw).into_owned();
            if uti == UTI_FILE_URL {
                file_rows.push((pk, len));
            }
            if flavors.iter().any(|(_, f)| f.uti == uti) {
                continue;
            }
            flavors.push((pk, SourceFlavor { uti, len, bytes: None }));
        }
        let mut item = SourceItem {
            flavors: Vec::new(),
            declared: Vec::new(),
            files: Vec::new(),
            app: app.clone().map(|bundle_id| AppInfo { bundle_id: Some(bundle_id), name: None }),
            first_copied: first.min(last),
            last_copied: last,
            copies: u32::try_from(row.copies.unwrap_or(1).max(1)).unwrap_or(u32::MAX),
            pinned: pin_letter.is_some(),
            pin_letter,
        };
        item.flavors = flavors.iter().map(|(_, f)| SourceFlavor { uti: f.uti.clone(), len: f.len, bytes: None }).collect();

        // The gate, before a byte: what it clears is read, within its bound, and nothing else.
        let allowed = cleared(&item.types(), app.as_deref());
        for ((pk, _), flavor) in flavors.iter().zip(item.flavors.iter_mut()) {
            let Some((_, bound)) = allowed.iter().find(|(uti, _)| *uti == flavor.uti) else {
                continue;
            };
            if read_within(&flavor.uti, flavor.len, *bound)? {
                flavor.bytes = self.value(*pk).map_err(|_| Unreadable::Row)?;
            }
        }
        if let Some(&(_, bound)) = allowed.iter().find(|(uti, _)| uti == UTI_FILE_URL) {
            for pk in file_rows_within(file_rows, bound) {
                if let Some(url) = self.value(pk).map_err(|_| Unreadable::Row)? {
                    item.files.push(String::from_utf8_lossy(&url).trim().to_owned());
                }
            }
            if item.files.is_empty() {
                // Measured before it is read, as the rows are (finding F3-8).
                if let Some((pk, _)) = legacy_files.filter(|&(_, len)| len <= bound) {
                    item.files = legacy_paths(&self.value(pk).map_err(|_| Unreadable::Row)?.unwrap_or_default());
                    if let Some(first) = item.files.first() {
                        item.flavors.push(SourceFlavor {
                            uti: UTI_FILE_URL.into(),
                            len: first.len() as u64,
                            bytes: Some(first.as_bytes().to_vec()),
                        });
                    }
                }
            }
        }
        Ok(item)
    }

    fn value(&self, pk: i64) -> rusqlite::Result<Option<Vec<u8>>> {
        self.conn
            .prepare_cached("SELECT CAST(ZVALUE AS BLOB) FROM ZHISTORYITEMCONTENT WHERE Z_PK = ?1")?
            .query_row([pk], |r| r.get::<_, Option<Vec<u8>>>(0))
            .optional()
            .map(Option::flatten)
    }
}

/// Core Data's seconds since 2001 as a time. A value that is not a finite number, or is before
/// 1970 or past the year 5000, is a row Dibs cannot place, and is not guessed at.
pub fn core_data_time(seconds: f64) -> Result<SystemTime, Unreadable> {
    let unix = seconds + CORE_DATA_EPOCH;
    if !unix.is_finite() || !(0.0..=95_617_584_000.0).contains(&unix) {
        return Err(Unreadable::Row);
    }
    Ok(UNIX_EPOCH + Duration::from_secs_f64(unix))
}

/// `NSFilenamesPboardType`'s property list of paths, as `file://` URLs. Read within the gate's bound
/// for a file URL, and walked before it is parsed (finding F3-8): a binary property list may name
/// one string from every place in its array, and `plist` builds a `String` for each, so a few MB
/// became GBs. The walk allows what the value could hold if nothing in it were shared — one value
/// and one byte of string per byte of it — which no list AppKit writes passes; one that would is no
/// list of files.
pub fn legacy_paths(plist_bytes: &[u8]) -> Vec<String> {
    let len = plist_bytes.len() as u64;
    if super::flycut::within(plist_bytes, len, len).is_err() {
        return Vec::new();
    }
    let Ok(paths) = plist::from_bytes::<Vec<String>>(plist_bytes) else {
        return Vec::new();
    };
    paths
        .into_iter()
        .filter(|p| p.starts_with('/'))
        .map(|p| format!("file://{}", super::percent_path(p.as_bytes())))
        .collect()
}

#[cfg(test)]
pub(crate) mod fixture {
    //! Core-Data-shaped databases, as Core Data writes them for Maccy's model.
    use rusqlite::{params, Connection};
    use std::path::Path;

    pub const ITEMS: &str = "CREATE TABLE ZHISTORYITEM (Z_PK INTEGER PRIMARY KEY, Z_ENT INTEGER, Z_OPT INTEGER, \
        ZNUMBEROFCOPIES INTEGER, ZFIRSTCOPIEDAT TIMESTAMP, ZLASTCOPIEDAT TIMESTAMP, ZAPPLICATION VARCHAR, ZPIN VARCHAR, ZTITLE VARCHAR)";
    pub const ITEMS_BEFORE_1_0: &str = "CREATE TABLE ZHISTORYITEM (Z_PK INTEGER PRIMARY KEY, Z_ENT INTEGER, Z_OPT INTEGER, \
        ZNUMBEROFCOPIES INTEGER, ZFIRSTCOPIEDAT TIMESTAMP, ZLASTCOPIEDAT TIMESTAMP, ZPIN VARCHAR)";
    pub const CONTENTS: &str = "CREATE TABLE ZHISTORYITEMCONTENT (Z_PK INTEGER PRIMARY KEY, Z_ENT INTEGER, Z_OPT INTEGER, \
        ZITEM INTEGER, ZTYPE VARCHAR, ZVALUE BLOB)";

    pub fn create(path: &Path, items: &str) -> Connection {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(&format!("PRAGMA journal_mode = WAL; {items}; {CONTENTS};")).unwrap();
        conn
    }

    /// One item: its times (Core Data seconds), count, pin and app, and its contents.
    #[allow(clippy::too_many_arguments)]
    pub fn item(conn: &Connection, pk: i64, first: f64, last: f64, copies: i64, pin: Option<&str>, app: Option<&str>, contents: &[(&str, &[u8])]) {
        conn.execute(
            "INSERT INTO ZHISTORYITEM (Z_PK, Z_ENT, Z_OPT, ZNUMBEROFCOPIES, ZFIRSTCOPIEDAT, ZLASTCOPIEDAT, ZAPPLICATION, ZPIN, ZTITLE)
             VALUES (?1, 1, 1, ?2, ?3, ?4, ?5, ?6, 'title')",
            params![pk, copies, first, last, app, pin],
        )
        .unwrap();
        for (uti, value) in contents {
            conn.execute(
                "INSERT INTO ZHISTORYITEMCONTENT (Z_ENT, Z_OPT, ZITEM, ZTYPE, ZVALUE) VALUES (2, 1, ?1, ?2, ?3)",
                params![pk, uti, value],
            )
            .unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    fn all(_: &[String], _: Option<&str>) -> Vec<(String, u64)> {
        Vec::new()
    }

    /// Clears every type, each within `bound`.
    fn within(bound: u64) -> impl Fn(&[String], Option<&str>) -> Vec<(String, u64)> {
        move |types: &[String], _: Option<&str>| types.iter().map(|t| (t.clone(), bound)).collect()
    }

    fn read(path: &Path, bound: u64) -> Vec<SourceItem> {
        let maccy = open(path).unwrap();
        let gate = within(bound);
        let items: Vec<SourceItem> = maccy.items(&gate).unwrap().map(Result::unwrap).collect();
        items
    }

    fn text(item: &SourceItem) -> String {
        String::from_utf8(item.flavors[0].bytes.clone().unwrap()).unwrap()
    }

    #[test]
    fn a_maccy_history_reads_pins_first_then_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Storage.sqlite");
        let conn = fixture::create(&path, fixture::ITEMS);
        fixture::item(&conn, 1, 10.0, 100.0, 1, None, None, &[("public.utf8-plain-text", b"old")]);
        fixture::item(&conn, 2, 10.0, 300.0, 1, None, None, &[("public.utf8-plain-text", b"new")]);
        fixture::item(&conn, 3, 10.0, 50.0, 4, Some("b"), None, &[("public.utf8-plain-text", b"pinned")]);
        drop(conn);

        let items = read(&path, u64::MAX);

        assert_eq!(items.iter().map(text).collect::<Vec<_>>(), ["pinned", "new", "old"]);
        assert!(items[0].pinned);
        assert_eq!(items[0].pin_letter, Some('b'));
        assert_eq!(items[0].copies, 4);
        assert!(!items[1].pinned);
        assert_eq!(open(&path).unwrap().count().unwrap(), 3);
    }

    #[test]
    fn maccys_dates_count_from_2001() {
        // Core Data's `TIMESTAMP` is seconds since 2001-01-01. Read as unix seconds, a copy made
        // yesterday was dated 1994 and fell to the bottom of the history, or past its age limit.
        assert_eq!(crate::store::clips::iso8601(core_data_time(0.0).unwrap()), "2001-01-01T00:00:00Z");
        assert_eq!(crate::store::clips::iso8601(core_data_time(7.25e8).unwrap()), "2023-12-23T04:53:20Z");
        assert_eq!(core_data_time(f64::NAN), Err(Unreadable::Row));
        assert_eq!(core_data_time(-1e10), Err(Unreadable::Row));
    }

    #[test]
    fn a_maccy_item_names_the_app_by_its_bundle_id() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Storage.sqlite");
        let conn = fixture::create(&path, fixture::ITEMS);
        fixture::item(&conn, 1, 10.0, 100.0, 1, None, Some("com.apple.Safari"), &[("public.utf8-plain-text", b"x")]);
        drop(conn);

        let items = read(&path, u64::MAX);

        assert_eq!(items[0].app, Some(AppInfo { bundle_id: Some("com.apple.Safari".into()), name: None }));
    }

    #[test]
    fn a_maccy_store_from_before_1_0_still_reads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Storage.sqlite");
        let conn = fixture::create(&path, fixture::ITEMS_BEFORE_1_0);
        conn.execute(
            "INSERT INTO ZHISTORYITEM (Z_PK, ZNUMBEROFCOPIES, ZFIRSTCOPIEDAT, ZLASTCOPIEDAT) VALUES (1, 2, 10.0, 20.0)",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO ZHISTORYITEMCONTENT (ZITEM, ZTYPE, ZVALUE) VALUES (1, 'NSStringPboardType', 'old words')", [])
            .unwrap();
        drop(conn);

        let items = read(&path, u64::MAX);

        assert_eq!(items.len(), 1);
        assert_eq!(items[0].app, None);
        assert_eq!(items[0].flavors[0].uti, "public.utf8-plain-text", "a legacy type name, read as its UTI");
        assert_eq!(text(&items[0]), "old words");
    }

    #[test]
    fn a_store_in_a_layout_dibs_does_not_know_is_refused_as_such() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Storage.sqlite");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(fixture::ITEMS).unwrap();
        drop(conn);
        assert_eq!(open(&path).err(), Some(ImportError::UnknownLayout));

        let not_sqlite = dir.path().join("Other.sqlite");
        std::fs::write(&not_sqlite, b"this is not a database, it is a text file of some length").unwrap();
        assert_eq!(open(&not_sqlite).err(), Some(ImportError::UnknownLayout));
    }

    #[test]
    fn a_write_maccy_has_not_checkpointed_is_read() {
        // Maccy running: its last copies sit in the WAL until a checkpoint. A reader that saw only
        // the main file would leave out what the user copied most recently.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Storage.sqlite");
        let writer = fixture::create(&path, fixture::ITEMS);
        writer.execute_batch("PRAGMA wal_autocheckpoint = 0;").unwrap();
        fixture::item(&writer, 1, 10.0, 100.0, 1, None, None, &[("public.utf8-plain-text", b"in the wal")]);
        let wal = std::fs::metadata(dir.path().join("Storage.sqlite-wal")).unwrap().len();
        assert!(wal > 0, "the write is in the WAL");

        let items = read(&path, u64::MAX);

        assert_eq!(items.iter().map(text).collect::<Vec<_>>(), ["in the wal"]);
        drop(writer);
    }

    #[test]
    fn a_read_sees_one_moment_while_maccy_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Storage.sqlite");
        let writer = fixture::create(&path, fixture::ITEMS);
        fixture::item(&writer, 1, 10.0, 100.0, 1, None, None, &[("public.utf8-plain-text", b"before")]);
        let maccy = open(&path).unwrap();

        fixture::item(&writer, 2, 10.0, 200.0, 1, None, None, &[("public.utf8-plain-text", b"after")]);

        assert_eq!(maccy.count().unwrap(), 1, "a row written after the read began");
        let gate = within(u64::MAX);
        assert_eq!(maccy.items(&gate).unwrap().count(), 1);
    }

    #[test]
    fn a_flavour_past_the_ceiling_is_measured_and_never_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Storage.sqlite");
        let conn = fixture::create(&path, fixture::ITEMS);
        let big = vec![0u8; 3_000_000];
        fixture::item(&conn, 1, 10.0, 100.0, 1, None, None, &[("public.png", &big), ("public.utf8-plain-text", b"caption")]);
        drop(conn);

        let items = read(&path, 1_000_000);

        let png = items[0].flavors.iter().find(|f| f.uti == "public.png").unwrap();
        assert_eq!(png.len, 3_000_000);
        assert!(png.bytes.is_none(), "the bytes past the ceiling were read");
    }

    #[test]
    fn a_type_the_gate_does_not_clear_is_never_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Storage.sqlite");
        let conn = fixture::create(&path, fixture::ITEMS);
        fixture::item(&conn, 1, 10.0, 100.0, 1, None, None, &[("public.utf8-plain-text", b"x")]);
        drop(conn);
        let maccy = open(&path).unwrap();

        let items: Vec<SourceItem> = maccy.items(&all).unwrap().map(Result::unwrap).collect();

        assert_eq!(items[0].flavors[0].len, 1);
        assert!(items[0].flavors[0].bytes.is_none());
    }

    #[test]
    fn a_copy_of_several_files_lists_every_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Storage.sqlite");
        let conn = fixture::create(&path, fixture::ITEMS);
        fixture::item(
            &conn,
            1,
            10.0,
            100.0,
            1,
            None,
            None,
            &[("public.file-url", b"file:///tmp/one"), ("public.file-url", b"file:///tmp/two"), ("public.utf8-plain-text", b"one\ntwo")],
        );
        drop(conn);

        let items = read(&path, u64::MAX);

        assert_eq!(items[0].files, ["file:///tmp/one", "file:///tmp/two"]);
        assert_eq!(items[0].flavors.iter().filter(|f| f.uti == "public.file-url").count(), 1);
    }

    #[test]
    fn a_copy_of_several_files_reads_its_rows_only_within_the_file_url_bound() {
        // Finding F3-8: only the first file-URL row was measured; every other was read whole.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Storage.sqlite");
        let conn = fixture::create(&path, fixture::ITEMS);
        let long = format!("file:///tmp/{}", "x".repeat(4_000));
        fixture::item(
            &conn,
            1,
            10.0,
            100.0,
            1,
            None,
            None,
            &[("public.file-url", b"file:///tmp/one"), ("public.file-url", long.as_bytes()), ("public.utf8-plain-text", b"one")],
        );
        drop(conn);

        let items = read(&path, 1_000);

        assert_eq!(items[0].files, ["file:///tmp/one"], "a row past the bound was read");
    }

    /// A binary property list of one array naming the one string `/tmp/a.pdf` `refs` times: ten
    /// bytes of path per byte of file, once `plist` builds each.
    fn shared_path_list(refs: u16) -> Vec<u8> {
        let mut bytes = b"bplist00".to_vec();
        let string_at = bytes.len();
        bytes.push(0x5A); // ASCII string of 10
        bytes.extend_from_slice(b"/tmp/a.pdf");
        let array_at = bytes.len();
        bytes.push(0xAF); // an array, its count in the int that follows
        bytes.push(0x11); // a 2-byte int
        bytes.extend_from_slice(&refs.to_be_bytes());
        bytes.extend(std::iter::repeat_n(0u8, usize::from(refs))); // every element is object 0
        let table = bytes.len();
        bytes.push(string_at as u8);
        bytes.push(array_at as u8);
        bytes.extend_from_slice(&[0; 6]);
        bytes.push(1); // offset size
        bytes.push(1); // ref size
        bytes.extend_from_slice(&2u64.to_be_bytes()); // objects
        bytes.extend_from_slice(&1u64.to_be_bytes()); // the root is the array
        bytes.extend_from_slice(&(table as u64).to_be_bytes());
        bytes
    }

    #[test]
    fn a_legacy_file_list_that_expands_past_its_own_size_is_not_parsed() {
        // Finding F3-8: `NSFilenamesPboardType` was parsed with no budget, and a binary list can
        // name one string from every element: 10 KB here is 100 KB of paths, a few MB is GBs.
        let bomb = shared_path_list(10_000);
        assert!(bomb.len() < 10_100, "{}", bomb.len());
        assert_eq!(plist::from_bytes::<Vec<String>>(&bomb).map(|p| p.len()).ok(), Some(10_000), "the premise: it parses");

        assert!(legacy_paths(&bomb).is_empty(), "the shared list was expanded");

        // A list AppKit writes shares nothing, and reads, binary or XML.
        let paths = vec!["/tmp/one.pdf".to_owned(), "/tmp/two words.pdf".to_owned()];
        let (mut binary, mut xml) = (Vec::new(), Vec::new());
        plist::to_writer_binary(&mut binary, &paths).unwrap();
        plist::to_writer_xml(&mut xml, &paths).unwrap();
        for list in [binary, xml] {
            assert_eq!(legacy_paths(&list), ["file:///tmp/one.pdf", "file:///tmp/two%20words.pdf"]);
        }
    }

    #[test]
    fn reading_maccy_changes_nothing_in_its_database() {
        use sha2::{Digest, Sha256};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Storage.sqlite");
        let conn = fixture::create(&path, fixture::ITEMS);
        for pk in 1..=20 {
            fixture::item(&conn, pk, 10.0, pk as f64, 1, None, None, &[("public.utf8-plain-text", format!("item {pk}").as_bytes())]);
        }
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
        drop(conn);
        let digest = || Sha256::digest(std::fs::read(&path).unwrap());
        let before = digest();

        assert_eq!(read(&path, u64::MAX).len(), 20);
        let gate = within(u64::MAX);
        let maccy = open(&path).unwrap();
        let _ = maccy.items(&gate).unwrap().count();
        drop(maccy);

        assert_eq!(digest(), before, "reading Maccy's history wrote to it");
    }

    #[test]
    fn reading_a_closed_maccy_leaves_no_files_beside_it() {
        // Review I5. Maccy quit cleanly: no -wal, no -shm. A read-only open of a WAL database
        // creates both when the folder is writable — a write into Maccy's container that stays.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Storage.sqlite");
        let conn = fixture::create(&path, fixture::ITEMS);
        fixture::item(&conn, 1, 10.0, 100.0, 1, None, None, &[("public.utf8-plain-text", b"x")]);
        drop(conn);
        let beside = |suffix: &str| dir.path().join(format!("Storage.sqlite{suffix}")).exists();
        assert!(!beside("-wal") && !beside("-shm"), "the fixture closed cleanly");

        assert_eq!(read(&path, u64::MAX).len(), 1);

        assert!(!beside("-wal"), "reading Maccy made a -wal beside its store");
        assert!(!beside("-shm"), "reading Maccy made a -shm beside its store");
        let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(names.len(), 1, "files beside the store: {names:?}");
    }

    #[test]
    fn a_closed_store_in_a_folder_with_a_space_and_a_question_mark_reads() {
        // The read-only open names the file by URI, so the path's characters are escaped.
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Application Support?#%");
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("Storage.sqlite");
        let conn = fixture::create(&path, fixture::ITEMS);
        fixture::item(&conn, 1, 10.0, 100.0, 1, None, None, &[("public.utf8-plain-text", b"x")]);
        drop(conn);

        assert_eq!(read(&path, u64::MAX).len(), 1);
    }

    #[test]
    fn a_text_past_the_import_cap_is_refused_unread_as_too_large() {
        // Review M5: plain text is read whole by capture, so a reader that read a text past the
        // cap into a flavour would hand the pipeline bytes it never bounds.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Storage.sqlite");
        let conn = fixture::create(&path, fixture::ITEMS);
        fixture::item(&conn, 1, 10.0, 100.0, 1, None, None, &[("public.utf8-plain-text", &[b'x'; 20])]);
        drop(conn);
        let maccy = open(&path).unwrap();
        let gate = within(10);

        let items: Vec<ReadItem> = maccy.items(&gate).unwrap().collect();

        assert!(matches!(items[0], Err(Unreadable::TooLarge)));
    }

    #[test]
    fn a_symlinked_store_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.sqlite");
        fixture::create(&real, fixture::ITEMS);
        let link = dir.path().join("Storage.sqlite");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        assert_eq!(open(&link).err(), Some(ImportError::Symlink));
    }

    #[test]
    fn a_missing_store_says_so() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(open(&dir.path().join("Storage.sqlite")).err(), Some(ImportError::NotFound));
    }

    #[test]
    fn an_unreadable_row_is_counted_not_guessed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Storage.sqlite");
        let conn = fixture::create(&path, fixture::ITEMS);
        fixture::item(&conn, 1, 10.0, 100.0, 1, None, None, &[("public.utf8-plain-text", b"fine")]);
        conn.execute("INSERT INTO ZHISTORYITEM (Z_PK, ZLASTCOPIEDAT) VALUES (2, NULL)", params![]).unwrap();
        drop(conn);
        let maccy = open(&path).unwrap();
        let gate = within(u64::MAX);

        let items: Vec<ReadItem> = maccy.items(&gate).unwrap().collect();

        assert_eq!(items.iter().filter(|i| i.is_err()).count(), 1);
        assert_eq!(items.iter().filter(|i| i.is_ok()).count(), 1);
    }
}
