//! Recall — `next`'s G5 (`docs/superpowers/specs/2026-10-27-dibs-next-design.md`): three ways
//! to get back to something you copied that plain search cannot reach.
//!
//! | Part | What it adds | Where it lives |
//! |---|---|---|
//! | **Take me back** | the page a copy came from, and a link that reopens it *at the text* | [`source`] (capture), [`fragment`] (the link and the quote) |
//! | **Find by meaning** | on-device sentence vectors of clips, notes and vault passages, blended with the index | [`embed`], [`semantic`] (`semantic.db`), [`query`], [`hybrid`]; the vault's passages through [`VaultSource`] |
//! | **Text in images** | the words in a screenshot, searchable through the existing index | [`ocr`] |
//! | **Text out of an image** | "Copy text from image", and a note or a sticky of it, on the user's word | [`image_text`] |
//!
//! ## No change to `dibs.db`'s schema
//!
//! The owner switches back to 0.1.10, which refuses a newer schema, so nothing here migrates the
//! history. A clip's page and its image text go in `meta` (loose by contract — `sourceUrl`,
//! `ocrText`), and the vectors in a sidecar, `semantic.db`, beside the history.
//! The sidecar is derived data and nothing else: deleting it costs a re-embed, never a clip.
//!
//! ## Privacy, in one place
//!
//! - **The type gate first.** The page is read at capture only after `capture::filter` cleared
//!   the copy — a concealed copy, or one from an ignored app, keeps nothing — and only while
//!   `recall.sourceUrls` is on.
//! - **A hidden clip keeps none of it.** Hiding a clip scrubs its page and its image text from
//!   `meta` ([`scrub_hidden_meta`], called by `store::clips::set_secret`), its vector is dropped
//!   from `semantic.db`, and nothing here reads, embeds or recognises a hidden clip.
//! - **The vault's passages are the vault's to choose** ([`VaultSource`], `vault::meaning`): no
//!   note marked private, no conflict copy, nothing its index leaves out, and no passage that
//!   looks like a credential. `semantic.db` keeps their vectors only, keyed `<path>#<n>` — so it
//!   names the vault's notes, though it holds none of their text — and drops them all when
//!   Obsidian is turned off or its index erased.
//! - **Nothing leaves the Mac.** `NLEmbedding` and Vision run on the device; no URL, vector or
//!   image text is sent anywhere. Ask's `semantic_search` ([`ask::MeaningRetriever`], over
//!   [`hybrid::retrieve`]) hands back text and never a page address, so a provider cannot be sent
//!   one by accident.

pub mod ask;
pub mod back;
pub mod embed;
pub mod fragment;
pub mod hybrid;
pub mod image_text;
pub mod ocr;
pub mod query;
pub mod semantic;
pub mod source;
pub mod worker;

use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Record the page a copy came from (`recall::source`). Read at capture.
pub const KEY_SOURCE_URLS: &str = "recall.sourceUrls";
/// Embed clips, notes and vault chunks, and search by meaning (`recall::semantic`).
pub const KEY_SEMANTIC: &str = "recall.semantic";
/// Recognise the text in image clips (`recall::ocr`).
pub const KEY_OCR: &str = "recall.ocr";

/// `meta` key: the page a copy came from, already made safe to keep ([`source::sanitize`]).
pub const META_SOURCE_URL: &str = "sourceUrl";
/// `meta` key: the text Vision recognised in an image clip. `""` means "looked, found none",
/// so an image with no text is not recognised again on every pass.
pub const META_OCR_TEXT: &str = "ocrText";

/// SQL that is true of a row whose `meta_json` does not mark it hidden: the SQL half of
/// `store::clips::may_index_contents`, cheap enough for the background scans that select by it.
///
/// A substring test first — `meta` is written compact by serde (`"secret":true`), and a quote
/// inside a JSON string is escaped, so the key cannot be spelled by a clip's own text — and JSON
/// parsing only for a row whose text names the key some other way. A row this lets through is
/// still checked with `may_index_contents` once selected; what it must never do is let hidden
/// rows fill a `LIMIT` and starve the visible ones behind them.
pub(crate) const NOT_HIDDEN_SQL: &str = "(instr(meta_json, '\"secret\":true') = 0 \
     AND (instr(meta_json, '\"secret\"') = 0 OR NOT json_valid(meta_json) \
          OR COALESCE(json_extract(meta_json, '$.secret'), 0) != 1))";

