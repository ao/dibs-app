//! Clipy's history and snippets, 1.3 and later: a GRDB / SQLiteData database, `STRICT` tables, WAL.
//!
//! `~/Library/Application Support/com.clipy-app.Clipy/sqlite.db` (`SQLiteDataDatabase.swift`; Clipy
//! is not sandboxed). From its migrations (`Database/Migrations/SQLiteDataMigrator+V1…V4.swift`):
//! - `pasteboardHistories(id, title, pasteboardTypes, deviceID, updateAt, createdAt (V3), ocrText (V4))`,
//!   times in unix seconds, `pasteboardTypes` a JSON array of the pasteboard's types;
//! - `pasteboardHistoryAssets(pasteboardHistoryID, "index", pasteboardType, data)`, one per type and
//!   per pasteboard item — a copy of three files is three `public.file-url` assets;
//! - `snippetFolders(id, title, "index", isEnabled)` and `snippets(folderID, title, content, "index", isEnabled)`.
//!
//! **Clipy keeps passwords by default** (`ignoresConcealedPasteboardTypes` defaults to `false`) and
//! keeps `org.nspasteboard.ConcealedType` in the item's types. The reader puts every type in the
//! item's type list, asset or not, and asks the gate before it reads a byte, so none is brought.
//!
//! Clipy 1.2 and older kept a Realm file (`default.realm`) of archived Swift objects; 1.3 moves it
//! into `sqlite.db` on its first launch, and leaves the Realm file where it was.

use super::item::{
    file_rows_within, modern_uti, read_within, Cleared, ReadItem, SourceFlavor, SourceItem, SourceSnippet, Unreadable,
    LEGACY_FILENAMES,
};
use super::{columns, open_source_db, require, ImportError};
use crate::capture::classify::UTI_FILE_URL;
use rusqlite::{Connection, OptionalExtension};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The most types accepted in one item's `pasteboardTypes`: a real pasteboard lists a handful,
/// and a longer list is refused whole rather than truncated before the privacy gate sees it.
pub const MAX_TYPES: usize = 64;
/// The longest `pasteboardTypes` read: 64 KiB. A real one is a few hundred bytes; the column is
/// Clipy's to have written, so it is measured before it is read (bug class 10).
pub const MAX_TYPES_BYTES: usize = 64 * 1024;

/// How much of a snippet is read: one character past the longest body Dibs keeps, so a longer one
/// is refused as too long rather than read whole.
const SNIPPET_CHARS: usize = crate::store::snippets::MAX_BODY_CHARS + 1;
/// How much of a snippet's title: a name is made from its first word.
const TITLE_CHARS: usize = 200;

pub struct Clipy {
    conn: Connection,
    has_created_at: bool,
}

struct Row {
    id: String,
    /// `None` when longer than [`MAX_TYPES_BYTES`], which no pasteboard's list is.
    types: Option<String>,
    update_at: i64,
    created_at: Option<i64>,
}

/// Open Clipy's folder: `sqlite.db` in it, or `OldClipy` when only Clipy 1.2's `default.realm` is.
pub fn open(dir: &Path) -> Result<Clipy, ImportError> {
    let db = dir.join("sqlite.db");
    if std::fs::symlink_metadata(&db).is_err() && std::fs::symlink_metadata(dir.join("default.realm")).is_ok() {
        return Err(ImportError::OldClipy);
    }
    let conn = open_source_db(&db)?;
    let histories = columns(&conn, "pasteboardHistories")?;
    require(&histories, &["id", "pasteboardTypes", "updateAt"])?;
    require(&columns(&conn, "pasteboardHistoryAssets")?, &["pasteboardHistoryID", "index", "pasteboardType", "data"])?;
    let has_created_at = histories.iter().any(|c| c == "createdAt");
    Ok(Clipy { conn, has_created_at })
}