/// The keys a hidden clip must not keep.
///
/// Its page and its image text are both *about its contents* — a screenshot's words are its
/// contents as text — and `meta` goes to the webview with every list. So hiding removes them
/// rather than relying on every renderer to look away. Unhiding does not bring them back: the
/// image text is recognised again by the next pass, and the page was a fact of one copy.
pub const HIDDEN_DROPS: &[&str] = &[META_SOURCE_URL, META_OCR_TEXT];

/// Remove what a hidden clip must not keep. Called by `store::clips::set_secret`, inside the
/// transaction that hides the clip, so there is no moment it is hidden and still has them.
pub fn scrub_hidden_meta(meta: &mut Map<String, Value>) {
    for key in HIDDEN_DROPS {
        meta.remove(*key);
    }
}

/// An image clip's recognised text, for the search index's body (`store::search`), from the raw
/// `meta_json` column. `None` when there is none, or it is empty.
///
/// The caller has already decided the clip's contents may be indexed
/// (`clips::may_index_contents`): a hidden clip has no `ocrText` to find, and is not asked.
pub fn ocr_text_for_index(meta_json: &str) -> Option<String> {
    let meta: Value = serde_json::from_str(meta_json).ok()?;
    meta.get(META_OCR_TEXT)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// The search index's body for a clip, with its recognised image text after it.
///
/// After, and on its own line, for the reason `store::search::indexed_body` puts a name on a line
/// of its own: a single-line query cannot match across the seam.
pub fn with_ocr_text(body: String, meta_json: &str) -> String {
    match ocr_text_for_index(meta_json) {
        Some(ocr) if body.is_empty() => ocr,
        Some(ocr) => format!("{body}\n{ocr}"),
        None => body,
    }
}

/// The name of the sidecar, beside `dibs.db`.
pub const SEMANTIC_DB: &str = "semantic.db";

/// Where `semantic.db` lives for a history in `dir`.
pub fn semantic_db_path(dir: &Path) -> PathBuf {
    dir.join(SEMANTIC_DB)
}

/// Where the vault's passages come from, for "find by meaning" — the vault's own index
/// (`vault::meaning`), behind a trait so the worker is testable with no vault and recall does not
/// reach into another module's database.
///
/// What it hands over has already been through the vault's rules: no note marked private, no
/// conflict copy, nothing the vault's ignore filters or size limit keep out of its index, and a
/// passage that looks like a credential is [`VaultChunk::Withheld`] — never text. Only vectors
/// are kept from it (`semantic.db`, keyed `<path>#<n>`, versioned by the note's mtime and size).
pub trait VaultSource: Send + Sync {
    /// A counter that moves whenever what [`VaultSource::chunks`] would answer may have changed —
    /// a note indexed, the vault switched, erased or turned off. The worker looks again only then.
    fn changes(&self) -> u64;
    /// Every passage that may be embedded, by id and version — or why there are none.
    fn chunks(&self) -> VaultChunks;
    /// The text of each id, to embed, in the order asked.
    fn texts(&self, ids: &[String]) -> Vec<(String, VaultChunk)>;
}

/// What [`VaultSource::chunks`] answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultChunks {
    /// Obsidian is off, there is no vault, or its index was erased: none of its vectors are kept.
    Off,
    /// The index is being built or is not open yet: wait, and keep what is there.
    NotReady,
    /// `(id, version)` for every passage there is.
    Ready(Vec<(String, String)>),
}

/// One passage's text, as [`VaultSource::texts`] answers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultChunk {
    Text(String),
    /// It looks like a credential, or its note was marked private since: no vector is made.
    Withheld,
    /// It is not there any more: the next look drops it.
    Gone,
}

/// Recall's shared state: the vector index and the two on-device engines.
///
/// Managed by Tauri beside `AppState` (`lib.rs`), rather than as fields of it, so the commands
/// that need it name it and nothing else changes shape.
pub struct Recall {
    pub index: semantic::SemanticIndex,
    pub embedder: Arc<dyn embed::Embedder>,
    pub recognizer: Arc<dyn ocr::Recognizer>,
    /// What searches remember between keystrokes (`hybrid::HybridCache`).
    pub hybrid: hybrid::HybridCache,
    /// Clips changed in a way the worker's cursors cannot see ([`Recall::touch_clip`]).
    touched: std::sync::Mutex<Touched>,
    /// The vault's passages, once `lib.rs` has a vault to hand over ([`Recall::set_vault`]).
    vault: std::sync::Mutex<Option<Arc<dyn VaultSource>>>,
}