impl Clipy {
    pub fn count(&self) -> Result<u32, ImportError> {
        let n: i64 = self.conn.query_row(r#"SELECT COUNT(*) FROM "pasteboardHistories""#, [], |r| r.get(0))?;
        Ok(u32::try_from(n.max(0)).unwrap_or(u32::MAX))
    }

    /// Every item, newest last copy first. Clipy has no pins.
    pub fn items<'a>(&'a self, cleared: &'a Cleared<'a>) -> Result<impl Iterator<Item = ReadItem> + 'a, ImportError> {
        let created = if self.has_created_at { r#""createdAt""# } else { "NULL" };
        let mut stmt = self.conn.prepare(&format!(
            r#"SELECT "id",
                      CASE WHEN octet_length("pasteboardTypes") <= {MAX_TYPES_BYTES} THEN "pasteboardTypes" END,
                      "updateAt", {created}
                 FROM "pasteboardHistories" ORDER BY "updateAt" DESC, "id" DESC"#
        ))?;
        let rows: Vec<rusqlite::Result<Row>> = stmt
            .query_map([], |r| Ok(Row { id: r.get(0)?, types: r.get(1)?, update_at: r.get(2)?, created_at: r.get(3)? }))?
            .collect();
        Ok(rows.into_iter().map(move |row| match row {
            Ok(row) => self.item(row, cleared),
            Err(_) => Err(Unreadable::Row),
        }))
    }

    fn item(&self, row: Row, cleared: &Cleared<'_>) -> ReadItem {
        let last = unix_time(row.update_at)?;
        let first = match row.created_at {
            Some(created) if created > 0 => unix_time(created)?.min(last),
            _ => last,
        };
        let listed: Vec<String> =
            serde_json::from_str(row.types.as_deref().ok_or(Unreadable::Row)?).map_err(|_| Unreadable::Row)?;
        // Truncating this list can remove a concealed marker at the end while retaining its plain
        // text asset. Reject the row instead, so the privacy gate always sees the complete claim.
        if listed.len() > MAX_TYPES {
            return Err(Unreadable::Row);
        }

        let assets: Vec<(i64, String, u64)> = (|| -> rusqlite::Result<_> {
            let mut stmt = self.conn.prepare_cached(
                // A type name past 512 characters is no UTI; it is cut rather than read whole.
                r#"SELECT rowid, substr("pasteboardType", 1, 512), octet_length("data") FROM "pasteboardHistoryAssets"
                    WHERE "pasteboardHistoryID" = ?1 ORDER BY "index", rowid"#,
            )?;
            let rows = stmt.query_map([&row.id], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, Option<i64>>(2)?.unwrap_or(0).max(0) as u64)))?;
            rows.collect()
        })()
        .map_err(|_| Unreadable::Row)?;

        let mut flavors: Vec<(i64, SourceFlavor)> = Vec::new();
        let mut file_rows: Vec<(i64, u64)> = Vec::new();
        let mut legacy_files: Option<(i64, u64)> = None;
        for (rowid, raw, len) in assets {
            if raw == LEGACY_FILENAMES {
                legacy_files = Some((rowid, len));
                continue;
            }
            let uti = modern_uti(&raw).into_owned();
            if uti == UTI_FILE_URL {
                file_rows.push((rowid, len));
            }
            if !flavors.iter().any(|(_, f)| f.uti == uti) {
                flavors.push((rowid, SourceFlavor { uti, len, bytes: None }));
            }
        }
        // A type Clipy listed with no asset behind it — the concealed marker is one — is still on
        // the list the gate reads.
        let declared: Vec<String> = listed
            .iter()
            .filter(|raw| raw.as_str() != LEGACY_FILENAMES)
            .map(|raw| modern_uti(raw).into_owned())
            .filter(|uti| !flavors.iter().any(|(_, f)| &f.uti == uti))
            .collect();

        let mut item = SourceItem {
            flavors: flavors.iter().map(|(_, f)| SourceFlavor { uti: f.uti.clone(), len: f.len, bytes: None }).collect(),
            declared,
            files: Vec::new(),
            app: None,
            first_copied: first,
            last_copied: last,
            copies: 1,
            pinned: false,
            pin_letter: None,
        };
        let allowed = cleared(&item.types(), None);
        for ((rowid, _), flavor) in flavors.iter().zip(item.flavors.iter_mut()) {
            let Some((_, bound)) = allowed.iter().find(|(uti, _)| *uti == flavor.uti) else {
                continue;
            };
            if read_within(&flavor.uti, flavor.len, *bound)? {
                flavor.bytes = self.value(*rowid).map_err(|_| Unreadable::Row)?;
            }
        }
        if let Some(&(_, bound)) = allowed.iter().find(|(uti, _)| uti == UTI_FILE_URL) {
            for rowid in file_rows_within(file_rows, bound) {
                if let Some(url) = self.value(rowid).map_err(|_| Unreadable::Row)? {
                    item.files.push(String::from_utf8_lossy(&url).trim().to_owned());
                }
            }
        }
        // `NSFilenamesPboardType` alone, from a history older than per-item file URLs: its paths are
        // the files, and the first is the flavour that pastes.
        if item.files.is_empty() && listed.iter().any(|t| t == LEGACY_FILENAMES) {
            let as_url = vec![UTI_FILE_URL.to_owned()];
            // Cleared, and measured against the bound it was cleared with before it is read (F3-8).
            let bound = cleared(&as_url, None).into_iter().find(|(uti, _)| uti == UTI_FILE_URL).map(|(_, bound)| bound);
            if let Some((rowid, _)) = legacy_files.filter(|&(_, len)| bound.is_some_and(|bound| len <= bound)) {
                item.files = super::maccy::legacy_paths(&self.value(rowid).map_err(|_| Unreadable::Row)?.unwrap_or_default());
                if let Some(first) = item.files.first() {
                    item.flavors.push(SourceFlavor { uti: UTI_FILE_URL.into(), len: first.len() as u64, bytes: Some(first.as_bytes().to_vec()) });
                }
            }
        }
        Ok(item)
    }

    fn value(&self, rowid: i64) -> rusqlite::Result<Option<Vec<u8>>> {
        self.conn
            .prepare_cached(r#"SELECT CAST("data" AS BLOB) FROM "pasteboardHistoryAssets" WHERE rowid = ?1"#)?
            .query_row([rowid], |r| r.get::<_, Option<Vec<u8>>>(0))
            .optional()
            .map(Option::flatten)
    }

    /// Every snippet, by folder and then by its place in the folder — disabled ones too, which are
    /// still the user's text. Each body read to one character past the longest Dibs keeps.
    pub fn snippets(&self) -> Result<Vec<SourceSnippet>, ImportError> {
        if columns(&self.conn, "snippets").is_err() {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(&format!(
            r#"SELECT substr(s."title", 1, {TITLE_CHARS}), substr(s."content", 1, {SNIPPET_CHARS})
                 FROM "snippets" s LEFT JOIN "snippetFolders" f ON f."id" = s."folderID"
                ORDER BY COALESCE(f."index", 9223372036854775807), f."id", s."index", s.rowid"#
        ))?;
        let snippets = stmt
            .query_map([], |r| Ok(SourceSnippet { title: r.get(0)?, body: r.get(1)? }))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(snippets)
    }
}

/// Unix seconds as a time; a negative one is a row Dibs cannot place.
fn unix_time(seconds: i64) -> Result<SystemTime, Unreadable> {
    u64::try_from(seconds).map(|s| UNIX_EPOCH + Duration::from_secs(s)).map_err(|_| Unreadable::Row)
}

#[cfg(test)]
pub(crate) mod fixture {
    //! Clipy's own migrations, run verbatim, so the reader is tested against the database Clipy
    //! makes and not one written from memory of it.
    use rusqlite::{params, Connection};
    use std::path::Path;

    /// `SQLiteDataMigrator+V1.swift`, verbatim.
    pub const V1: &str = r#"
CREATE TABLE "pasteboardHistories" (
  "id" TEXT PRIMARY KEY NOT NULL ON CONFLICT REPLACE DEFAULT (uuid()),
  "title" TEXT NOT NULL ON CONFLICT REPLACE DEFAULT '',
  "pasteboardTypes" TEXT NOT NULL ON CONFLICT REPLACE DEFAULT '[]',
  "deviceID" TEXT,
  "updateAt" INTEGER NOT NULL ON CONFLICT REPLACE DEFAULT (unixepoch())
) STRICT;
CREATE INDEX "index_pasteboardHistories_on_updateAt"
ON "pasteboardHistories" ("updateAt");
CREATE TABLE "pasteboardHistoryAssets" (
  "id" TEXT PRIMARY KEY NOT NULL ON CONFLICT REPLACE DEFAULT (uuid()),
  "pasteboardHistoryID" TEXT NOT NULL,
  "index" INTEGER NOT NULL ON CONFLICT REPLACE DEFAULT 0,
  "pasteboardType" TEXT NOT NULL ON CONFLICT REPLACE DEFAULT '',
  "data" BLOB NOT NULL,
  FOREIGN KEY ("pasteboardHistoryID")
    REFERENCES "pasteboardHistories" ("id")
    ON DELETE CASCADE
) STRICT;
CREATE INDEX "index_pasteboardHistoryAssets_on_pasteboardHistoryID_index"
ON "pasteboardHistoryAssets" ("pasteboardHistoryID", "index");
CREATE TABLE "pasteboardHistoryThumbnailAssets" (
  "pasteboardHistoryID" TEXT PRIMARY KEY NOT NULL,
  "kind" TEXT NOT NULL ON CONFLICT REPLACE DEFAULT '',
  "data" BLOB NOT NULL,
  FOREIGN KEY ("pasteboardHistoryID")
    REFERENCES "pasteboardHistories" ("id")
    ON DELETE CASCADE
) STRICT;
CREATE TABLE "snippetFolders" (
  "id" TEXT PRIMARY KEY NOT NULL ON CONFLICT REPLACE DEFAULT (uuid()),
  "title" TEXT NOT NULL ON CONFLICT REPLACE DEFAULT '',
  "index" INTEGER NOT NULL ON CONFLICT REPLACE DEFAULT 0,
  "isEnabled" INTEGER NOT NULL ON CONFLICT REPLACE DEFAULT 1
) STRICT;
CREATE TABLE "snippets" (
  "id" TEXT PRIMARY KEY NOT NULL ON CONFLICT REPLACE DEFAULT (uuid()),
  "folderID" TEXT NOT NULL,
  "title" TEXT NOT NULL ON CONFLICT REPLACE DEFAULT '',
  "content" TEXT NOT NULL ON CONFLICT REPLACE DEFAULT '',
  "index" INTEGER NOT NULL ON CONFLICT REPLACE DEFAULT 0,
  "isEnabled" INTEGER NOT NULL ON CONFLICT REPLACE DEFAULT 1,
  FOREIGN KEY ("folderID")
    REFERENCES "snippetFolders" ("id")
    ON DELETE CASCADE
) STRICT;
CREATE INDEX "index_snippetFolders_on_index"
ON "snippetFolders" ("index");
CREATE INDEX "index_snippets_on_folderID"
ON "snippets" ("folderID");
CREATE INDEX "index_snippets_on_index"
ON "snippets" ("index");
CREATE INDEX "index_snippets_on_folderID_index"
ON "snippets" ("folderID", "index");
"#;

    /// `SQLiteDataMigrator+V2.swift`, verbatim.
    pub const V2: &str = r#"
CREATE VIRTUAL TABLE "pasteboardHistorySearches"
USING fts5(
  "id" UNINDEXED,
  "title",
  tokenize = 'trigram'
);
CREATE TRIGGER "insert_pasteboardHistories_into_pasteboardHistorySearches"
AFTER INSERT ON "pasteboardHistories"
BEGIN
  DELETE FROM "pasteboardHistorySearches"
  WHERE "id" = new."id";

  INSERT INTO "pasteboardHistorySearches" ("id", "title")
  VALUES (new."id", new."title");
END;
CREATE TRIGGER "update_pasteboardHistories_in_pasteboardHistorySearches"
AFTER UPDATE OF "id", "title" ON "pasteboardHistories"
BEGIN
  DELETE FROM "pasteboardHistorySearches"
  WHERE "id" = old."id";

  INSERT INTO "pasteboardHistorySearches" ("id", "title")
  VALUES (new."id", new."title");
END;
CREATE TRIGGER "delete_pasteboardHistories_from_pasteboardHistorySearches"
AFTER DELETE ON "pasteboardHistories"
BEGIN
  DELETE FROM "pasteboardHistorySearches"
  WHERE "id" = old."id";
END;
CREATE VIRTUAL TABLE "snippetSearches"
USING fts5(
  "id" UNINDEXED,
  "title",
  "content",
  tokenize = 'trigram'
);
CREATE TRIGGER "insert_snippets_into_snippetSearches"
AFTER INSERT ON "snippets"
BEGIN
  DELETE FROM "snippetSearches"
  WHERE "id" = new."id";

  INSERT INTO "snippetSearches" ("id", "title", "content")
  VALUES (new."id", new."title", new."content");
END;
CREATE TRIGGER "update_snippets_in_snippetSearches"
AFTER UPDATE OF "id", "title", "content" ON "snippets"
BEGIN
  DELETE FROM "snippetSearches"
  WHERE "id" = old."id";

  INSERT INTO "snippetSearches" ("id", "title", "content")
  VALUES (new."id", new."title", new."content");
END;
CREATE TRIGGER "delete_snippets_from_snippetSearches"
AFTER DELETE ON "snippets"
BEGIN
  DELETE FROM "snippetSearches"
  WHERE "id" = old."id";
END;
"#;

    /// `SQLiteDataMigrator+V3.swift`, verbatim.
    pub const V3: &str = r#"
ALTER TABLE "pasteboardHistories"
ADD COLUMN "createdAt" INTEGER NOT NULL ON CONFLICT REPLACE DEFAULT 0;
UPDATE "pasteboardHistories"
SET "createdAt" = "updateAt";
CREATE INDEX "index_pasteboardHistories_on_createdAt"
ON "pasteboardHistories" ("createdAt");
"#;

    /// `SQLiteDataMigrator+V4.swift`, verbatim.
    pub const V4: &str = r#"
ALTER TABLE "pasteboardHistories"
ADD COLUMN "ocrText" TEXT;
DROP TRIGGER "insert_pasteboardHistories_into_pasteboardHistorySearches";
DROP TRIGGER "update_pasteboardHistories_in_pasteboardHistorySearches";
DROP TRIGGER "delete_pasteboardHistories_from_pasteboardHistorySearches";
DROP TABLE "pasteboardHistorySearches";
CREATE VIRTUAL TABLE "pasteboardHistorySearches"
USING fts5(
  "id" UNINDEXED,
  "title",
  "ocrText",
  tokenize = 'trigram'
);
CREATE TRIGGER "insert_pasteboardHistories_into_pasteboardHistorySearches"
AFTER INSERT ON "pasteboardHistories"
BEGIN
  DELETE FROM "pasteboardHistorySearches"
  WHERE "id" = new."id";

  INSERT INTO "pasteboardHistorySearches" ("id", "title", "ocrText")
  VALUES (new."id", new."title", coalesce(new."ocrText", ''));
END;
CREATE TRIGGER "update_pasteboardHistories_in_pasteboardHistorySearches"
AFTER UPDATE OF "id", "title", "ocrText" ON "pasteboardHistories"
BEGIN
  DELETE FROM "pasteboardHistorySearches"
  WHERE "id" = old."id";

  INSERT INTO "pasteboardHistorySearches" ("id", "title", "ocrText")
  VALUES (new."id", new."title", coalesce(new."ocrText", ''));
END;
CREATE TRIGGER "delete_pasteboardHistories_from_pasteboardHistorySearches"
AFTER DELETE ON "pasteboardHistories"
BEGIN
  DELETE FROM "pasteboardHistorySearches"
  WHERE "id" = old."id";
END;
INSERT INTO "pasteboardHistorySearches" ("id", "title", "ocrText")
SELECT "id", "title", coalesce("ocrText", '')
FROM "pasteboardHistories";
"#;

    /// `uuid()`, which SQLiteData registers on Clipy's connection and its column defaults name.
    /// SQLite resolves every default when it prepares an `INSERT`, so without it no row can be
    /// written; the reader never evaluates one, so it needs nothing.
    unsafe extern "C" fn uuid(
        ctx: *mut rusqlite::ffi::sqlite3_context,
        _argc: std::ffi::c_int,
        _argv: *mut *mut rusqlite::ffi::sqlite3_value,
    ) {
        // SAFETY: `ctx` is the context SQLite called this function with, and the text is a static
        // NUL-terminated string, so `-1` and `SQLITE_STATIC` hold.
        unsafe {
            rusqlite::ffi::sqlite3_result_text(ctx, c"00000000-0000-7000-8000-000000000000".as_ptr(), -1, rusqlite::ffi::SQLITE_STATIC());
        }
    }

    /// `migrations` run in order on a new database at `path`, as Clipy's `DatabaseMigrator` runs them.
    pub fn create(path: &Path, migrations: &[&str]) -> Connection {
        let conn = Connection::open(path).unwrap();
        // SAFETY: the handle is this open connection's, used on this thread while it is alive; the
        // name is NUL-terminated, and `uuid` matches SQLite's scalar-function signature.
        let registered = unsafe {
            rusqlite::ffi::sqlite3_create_function_v2(
                conn.handle(),
                c"uuid".as_ptr(),
                0,
                rusqlite::ffi::SQLITE_UTF8,
                std::ptr::null_mut(),
                Some(uuid),
                None,
                None,
                None,
            )
        };
        assert_eq!(registered, rusqlite::ffi::SQLITE_OK);
        conn.execute_batch("PRAGMA journal_mode = WAL;").unwrap();
        for sql in migrations {
            conn.execute_batch(sql).unwrap();
        }
        conn
    }

    pub fn history(conn: &Connection, id: &str, types: &str, update_at: i64, assets: &[(&str, &[u8])]) {
        conn.execute(
            r#"INSERT INTO "pasteboardHistories" ("id", "title", "pasteboardTypes", "updateAt") VALUES (?1, 'title', ?2, ?3)"#,
            params![id, types, update_at],
        )
        .unwrap();
        for (index, (uti, data)) in assets.iter().enumerate() {
            conn.execute(
                r#"INSERT INTO "pasteboardHistoryAssets" ("id", "pasteboardHistoryID", "index", "pasteboardType", "data")
                   VALUES (?1, ?2, ?3, ?4, ?5)"#,
                params![format!("{id}-{index}"), id, index as i64, uti, data],
            )
            .unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    fn within(bound: u64) -> impl Fn(&[String], Option<&str>) -> Vec<(String, u64)> {
        move |types: &[String], _: Option<&str>| types.iter().map(|t| (t.clone(), bound)).collect()
    }

    fn all_migrations() -> [&'static str; 4] {
        [fixture::V1, fixture::V2, fixture::V3, fixture::V4]
    }

    fn read(dir: &Path) -> Vec<SourceItem> {
        let clipy = open(dir).unwrap();
        let gate = within(u64::MAX);
        let items: Vec<SourceItem> = clipy.items(&gate).unwrap().map(Result::unwrap).collect();
        items
    }

    #[test]
    fn a_clipy_history_reads_newest_first_with_its_assets_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let conn = fixture::create(&dir.path().join("sqlite.db"), &all_migrations());
        fixture::history(&conn, "a", r#"["public.utf8-plain-text"]"#, 100, &[("public.utf8-plain-text", b"older")]);
        fixture::history(
            &conn,
            "b",
            r#"["public.rtf","public.utf8-plain-text"]"#,
            200,
            &[("public.rtf", b"{\\rtf1 newer}"), ("public.utf8-plain-text", b"newer")],
        );
        conn.execute(r#"UPDATE "pasteboardHistories" SET "createdAt" = 150 WHERE "id" = 'b'"#, params![]).unwrap();
        drop(conn);

        let items = read(dir.path());

        assert_eq!(items.len(), 2);
        assert_eq!(items[0].flavors.iter().map(|f| f.uti.as_str()).collect::<Vec<_>>(), ["public.rtf", "public.utf8-plain-text"]);
        assert_eq!(items[0].flavors[1].bytes.as_deref(), Some(&b"newer"[..]));
        assert_eq!(items[0].last_copied, UNIX_EPOCH + Duration::from_secs(200));
        assert_eq!(items[0].first_copied, UNIX_EPOCH + Duration::from_secs(150));
        assert_eq!(items[1].flavors[0].bytes.as_deref(), Some(&b"older"[..]));
        assert_eq!(open(dir.path()).unwrap().count().unwrap(), 2);
    }

    #[test]
    fn a_legacy_file_list_past_the_file_url_bound_is_never_read() {
        // Finding F3-8: Clipy's legacy branch, live whenever `public.file-url` is cleared, read the
        // list whole whatever its length.
        let mut list = Vec::new();
        plist::to_writer_xml(&mut list, &vec!["/tmp/one.pdf".to_owned()]).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let conn = fixture::create(&dir.path().join("sqlite.db"), &all_migrations());
        fixture::history(&conn, "a", r#"["NSFilenamesPboardType"]"#, 100, &[("NSFilenamesPboardType", list.as_slice())]);
        drop(conn);
        let clipy = open(dir.path()).unwrap();
        let items = |bound: u64| -> Vec<SourceItem> {
            let gate = within(bound);
            clipy.items(&gate).unwrap().map(Result::unwrap).collect()
        };

        assert_eq!(items(u64::MAX)[0].files, ["file:///tmp/one.pdf"], "the premise: within its bound it reads");
        assert!(items(list.len() as u64 - 1)[0].files.is_empty(), "a list past the bound was read");
    }

    #[test]
    fn a_clipy_store_from_before_createdat_still_reads() {
        let dir = tempfile::tempdir().unwrap();
        let conn = fixture::create(&dir.path().join("sqlite.db"), &[fixture::V1, fixture::V2]);
        fixture::history(&conn, "a", r#"["public.utf8-plain-text"]"#, 100, &[("public.utf8-plain-text", b"x")]);
        drop(conn);

        let items = read(dir.path());

        assert_eq!(items[0].first_copied, items[0].last_copied);
        assert_eq!(items[0].last_copied, UNIX_EPOCH + Duration::from_secs(100));
    }

    #[test]
    fn clipys_declared_concealed_type_reaches_the_gate() {
        // Clipy keeps a password with `ConcealedType` among its types and no asset for it. A reader
        // that listed only the assets handed the gate plain text.
        let dir = tempfile::tempdir().unwrap();
        let conn = fixture::create(&dir.path().join("sqlite.db"), &all_migrations());
        fixture::history(
            &conn,
            "a",
            r#"["public.utf8-plain-text","org.nspasteboard.ConcealedType"]"#,
            100,
            &[("public.utf8-plain-text", b"hunter2")],
        );
        drop(conn);
        let clipy = open(dir.path()).unwrap();
        let asked = std::cell::RefCell::new(Vec::new());
        let gate = |types: &[String], _: Option<&str>| {
            asked.borrow_mut().push(types.to_vec());
            Vec::new()
        };

        let items: Vec<SourceItem> = clipy.items(&gate).unwrap().map(Result::unwrap).collect();

        assert_eq!(items[0].declared, ["org.nspasteboard.ConcealedType"]);
        assert!(items[0].flavors[0].bytes.is_none(), "the password was read though the gate cleared nothing");
        assert_eq!(
            *asked.borrow(),
            [vec!["public.utf8-plain-text".to_owned(), "org.nspasteboard.ConcealedType".to_owned()]]
        );
    }

    #[test]
    fn an_old_clipy_says_how_to_move_its_history() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("default.realm"), b"realm").unwrap();
        assert_eq!(open(dir.path()).err(), Some(ImportError::OldClipy));

        // Once 1.3 has moved it, the Realm file stays beside `sqlite.db`, and `sqlite.db` is read.
        fixture::create(&dir.path().join("sqlite.db"), &all_migrations());
        assert!(open(dir.path()).is_ok());
    }

    #[test]
    fn clipy_snippets_come_with_their_titles_and_bodies() {
        let dir = tempfile::tempdir().unwrap();
        let conn = fixture::create(&dir.path().join("sqlite.db"), &all_migrations());
        conn.execute_batch(
            r#"INSERT INTO "snippetFolders" ("id", "title", "index") VALUES ('f2', 'Second', 1), ('f1', 'First', 0);
               INSERT INTO "snippets" ("id", "folderID", "title", "content", "index") VALUES
                 ('s3', 'f2', 'Addr', '1 Main St', 0),
                 ('s2', 'f1', 'Bye', 'Cheers', 1),
                 ('s1', 'f1', 'Sig', 'Today {date}', 0);"#,
        )
        .unwrap();
        drop(conn);

        let snippets = open(dir.path()).unwrap().snippets().unwrap();

        assert_eq!(
            snippets,
            [
                SourceSnippet { title: "Sig".into(), body: "Today {date}".into() },
                SourceSnippet { title: "Bye".into(), body: "Cheers".into() },
                SourceSnippet { title: "Addr".into(), body: "1 Main St".into() },
            ]
        );
    }

    #[test]
    fn a_copy_of_several_files_in_clipy_lists_every_file() {
        let dir = tempfile::tempdir().unwrap();
        let conn = fixture::create(&dir.path().join("sqlite.db"), &all_migrations());
        fixture::history(
            &conn,
            "a",
            r#"["public.file-url","public.utf8-plain-text"]"#,
            100,
            &[("public.file-url", b"file:///tmp/one"), ("public.file-url", b"file:///tmp/two"), ("public.utf8-plain-text", b"one")],
        );
        drop(conn);

        let items = read(dir.path());

        assert_eq!(items[0].files, ["file:///tmp/one", "file:///tmp/two"]);
    }

    #[test]
    fn reading_a_closed_clipy_leaves_no_files_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        let conn = fixture::create(&dir.path().join("sqlite.db"), &all_migrations());
        fixture::history(&conn, "a", r#"["public.utf8-plain-text"]"#, 100, &[("public.utf8-plain-text", b"x")]);
        drop(conn);

        read(dir.path());
        open(dir.path()).unwrap().snippets().unwrap();

        let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(names, [std::ffi::OsString::from("sqlite.db")], "reading Clipy made files beside its store");
    }

    #[test]
    fn a_type_list_longer_than_any_pasteboard_is_not_read() {
        // Review M5: `pasteboardTypes` is Clipy's to have written, and was read whole.
        let dir = tempfile::tempdir().unwrap();
        let conn = fixture::create(&dir.path().join("sqlite.db"), &all_migrations());
        let long = format!("[{}]", vec!["\"x\""; 40_000].join(","));
        fixture::history(&conn, "a", &long, 100, &[("public.utf8-plain-text", b"x")]);
        drop(conn);
        let clipy = open(dir.path()).unwrap();
        let gate = within(u64::MAX);

        let items: Vec<ReadItem> = clipy.items(&gate).unwrap().collect();

        assert!(matches!(items[0], Err(Unreadable::Row)));
    }

    #[test]
    fn a_type_list_past_the_bound_is_refused_instead_of_hiding_a_concealed_marker() {
        let dir = tempfile::tempdir().unwrap();
        let conn = fixture::create(&dir.path().join("sqlite.db"), &all_migrations());
        let mut types: Vec<String> = (0..MAX_TYPES).map(|index| format!("example.type-{index}")).collect();
        types.push("org.nspasteboard.ConcealedType".into());
        fixture::history(
            &conn,
            "a",
            &serde_json::to_string(&types).unwrap(),
            100,
            &[("public.utf8-plain-text", b"must stay unread")],
        );
        drop(conn);
        let clipy = open(dir.path()).unwrap();
        let gate = |listed: &[String], _: Option<&str>| {
            if listed.iter().any(|uti| uti == "org.nspasteboard.ConcealedType") {
                Vec::new()
            } else {
                listed.iter().map(|uti| (uti.clone(), u64::MAX)).collect()
            }
        };

        let items: Vec<ReadItem> = clipy.items(&gate).unwrap().collect();

        assert!(matches!(items[0], Err(Unreadable::Row)), "a truncated type list reached the privacy gate");
    }

    #[test]
    fn reading_clipy_changes_nothing_in_its_database() {
        use sha2::{Digest, Sha256};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sqlite.db");
        let conn = fixture::create(&path, &all_migrations());
        fixture::history(&conn, "a", r#"["public.utf8-plain-text"]"#, 100, &[("public.utf8-plain-text", b"x")]);
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
        drop(conn);
        let before = Sha256::digest(std::fs::read(&path).unwrap());

        read(dir.path());
        open(dir.path()).unwrap().snippets().unwrap();

        assert_eq!(Sha256::digest(std::fs::read(&path).unwrap()), before);
    }
}