/// Clips to look at again, by the step that will: embedding, and recognising an image's text.
#[derive(Default)]
struct Touched {
    embed: Vec<String>,
    ocr: Vec<String>,
}

impl Recall {
    pub fn new(
        index: semantic::SemanticIndex,
        embedder: Arc<dyn embed::Embedder>,
        recognizer: Arc<dyn ocr::Recognizer>,
    ) -> Self {
        Self {
            index,
            embedder,
            recognizer,
            hybrid: hybrid::HybridCache::default(),
            touched: std::sync::Mutex::new(Touched::default()),
            vault: std::sync::Mutex::new(None),
        }
    }

    /// Embed the vault's passages too, from `source` (the worker's [`worker::vault_step`]).
    pub fn set_vault(&self, source: Arc<dyn VaultSource>) {
        *self.vault.lock().unwrap_or_else(|p| p.into_inner()) = Some(source);
    }

    pub(crate) fn vault(&self) -> Option<Arc<dyn VaultSource>> {
        self.vault.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn touched(&self) -> std::sync::MutexGuard<'_, Touched> {
        self.touched.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// A clip renamed, shown again, or given its image text: the worker walks the history by
    /// rowid (`worker`), and an update in place moves no rowid, so it is told. The next turn
    /// embeds it again if its text or name changed, and reads an image's text again if hiding
    /// had scrubbed it. O(1), and takes no lock but this queue's — for a command on the main thread.
    pub fn touch_clip(&self, clip_id: &str) {
        let mut guard = self.touched();
        let touched: &mut Touched = &mut guard;
        for queue in [&mut touched.embed, &mut touched.ocr] {
            if !queue.iter().any(|id| id == clip_id) {
                queue.push(clip_id.to_owned());
            }
        }
    }

    /// Up to `n` clips touched for embedding, oldest first.
    pub(crate) fn take_touched_embed(&self, n: usize) -> Vec<String> {
        let mut touched = self.touched();
        let n = n.min(touched.embed.len());
        touched.embed.drain(..n).collect()
    }

    /// Clips a step walked past and ran out of time for, put first in line for the next step.
    pub(crate) fn requeue_embed(&self, clip_ids: &[String]) {
        let mut touched = self.touched();
        let mut queue: Vec<String> = clip_ids.iter().filter(|id| !touched.embed.contains(id)).cloned().collect();
        queue.append(&mut touched.embed);
        touched.embed = queue;
    }

    /// Up to `n` clips touched for text recognition, oldest first.
    pub(crate) fn take_touched_ocr(&self, n: usize) -> Vec<String> {
        let mut touched = self.touched();
        let n = n.min(touched.ocr.len());
        touched.ocr.drain(..n).collect()
    }

    pub(crate) fn has_touched(&self) -> bool {
        let touched = self.touched();
        !touched.embed.is_empty() || !touched.ocr.is_empty()
    }

    pub(crate) fn has_touched_ocr(&self) -> bool {
        !self.touched().ocr.is_empty()
    }

    /// A clip whose text the recognizer just read: embedded by it at the next turn.
    pub(crate) fn touch_for_embedding(&self, clip_id: &str) {
        let mut touched = self.touched();
        if !touched.embed.iter().any(|id| id == clip_id) {
            touched.embed.push(clip_id.to_owned());
        }
    }

    /// A clip that was just hidden (`set_clip_secret`): its vector is out of every search at once
    /// and off the disk at the worker's next turn, rather than at its next sweep. O(1) — the
    /// command runs on the main thread, and the index may be busy with a step.
    pub fn forget_clip(&self, clip_id: &str) {
        self.index.forget_soon(semantic::ItemKind::Clip, clip_id);
    }

}

/// How far recall's background work has got — `recall_status`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecallStatus {
    pub source_urls: bool,
    pub semantic: bool,
    pub ocr: bool,
    /// Which sentence model writes vectors (`apple-nl-sentence-en-r…`), and whether this Mac
    /// has one.
    pub model: String,
    pub embedder_available: bool,
    pub recognizer_available: bool,
    pub clips_embedded: u64,
    pub notes_embedded: u64,
    pub vault_chunks_embedded: u64,
    /// Image clips whose text has been read (with or without finding any), and those waiting.
    pub images_read: u64,
    pub images_waiting: u64,
}

pub fn status(
    store: &crate::store::Store,
    recall: &Recall,
    settings: &crate::settings::Settings,
) -> Result<RecallStatus, String> {
    let count = |kind| recall.index.count(kind).map_err(|e| e.to_string());
    let (read, waiting): (i64, i64) = store
        .conn()
        .query_row(
            // By substring, as the walk selects them, not by parsing every image's `meta` (each
            // carries a thumbnail of up to 16 KiB).
            &format!(
                "SELECT
                    COALESCE(SUM(instr(meta_json, '\"{ocr}\"') > 0), 0),
                    COALESCE(SUM(instr(meta_json, '\"{ocr}\"') = 0 AND {visible}), 0)
                   FROM clips
                  WHERE kind = 'image' AND deleted_at IS NULL",
                ocr = META_OCR_TEXT,
                visible = NOT_HIDDEN_SQL
            ),
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| e.to_string())?;
    Ok(RecallStatus {
        source_urls: source::enabled(settings),
        semantic: worker::semantic_enabled(settings),
        ocr: worker::ocr_enabled(settings),
        model: recall.embedder.model(),
        embedder_available: recall.embedder.available(),
        recognizer_available: recall.recognizer.available(),
        clips_embedded: count(semantic::ItemKind::Clip)?,
        notes_embedded: count(semantic::ItemKind::Note)?,
        vault_chunks_embedded: count(semantic::ItemKind::Vault)?,
        images_read: read.max(0) as u64,
        images_waiting: waiting.max(0) as u64,
    })
}

/// The identity of the history file at `db`.
///
/// Its device, inode and — where the filesystem keeps one — birth time: a history moved aside
/// and replaced, restored from a backup, or recreated is a new file, and a sidecar built from
/// the old one must not answer for it.
pub fn history_identity(db: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(db).ok()?;
    let born = meta
        .created()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    Some(format!("{}:{}:{born}", meta.dev(), meta.ino()))
}

/// The sidecar's three files in `dir`, removed. Only for a sidecar no connection in this
/// process has open: SQLite keeps writing an unlinked file it holds.
fn remove_sidecar_files(dir: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let path = dir.join(format!("{SEMANTIC_DB}{suffix}"));
        match std::fs::remove_file(&path) {
            Ok(()) => tracing::info!("recall: removed {}", path.display()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::error!("recall: could not remove {}: {e}", path.display()),
        }
    }
}

/// Open the sidecar for `store`'s history.
///
/// - **A history moved aside for damage takes its sidecar with it**: the launch that quarantined
///   it (`store.recovery()`) opened an empty history, and the vectors were built from the one
///   now beside it, so the files are removed before the open.
/// - **A sidecar built from another history is wiped** ([`semantic::SemanticIndex::bind_to_history`]
///   with [`history_identity`]): a restore from a backup, or a history recreated by hand.
/// - A sidecar that will not open is replaced by one in memory for the session (recall is
///   derived data; a clipboard manager that refused to start over it would cost the clipboard).
pub fn open_sidecar(store: &crate::store::Store) -> semantic::SemanticIndex {
    let in_memory = || semantic::SemanticIndex::open_in_memory().expect("SQLite could not open an in-memory database");
    let Some(dir) = store.dir() else {
        return in_memory();
    };
    if store.recovery().is_some() {
        remove_sidecar_files(dir);
    }
    let index = match semantic::SemanticIndex::open(&semantic_db_path(dir)) {
        Ok(index) => index,
        Err(e) => {
            tracing::warn!("recall: {SEMANTIC_DB} would not open ({e}); keeping vectors in memory");
            return in_memory();
        }
    };
    if let Some(identity) = store.path().and_then(history_identity) {
        match index.bind_to_history(&identity) {
            Ok(true) => tracing::info!("recall: {SEMANTIC_DB} was built from another history; wiped"),
            Ok(false) => {}
            Err(e) => tracing::warn!("recall: could not check whose history {SEMANTIC_DB} is: {e}"),
        }
    }
    index
}

/// The indexes open in this process, by the directory of the history they belong to — so an
/// erase of that history can erase its sidecar in place rather than unlink a file SQLite holds.
static LIVE: std::sync::Mutex<Vec<(PathBuf, std::sync::Weak<Recall>)>> = std::sync::Mutex::new(Vec::new());

/// Record `recall` as the index of the history in `dir` ([`erase_sidecar`] finds it there).
pub fn register_live(dir: &Path, recall: &Arc<Recall>) {
    let mut live = LIVE.lock().unwrap_or_else(|p| p.into_inner());
    live.retain(|(_, weak)| weak.strong_count() > 0);
    live.push((dir.to_path_buf(), Arc::downgrade(recall)));
}

/// Erase the sidecar of the history in `dir` — called by `store::trash` wherever a history is
/// erased whole: "Erase everything now", both quit doors ("Clear history when Dibs quits"),
/// and the launch that finishes an erase a logout cut short.
///
/// In place when this process has it open ([`semantic::SemanticIndex::erase`]: secure delete,
/// vacuum, empty log), and by removing its files when it has not — at launch, before
/// `recall::start` opens it.
pub fn erase_sidecar(dir: &Path) {
    let open: Vec<Arc<Recall>> = {
        let live = LIVE.lock().unwrap_or_else(|p| p.into_inner());
        live.iter().filter(|(d, _)| d == dir).filter_map(|(_, weak)| weak.upgrade()).collect()
    };
    if open.is_empty() {
        remove_sidecar_files(dir);
        return;
    }
    for recall in open {
        match recall.index.erase() {
            Ok(()) => tracing::info!("recall: the vectors went with the history"),
            Err(e) => tracing::error!("recall: could not erase {SEMANTIC_DB} with the history: {e}"),
        }
    }
}

/// Open `semantic.db` beside the history in `dir` ([`open_sidecar`]), register it for the
/// history's erases ([`erase_sidecar`]), and start the background worker.
pub fn start(
    dir: &Path,
    store: Arc<crate::store::Store>,
    settings: Arc<crate::settings::Settings>,
    embedder: Arc<dyn embed::Embedder>,
    recognizer: Arc<dyn ocr::Recognizer>,
    updated: Arc<dyn Fn(&crate::contracts::Clip) + Send + Sync>,
) -> Arc<Recall> {
    let index = open_sidecar(&store);
    let recall = Arc::new(Recall::new(index, embedder, recognizer));
    // Under the history's own directory, which is the one its erases name.
    register_live(store.dir().unwrap_or(dir), &recall);
    if let Err(e) = worker::spawn(store, recall.clone(), settings, updated) {
        tracing::error!("recall: could not start the background worker: {e}");
    }
    recall
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hiding_scrubs_the_page_and_the_image_text_and_keeps_everything_else() {
        let mut meta = json!({
            "sourceUrl": "https://example.com/a",
            "ocrText": "hunter2",
            "width": 800,
            "label": "the diagram",
        });
        scrub_hidden_meta(meta.as_object_mut().unwrap());
        assert_eq!(meta, json!({ "width": 800, "label": "the diagram" }));
    }

    #[test]
    fn forgetting_a_clip_never_waits_for_the_index() {
        let recall = Recall::new(
            semantic::SemanticIndex::open_in_memory().unwrap(),
            Arc::new(embed::FakeEmbedder::new()),
            Arc::new(ocr::NoRecognizer),
        );
        recall.index.upsert(semantic::ItemKind::Clip, "c", "m", "1", &[1.0, 0.0]).unwrap();
        let held = recall.index.hold_for_tests();
        let started = std::time::Instant::now();
        std::thread::scope(|scope| {
            let forgot = scope.spawn(|| {
                recall.forget_clip("c");
                started.elapsed()
            });
            std::thread::sleep(std::time::Duration::from_millis(400));
            drop(held);
            let took = forgot.join().unwrap();
            assert!(took < std::time::Duration::from_millis(100), "forget_clip waited {took:?} for a busy index");
        });
        // And the clip is never an answer, worker or not.
        let hits = recall.index.nearest(&[1.0, 0.0], &[semantic::ItemKind::Clip], 5, -1.0, &|_, _| true).unwrap();
        assert!(hits.iter().all(|h| h.id != "c"));
    }

    #[test]
    fn the_sql_hidden_test_agrees_with_the_store_s() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        for (meta, why) in [
            (json!({ "secret": true }).to_string(), "compact, as the store writes it"),
            ("{\"secret\": true}".to_owned(), "spelled with a space"),
            ("{\"secret\":1}".to_owned(), "as a number"),
            (json!({ "secret": false }).to_string(), "unhidden"),
            (json!({}).to_string(), "never hidden"),
            (json!({ "label": "my \"secret\":true note" }).to_string(), "the key spelled inside a name"),
            (json!({ "thumbnail": "data:image/png;base64,AAAA", "secret": true }).to_string(), "behind a thumbnail"),
        ] {
            let sql_visible: bool = conn
                .query_row(&format!("SELECT {NOT_HIDDEN_SQL} FROM (SELECT ?1 AS meta_json)"), [&meta], |r| r.get(0))
                .unwrap();
            let store_visible = crate::store::clips::may_index_contents(&meta);
            let numeric_secret = meta.contains(":1}");
            if numeric_secret {
                // The store reads only a JSON `true`; SQL also treats 1 as hidden, the safe way.
                assert!(!sql_visible, "{why}: {meta}");
            } else {
                assert_eq!(sql_visible, store_visible, "{why}: {meta}");
            }
        }
    }

    fn sidecar_files(dir: &Path) -> Vec<PathBuf> {
        ["semantic.db", "semantic.db-wal", "semantic.db-shm"]
            .iter()
            .map(|name| dir.join(name))
            .filter(|p| p.exists())
            .collect()
    }

    #[test]
    fn an_erase_of_everything_erases_a_live_index_in_place() {
        use crate::store::Store;
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("dibs.db")).unwrap();
        let recall = Arc::new(Recall::new(open_sidecar(&store), Arc::new(embed::FakeEmbedder::new()), Arc::new(ocr::NoRecognizer)));
        register_live(dir.path(), &recall);
        recall.index.upsert(semantic::ItemKind::Clip, "MARKER-LIVE-4410", "m", "1", &[1.0, 0.0]).unwrap();
        crate::store::trash::forget_everything(&store).unwrap();
        assert_eq!(recall.index.count(semantic::ItemKind::Clip).unwrap(), 0, "the erase left the vectors");
        let on_disk: Vec<u8> = sidecar_files(dir.path()).iter().flat_map(|p| std::fs::read(p).unwrap()).collect();
        assert!(!on_disk.windows(16).any(|w| w == b"MARKER-LIVE-4410"), "the erased id is still on disk");
        // Still usable: the worker carries on with an empty index.
        recall.index.upsert(semantic::ItemKind::Clip, "after", "m", "1", &[1.0, 0.0]).unwrap();
        assert_eq!(recall.index.count(semantic::ItemKind::Clip).unwrap(), 1);
    }

    #[test]
    fn a_history_moved_aside_for_damage_takes_its_sidecar_with_it() {
        use crate::store::Store;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("dibs.db");
        {
            let store = Store::open(&db).unwrap();
            let index = open_sidecar(&store);
            index.upsert(semantic::ItemKind::Clip, "old-history-clip", "m", "1", &[1.0, 0.0]).unwrap();
        }
        std::fs::write(
            crate::store::integrity::marker_path(&db),
            "2026-10-26T12:00:00Z\na query: database disk image is malformed\n",
        )
        .unwrap();
        let store = crate::store::recovery::open_or_recover(&db).unwrap();
        assert!(store.recovery().is_some(), "the premise: the history was moved aside");
        let index = open_sidecar(&store);
        assert_eq!(index.count(semantic::ItemKind::Clip).unwrap(), 0, "the moved-aside history's vectors answer for the new one");
    }

    #[test]
    fn the_image_text_follows_the_body_on_its_own_line() {
        let meta = json!({ "ocrText": "  Invoice 4471  " }).to_string();
        assert_eq!(with_ocr_text("PNG image 800×600".into(), &meta), "PNG image 800×600\nInvoice 4471");
        assert_eq!(with_ocr_text(String::new(), &meta), "Invoice 4471");
        // Looked and found none, no key, and unreadable metadata all add nothing.
        assert_eq!(with_ocr_text("x".into(), &json!({ "ocrText": "" }).to_string()), "x");
        assert_eq!(with_ocr_text("x".into(), "{}"), "x");
        assert_eq!(with_ocr_text("x".into(), "not json"), "x");
    }
}
