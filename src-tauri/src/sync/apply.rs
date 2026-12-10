//! What a pull changes on this Mac: the resolved state, as operations on the local history.
//!
//! Pure. [`plan`] reads the resolved state, the content cached for each clip, the blobs fetched so
//! far and the fingerprint of what was last applied for each subject, and says what to do. The
//! effectful half — writing `clips` rows, notes, settings — is the app's, behind
//! [`LocalHistory`], because those writes go through `store/` functions this directory cannot
//! reach (the reindex and the census triggers live there).
//!
//! # APPLY WHAT CHANGED, AND ONLY THAT
//!
//! Each subject (a clip by hash, a note by id, a setting by key) has a FINGERPRINT of what was last
//! applied. A subject whose resolved value hashes to the same fingerprint is left alone. Three
//! things follow, each of which a naive "make the rows match the view" gets wrong:
//!
//! * **An evicted clip stays evicted.** The history limit deletes old rows locally and tells no
//!   other Mac (`local::LocalChange::Deleted` is for the user's deletes only). Its fingerprint is
//!   unchanged, so a pull does not bring it back — until something about it really changes, such as
//!   a copy on another Mac, which is a new event the user would expect to see.
//! * **A crash between the apply and the bookkeeping repeats an apply, never skips one**, because
//!   the fingerprint is written after the write succeeds. Every operation is an upsert or a removal,
//!   so repeating one is harmless.
//! * **A clip this Mac never had is never "removed"**: a tombstone removes only a subject that was
//!   applied here.
//!
//! # WHAT IS NOT APPLIED
//!
//! The clip's `id`. Ids are local row identities, and rewriting a primary key means rewriting every
//! `query_latches` row that names it — `latch::retarget`, which is the merge's
//! `ResolvedClip::superseded_ids` and is still unwritten (plan step 15). So a clip copied on two Macs
//! keeps each Mac's own id locally and converges on everything else; the resolved id is carried in
//! [`AppliedClip::id`] for the executor that will one day apply it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::Serialize;
use sha2::{Digest, Sha256};

use super::codec::{ClipContent, FlavorBody};
use super::local::{BOARDS, MEMBER_PREFIX, NOTES, NOTICES, SETTINGS, SNIPPETS};
use super::merge::{derive_preview_text, ItemKey, LocalFacts, ResolvedState};

/// The primary text flavour, which is what a preview is derived from.
pub const TEXT_UTI: &str = "public.utf8-plain-text";

/// One flavour as the apply writes it: its bytes when this Mac has them.
#[derive(Clone, PartialEq, Eq)]
pub struct AppliedFlavor {
    pub uti: String,
    pub size: u64,
    /// `None` while a blob is still downloading, and for good above `sync.maxBlobBytes`: the
    /// clip is shown with its preview and the flavour says where it is.
    pub bytes: Option<Vec<u8>>,
}

impl fmt::Debug for AppliedFlavor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "AppliedFlavor({} · {} bytes · {})", self.uti, self.size, if self.bytes.is_some() { "here" } else { "not here" })
    }
}

/// A clip as the apply writes it.
#[derive(Clone, PartialEq, Eq)]
pub struct AppliedClip {
    pub hash: String,
    /// The resolved id. Not written today — see the module comment.
    pub id: String,
    /// Derived by `merge::derive_preview_text`: the name for a hidden clip, this Mac's own text
    /// when it has it, the peer's preview otherwise.
    pub preview_text: String,
    pub utis: Vec<String>,
    pub first_copied_at: String,
    pub last_copied_at: String,
    pub copy_count: u64,
    pub pinned: bool,
    /// The ⌥-letter, only when this clip holds it in the converged namespace.
    pub pin_alias: Option<String>,
    pub label: Option<String>,
    pub secret: bool,
    pub source_bundle_id: String,
    pub source_name: String,
    pub flavors: Vec<AppliedFlavor>,
    /// Set by [`plan_with`] only, as [`ResolvedSnippet::shown_again`] is: the last state applied
    /// here was hidden and this one is shown, so another Mac showed the clip again after a hide
    /// this Mac applied — and the row, hidden here by that apply, is shown again. Without it the
    /// executor keeps a clip hidden here hidden, with its pin, name and letter
    /// (`store_history::upsert_clip`): a hide made here and not yet told — or never told, because
    /// the Nest had not heard of the clip then — is not undone by another Mac's copy of the same
    /// text (F5-1).
    pub shown_again: bool,
    /// Set by [`plan_with`] only: nothing of this clip was applied here before, or what was is a
    /// removal — so a row this Mac holds for it is its own, and a hide of that row was never told
    /// for the life the Nest holds now. The executor tells that hide, now that the Nest knows the
    /// clip (F5-1).
    pub new_here: bool,
}

impl fmt::Debug for AppliedClip {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppliedClip")
            .field("hash", &self.hash)
            .field("preview_text", &format_args!("<{} chars>", self.preview_text.chars().count()))
            .field("copy_count", &self.copy_count)
            .field("pinned", &self.pinned)
            .field("pin_alias", &self.pin_alias)
            .field("secret", &self.secret)
            .field("flavors", &self.flavors)
            .field("shown_again", &self.shown_again)
            .field("new_here", &self.new_here)
            .finish()
    }
}

/// One thing to do to this Mac's history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Apply {
    UpsertClip(Box<AppliedClip>),
    /// A large flavour's bytes, now that its blob has been fetched: a separate operation so a clip
    /// is applied as soon as its record arrives — shown with its preview — and its image follows
    /// when iCloud has downloaded it, without the clip's own fingerprint depending on what this
    /// round happened to fetch.
    AttachFlavor { hash: String, uti: String, bytes: Vec<u8> },
    RemoveClip { hash: String },
    UpsertNote { id: String, title: String, body: String, pinned: bool },
    RemoveNote { id: String },
    SetSetting { key: String, value_json: String },
    /// "History was erased on <device> at <time>": shown once, and the clips are already gone by
    /// their tombstones.
    Notice { device_name: String, erased_at: String },
    /// A clip another Mac ERASED — its "Erase everything" — erased here at once, live or held in
    /// the delete window: an erase is never a delete ⌘Z can take back, here or there.
    EraseClip { hash: String },
    /// A clip an erase names that this Mac never applied — one it had before it joined the synced
    /// copy the erase is in, which "A Mac was lost…" carried there (`local::LocalChange::ErasedCarried`):
    /// erased here, live or held, if it was last copied at or before `at`, the erase's time. One
    /// copied since is a copy after the erase, and stays.
    EraseCopiedBefore { hash: String, at: String },
    /// A board as sync resolved it ([`ResolvedBoard`]).
    UpsertBoard(Box<ResolvedBoard>),
    RemoveBoard { id: String },
    UpsertSnippet(Box<ResolvedSnippet>),
    RemoveSnippet { id: String },
    /// A note this Mac could not send (`engine::NOT_SENT`, D14) as the Nest has it: its title and
    /// pin, onto this Mac's own words, which are kept — the Nest's body is the one this Mac's change
    /// never replaced, and writing it would lose what was not sent (the final re-check #8).
    UpsertNoteTitle { id: String, title: String, pinned: bool },
}

/// A board as the resolved state has it: its name with the suffix rule applied, its key, and its
/// members `(hash, key)` in board order, the tombstone rule applied. `mentioned` is every clip the
/// board's item names, member or not: a membership here that it does not name is one the Nest
/// never had — an excluded app's — or one still on its way out, and the executor keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedBoard {
    pub id: String,
    pub name: String,
    pub position: String,
    pub members: Vec<(String, String)>,
    pub mentioned: Vec<String>,
}

/// A snippet as the resolved state has it, its name with the suffix rule applied.
#[derive(Clone, PartialEq, Eq)]
pub struct ResolvedSnippet {
    pub id: String,
    pub name: String,
    pub body: String,
    pub secret: bool,
    /// Set by [`plan_with`] only: the last state applied here was hidden and this one is shown, so
    /// another Mac showed it again after the hide this Mac applied — and the snippet, hidden here
    /// by that apply, is shown again. Without it the executor keeps a snippet hidden here hidden
    /// (`store::snippets::apply_synced`), which is right for a hide made here and not yet told,
    /// and wrong for one that came from the Nest: the other Mac showed it, this one never would.
    pub shown_again: bool,
}

impl fmt::Debug for ResolvedSnippet {
    /// A body is the user's writing: its length, never its text.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedSnippet")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("body", &format_args!("<{} chars>", self.body.chars().count()))
            .field("secret", &self.secret)
            .field("shown_again", &self.shown_again)
            .finish()
    }
}

/// How a board's or a snippet's name is cleaned, compared and suffixed — the store's rules
/// (`store_history::StoreNames`), behind a trait so the plan stays pure. `collection` is
/// [`BOARDS`] or [`SNIPPETS`].
pub trait NameRules {
    /// The name as the store would keep it.
    fn clean(&self, collection: &str, name: &str) -> String;
    /// Its identity: two names that fold to one are one name.
    fn fold(&self, collection: &str, name: &str) -> String;
    /// `name` with the n-th suffix: `Acme (2)` for a board, `sig-2` for a snippet.
    fn suffixed(&self, collection: &str, name: &str, n: u32) -> String;
}

/// [`NameRules`] with no store behind them: whitespace collapsed, lowercased.
pub struct PlainNames;

impl NameRules for PlainNames {
    fn clean(&self, collection: &str, name: &str) -> String {
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        if name.is_empty() {
            if collection == SNIPPETS { "snippet" } else { "Board" }.to_owned()
        } else {
            name
        }
    }
    fn fold(&self, _: &str, name: &str) -> String {
        name.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
    }
    fn suffixed(&self, collection: &str, name: &str, n: u32) -> String {
        if collection == SNIPPETS {
            format!("{name}-{n}")
        } else {
            format!("{name} ({n})")
        }
    }
}

/// Every live board and snippet the resolved state holds, as this Mac applies them — the same on
/// every Mac, because each rule here is a function of the resolved set:
///
/// * **the tombstone rule** (design §5.2): a member stamped at or below its clip's tombstone is
///   not one, so a copy after a delete is not on the board, as a copy after a delete is not
///   pinned;
/// * **the suffix rule**: two live boards (or snippets) whose names fold to one are not merged —
///   the smaller id keeps the name, and the next takes the first free `Acme (2)`, `Acme (3)` (or
///   `sig-2`), free among every live name.
pub fn boards_and_snippets(view: &ResolvedState, names: &dyn NameRules) -> (Vec<ResolvedBoard>, Vec<ResolvedSnippet>) {
    let mut boards = Vec::new();
    let mut snippets = Vec::new();
    for (key, item) in view.items.iter().filter(|(_, item)| item.live) {
        let field = |name: &str| item.fields.get(name).cloned().unwrap_or_default();
        match key.collection.as_str() {
            BOARDS => {
                let mut members = Vec::new();
                let mut mentioned = Vec::new();
                for (name, stamp) in &item.stamps {
                    let Some(hash) = name.strip_prefix(MEMBER_PREFIX) else { continue };
                    mentioned.push(hash.to_owned());
                    let tombstone = view.tombstones.get(hash).map_or(0, |t| t.existence_lamport);
                    if let Some(member_key) = item.fields.get(name).filter(|_| stamp.counter > tombstone) {
                        members.push((hash.to_owned(), member_key.clone()));
                    }
                }
                members.sort_by(|a, b| (&a.1, &a.0).cmp(&(&b.1, &b.0)));
                boards.push(ResolvedBoard {
                    id: key.id.clone(),
                    name: names.clean(BOARDS, &field("name")),
                    position: field("position"),
                    members,
                    mentioned,
                });
            }
            SNIPPETS => snippets.push(ResolvedSnippet {
                id: key.id.clone(),
                name: names.clean(SNIPPETS, &field("name")),
                body: field("body"),
                secret: field("secret") == "true",
                shown_again: false,
            }),
            _ => {}
        }
    }
    suffix(BOARDS, &mut boards, names, |b| (&b.id, &mut b.name));
    suffix(SNIPPETS, &mut snippets, names, |s| (&s.id, &mut s.name));
    (boards, snippets)
}

/// The suffix rule over one collection, in place.
fn suffix<T>(collection: &str, items: &mut [T], names: &dyn NameRules, parts: impl Fn(&mut T) -> (&String, &mut String)) {
    let mut groups: BTreeMap<String, Vec<(String, usize)>> = BTreeMap::new();
    for (at, item) in items.iter_mut().enumerate() {
        let (id, name) = parts(item);
        groups.entry(names.fold(collection, name)).or_default().push((id.clone(), at));
    }
    let mut taken: BTreeSet<String> = groups.keys().cloned().collect();
    for group in groups.values_mut() {
        group.sort();
        for (_, at) in group.iter().skip(1) {
            let (_, name) = parts(&mut items[*at]);
            let base = name.clone();
            for n in 2.. {
                let candidate = names.suffixed(collection, &base, n);
                if taken.insert(names.fold(collection, &candidate)) {
                    *name = candidate;
                    break;
                }
            }
        }
    }
}

/// An operation, the subject it is about, and the fingerprint to record once it has been applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Planned {
    pub subject: String,
    pub fingerprint: Vec<u8>,
    pub op: Apply,
}

/// The app's side of the apply.
pub trait LocalHistory {
    /// Do one operation. An error is reported and the subject's fingerprint is not recorded, so the
    /// next round tries again.
    fn apply(&mut self, op: &Apply) -> Result<(), String>;
    /// The bytes of a flavour this Mac holds on disk, for a blob being published.
    fn read_file(&self, path: &str) -> Option<Vec<u8>>;
    /// The bytes of clip `hash`'s flavour of type `uti`, as this Mac holds them — inline or on disk,
    /// copied here or attached from another Mac — for a blob another Mac gave up on, or that this
    /// Mac finds cut in the folder, SENT AGAIN (`Engine::round`, step 6b). `None` when it holds none.
    fn flavour_bytes(&self, _hash: &str, _uti: &str) -> Option<Vec<u8>> {
        None
    }
    /// How this Mac's store cleans, compares and suffixes a board's or a snippet's name.
    fn names(&self) -> &dyn NameRules {
        &PlainNames
    }
    /// A round's operations are all applied: whatever the history keeps about them in memory
    /// (the boards' index) is read again now, once.
    fn finished(&mut self) {}
    /// Whether a flavour of clip `hash` may still be published: the clip is on this Mac and not
    /// hidden. Asked just before a blob waiting to be published is read — a clip hidden, deleted or
    /// evicted since it was stamped is not published, and its bytes leave the queue (security #2,
    /// #12).
    fn may_publish(&self, _hash: &str) -> bool {
        true
    }
    /// Whether the last [`LocalHistory::apply`] that returned `Err` WAITS rather than failed: a
    /// board or a snippet held back by a cap or by a name another one here still holds. A wait is
    /// planned again, and is not a sync problem (re-check b).
    fn take_wait(&mut self) -> bool {
        false
    }
}

const REMOVED: &[u8] = b"removed";
/// The last byte of a snippet's fingerprint: what was applied was hidden, or shown. A clip's
/// fingerprint carries [`HIDDEN_MARK`] only when what was applied was hidden ([`clip_print`]).
const HIDDEN_MARK: u8 = b'h';
const SHOWN_MARK: u8 = b's';
/// A clip erased here because another Mac erased it: past the delete window, for good.
const ERASED: &[u8] = b"erased";

/// The fingerprint of a clip this Mac erased ON ITS OWN — "Clear history on quit", or "Erase
/// everything" with sync off — and the stamp it was erased at: `erased-here <stamp>`. The other
/// Macs keep the clip; this Mac shows it again only for a copy above that stamp, and prunes its
/// own sync state of everything at or below it (`sync::prune::prune_hash_below`).
const ERASED_HERE: &str = "erased-here ";

/// [`ERASED_HERE`]'s fingerprint for `stamp`.
pub fn erased_here_mark(stamp: u64) -> Vec<u8> {
    format!("{ERASED_HERE}{stamp}").into_bytes()
}

/// The stamp a clip was erased here at, from its fingerprint; `None` for any other.
pub fn erased_here(print: &[u8]) -> Option<u64> {
    std::str::from_utf8(print).ok()?.strip_prefix(ERASED_HERE)?.parse().ok()
}

/// Whether a clip's fingerprint says sync took it off this Mac — removed by a tombstone, erased by
/// another Mac's erase, or erased here on its own — rather than that it was applied here.
pub fn gone_here(print: &[u8]) -> bool {
    print == REMOVED || print == ERASED || erased_here(print).is_some()
}

/// Whether a clip's fingerprint says this Mac APPLIED a delete of it — another Mac's delete or erase
/// took it off this Mac — as opposed to an erase made here on its own. A copy of it live here since
/// was made after that delete: what the seed rule asks (`local::to_records`).
pub fn applied_a_delete(print: &[u8]) -> bool {
    print == REMOVED || print == ERASED
}

/// Whether `clip` is one this Mac erased on its own and nobody has copied since.
fn still_erased_here(applied: &dyn Fn(&str) -> Option<Vec<u8>>, hash: &str, existence_lamport: u64) -> bool {
    applied(&format!("clip {hash}")).and_then(|p| erased_here(&p)).is_some_and(|stamp| existence_lamport <= stamp)
}

#[derive(Serialize)]
struct ClipPrint<'a> {
    id: &'a str,
    preview: String,
    utis: &'a [String],
    first: &'a str,
    last: &'a str,
    count: u64,
    pinned: bool,
    alias: &'a Option<String>,
    label: &'a Option<String>,
    secret: bool,
    source: (&'a str, &'a str),
    /// (uti, size, how it travels): the DESCRIPTOR, not whether the bytes are here, so a blob that
    /// arrives later is an `AttachFlavor` and not a second upsert.
    flavors: Vec<(String, u64, String)>,
    /// A member of a live board (design §5.3): becoming one changes the print, so a clip this Mac
    /// evicted before the membership arrived is applied again — a board member is kept, and "an
    /// evicted clip stays evicted" would leave it off the board here. Left out when false, so the
    /// print of every clip on no board is what it was.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    board: bool,
}

fn descriptor(body: &FlavorBody) -> String {
    match body {
        FlavorBody::Text { text } => format!("inline {}", hex::encode(Sha256::digest(text.as_bytes()))),
        FlavorBody::Hex { hex: h } => format!("inline {}", hex::encode(Sha256::digest(h.as_bytes()))),
        FlavorBody::Blob { name } => format!("blob {name}"),
        FlavorBody::TooLarge => "too large".to_owned(),
    }
}

fn fingerprint_clip(c: &AppliedClip, content: &ClipContent, board: bool) -> Vec<u8> {
    let print = ClipPrint {
        id: &c.id,
        preview: hex::encode(Sha256::digest(c.preview_text.as_bytes())),
        utis: &c.utis,
        first: &c.first_copied_at,
        last: &c.last_copied_at,
        count: c.copy_count,
        pinned: c.pinned,
        alias: &c.pin_alias,
        label: &c.label,
        secret: c.secret,
        source: (&c.source_bundle_id, &c.source_name),
        flavors: content.flavors.iter().map(|f| (f.uti.clone(), f.size, descriptor(&f.body))).collect(),
        board,
    };
    Sha256::digest(serde_json::to_vec(&print).unwrap_or_default()).to_vec()
}

/// A clip's fingerprint as the plan records it: keyed, and — for a hidden clip only — followed by
/// [`HIDDEN_MARK`], so a show after a hide this Mac applied is known for one
/// ([`AppliedClip::shown_again`]). A shown clip's fingerprint is what it always was: a changed one
/// would apply every clip again, and bring back every clip this Mac evicted ("an evicted clip
/// stays evicted" rests on it).
fn clip_print(c: &AppliedClip, content: &ClipContent, board: bool, print_key: &dyn Fn(&[u8]) -> Vec<u8>) -> Vec<u8> {
    let mut print = keyed(fingerprint_clip(c, content, board), print_key);
    if c.secret {
        print.push(HIDDEN_MARK);
    }
    print
}

/// Whether `before`, a clip's recorded fingerprint, says what was applied was hidden, beside a
/// shown clip's fingerprint `shown_len` bytes long: one byte longer, and that byte the mark. No other
/// mark a clip's subject records ("removed", "erased", "erased-here <stamp>") is that.
fn applied_hidden(before: &[u8], shown_len: usize) -> bool {
    before.len() == shown_len + 1 && before.last() == Some(&HIDDEN_MARK)
}

/// What a large flavour's subject records once attached: its blob's name — and, for a member of
/// a live board, that it was attached as one, so a board member applied again after an eviction
/// gets its image back.
fn flavor_print(name: &str, board: bool) -> Vec<u8> {
    if board {
        format!("{name} board").into_bytes()
    } else {
        name.as_bytes().to_vec()
    }
}

/// Every clip on a live board, the tombstone rule applied.
fn on_live_boards(view: &ResolvedState) -> BTreeSet<String> {
    boards_and_snippets(view, &PlainNames).0.into_iter().flat_map(|b| b.members.into_iter().map(|(hash, _)| hash)).collect()
}

/// The erases the view's notices say another Mac made: `(stamp, erased_at)` — the tombstones its
/// "Erase everything" wrote carry that stamp and that time (`local::to_records`).
fn erases(view: &ResolvedState) -> BTreeSet<(u64, String)> {
    view.items
        .iter()
        .filter(|(key, item)| key.collection == NOTICES && item.live && key.id.starts_with("erased "))
        .filter_map(|(key, item)| {
            let stamp = key.id.rsplit(' ').next()?.parse().ok()?;
            Some((stamp, item.fields.get("erased_at")?.clone()))
        })
        .collect()
}

fn fingerprint_of(parts: &[&str]) -> Vec<u8> {
    let mut h = Sha256::new();
    for p in parts {
        h.update((p.len() as u64).to_le_bytes());
        h.update(p.as_bytes());
    }
    h.finalize().to_vec()
}

/// What to do. `content(hash)` is the clip content cached from its records; `blob(name)` is a
/// fetched blob's bytes; `applied(subject)` is the fingerprint last recorded.
pub fn plan(
    view: &ResolvedState,
    content: &dyn Fn(&str) -> Option<ClipContent>,
    blob: &dyn Fn(&str) -> Option<Vec<u8>>,
    applied: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> Vec<Planned> {
    plan_with(view, content, blob, applied, &PlainNames, &BTreeSet::new(), &|digest| digest.to_vec())
}

/// A fingerprint as it is recorded: the digest of what was applied, KEYED — `key` is an HMAC under
/// the Nest's at-rest key in the engine (`Engine::round`) — because `sync_applied` is a table any
/// reader of `dibs.db` can list, and a bare SHA-256 of a short body (a snippet that is a PIN, a
/// note of four digits) is a brute force away from the body (security #12). The marks a print is
/// compared by — "removed", "erased", a snippet's hidden mark — are not digests, and stay as they are.
fn keyed(digest: Vec<u8>, key: &dyn Fn(&[u8]) -> Vec<u8>) -> Vec<u8> {
    key(&digest)
}

/// A note's fingerprint as the plan records it.
fn note_print(title: &str, body: &str, pinned: bool, print_key: &dyn Fn(&[u8]) -> Vec<u8>) -> Vec<u8> {
    keyed(fingerprint_of(&[title, body, if pinned { "1" } else { "0" }]), print_key)
}

/// A board as this Mac applies it: without a member this Mac erased on its own ("Clear history on
/// quit"), named at or below the stamp it was erased at — the board here came back empty, as it
/// does with any erase of the history here, and only a membership made since puts it back.
fn board_as_applied(view: &ResolvedState, board: &mut ResolvedBoard, applied: &dyn Fn(&str) -> Option<Vec<u8>>) {
    if let Some(item) = view.items.get(&ItemKey::new(BOARDS, &board.id)) {
        board.members.retain(|(hash, _)| {
            let horizon = applied(&format!("clip {hash}")).and_then(|p| erased_here(&p));
            let stamp = item.stamps.get(&format!("{MEMBER_PREFIX}{hash}")).map_or(0, |s| s.counter);
            horizon.is_none_or(|h| stamp > h)
        });
    }
}

/// A board's fingerprint as the plan records it, of the board as [`board_as_applied`] makes it.
fn board_print(board: &ResolvedBoard, print_key: &dyn Fn(&[u8]) -> Vec<u8>) -> Vec<u8> {
    let members: Vec<String> = board.members.iter().map(|(h, k)| format!("{h}={k}")).collect();
    let mentioned = board.mentioned.join(",");
    keyed(fingerprint_of(&[&board.name, &board.position, &members.join(","), &mentioned]), print_key)
}

/// A snippet's fingerprint as the plan records it: its last byte says whether what was applied was
/// hidden, so a show after a hide this Mac applied is known for one ([`ResolvedSnippet::shown_again`]).
fn snippet_print(snippet: &ResolvedSnippet, print_key: &dyn Fn(&[u8]) -> Vec<u8>) -> Vec<u8> {
    let mut fingerprint = keyed(fingerprint_of(&[&snippet.name, &snippet.body, if snippet.secret { "1" } else { "0" }]), print_key);
    fingerprint.push(if snippet.secret { HIDDEN_MARK } else { SHOWN_MARK });
    fingerprint
}

/// What the plan would record for each live note, board and snippet the view holds, by subject
/// (`note <id>`, `board <id>`, `snippet <id>`) — the one computation [`plan_with`] makes, so a
/// caller can ask whether an item is still what this Mac last applied (`sync_applied`): the
/// reconcile tells a delete made while sync could not hear only of one that is (the final re-check
/// #9), never over a later edit from another Mac.
pub fn item_prints(
    view: &ResolvedState,
    names: &dyn NameRules,
    applied: &dyn Fn(&str) -> Option<Vec<u8>>,
    print_key: &dyn Fn(&[u8]) -> Vec<u8>,
) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let (boards, snippets) = boards_and_snippets(view, names);
    for mut board in boards {
        board_as_applied(view, &mut board, applied);
        out.insert(format!("board {}", board.id), board_print(&board, print_key));
    }
    for snippet in &snippets {
        out.insert(format!("snippet {}", snippet.id), snippet_print(snippet, print_key));
    }
    for (key, item) in view.items.iter().filter(|(key, item)| key.collection == NOTES && item.live) {
        let field = |name: &str| item.fields.get(name).cloned().unwrap_or_default();
        out.insert(format!("note {}", key.id), note_print(&field("title"), &field("body"), field("pinned") == "true", print_key));
    }
    out
}

/// The clips new here that may wait (phase 2, item 5): not applied here yet, and copied only on
/// the Macs in `held_back`, each of which has a later file still in iCloud — which may be the erase
/// of what an earlier one copied. Shown before that file is read, such a clip would be shown whole
/// and pasteable until its erase arrived. Which of them do wait, and for how long, is the engine's:
/// it bounds the wait PER CLIP (`Engine::round`, step 7a), because a Mac that goes on writing while
/// iCloud is slow always has a later file on its way, and a bound per file alone would hold its
/// clips for as long as it went on writing.
///
/// EVERY CLIP NEW HERE, whoever copied it (re-check f): a Mac's later file may hold an erase of what
/// ANY Mac copied before it — the copier's own, or a third Mac's that read the copy and then erased
/// everything. Holding only the clips the held-back Macs copied let a third Mac's erase, a file
/// late, arrive after the clip it erased had been shown here whole and pasteable.
pub fn waiting_clips(
    view: &ResolvedState,
    applied: &dyn Fn(&str) -> Option<Vec<u8>>,
    held_back: &BTreeSet<String>,
) -> BTreeSet<String> {
    if held_back.is_empty() {
        return BTreeSet::new();
    }
    view.clips
        .iter()
        .filter(|(hash, clip)| !clip.copies.components().is_empty() && applied(&format!("clip {hash}")).is_none())
        .map(|(hash, _)| hash.clone())
        .collect()
}

/// [`plan`] with this Mac's store's [`NameRules`] — what the engine runs — and the clips that wait
/// this round (`held`, from [`waiting_clips`], bounded by the engine): each is left as it is here,
/// not shown and not recorded, and planned again the next round.
///
/// `print_key` keys every fingerprint it records ([`keyed`]).
#[allow(clippy::too_many_arguments)]
pub fn plan_with(
    view: &ResolvedState,
    content: &dyn Fn(&str) -> Option<ClipContent>,
    blob: &dyn Fn(&str) -> Option<Vec<u8>>,
    applied: &dyn Fn(&str) -> Option<Vec<u8>>,
    names: &dyn NameRules,
    held: &BTreeSet<String>,
    print_key: &dyn Fn(&[u8]) -> Vec<u8>,
) -> Vec<Planned> {
    let mut out = Vec::new();
    let (boards, snippets) = boards_and_snippets(view, names);
    let on_board: BTreeSet<&str> = boards.iter().flat_map(|b| b.members.iter().map(|(hash, _)| hash.as_str())).collect();
    // Clips this Mac removed by a tombstone — held in its delete window — that are live again
    // because another Mac copied them since: the boards that name one are applied again below.
    let mut revived: BTreeSet<String> = BTreeSet::new();

    for (hash, clip) in &view.clips {
        // Erased on this Mac alone, and not copied anywhere since: it stays erased here.
        if still_erased_here(applied, hash, clip.existence_lamport) {
            continue;
        }
        if held.contains(hash) {
            continue;
        }
        let content = content(hash).unwrap_or_default();
        // A STUB: a copy whose text and flavours were erased on the Mac that made it before it was
        // published (`engine.rs`'s outbox rewrite). There is nothing to show, so it is not shown.
        if content.flavors.is_empty() && clip.peer_preview.is_empty() && applied(&format!("clip {hash}")).is_none() {
            continue;
        }
        let flavors: Vec<AppliedFlavor> = content
            .flavors
            .iter()
            // Blobs follow as `AttachFlavor`; the upsert carries what travelled inline.
            .map(|f| AppliedFlavor { uti: f.uti.clone(), size: f.size, bytes: f.body.inline_bytes() })
            .collect();
        let text = flavors
            .iter()
            .find(|f| f.uti == TEXT_UTI)
            .and_then(|f| f.bytes.as_ref())
            .map(|b| String::from_utf8_lossy(b).into_owned());
        let preview_text = derive_preview_text(clip, &LocalFacts { primary_text: text.as_deref() });
        let holds_letter = |letter: &String| view.aliases.get(letter) == Some(hash);
        let mut applied_clip = AppliedClip {
            hash: hash.clone(),
            id: clip.id.clone(),
            preview_text,
            utis: clip.utis.iter().cloned().collect(),
            first_copied_at: clip.first_copied_at.clone(),
            last_copied_at: clip.last_copied_at.clone(),
            copy_count: clip.copy_count(),
            pinned: clip.pinned.value,
            pin_alias: clip.pin_alias.value.as_set().filter(|l| holds_letter(l)).cloned(),
            label: clip.label_text().map(str::to_owned),
            secret: clip.is_secret(),
            source_bundle_id: clip.peer_provenance.source_bundle_id.clone(),
            source_name: clip.peer_provenance.source_name.clone(),
            flavors,
            shown_again: false,
            new_here: false,
        };
        let subject = format!("clip {hash}");
        let board = on_board.contains(hash.as_str());
        let fingerprint = clip_print(&applied_clip, &content, board, print_key);
        let secret = applied_clip.secret;
        let before = applied(&subject);
        if before.as_deref() != Some(&fingerprint) {
            if before.as_deref() == Some(REMOVED) {
                revived.insert(hash.clone());
            }
            applied_clip.shown_again = !secret && before.as_deref().is_some_and(|p| applied_hidden(p, fingerprint.len()));
            applied_clip.new_here = before.as_deref().is_none_or(gone_here);
            out.push(Planned { subject, fingerprint, op: Apply::UpsertClip(Box::new(applied_clip)) });
        }
        // A hidden clip's large flavours are not fetched or attached: its content is not shown,
        // and the bytes this Mac already holds stay where they are.
        if secret {
            continue;
        }
        for f in &content.flavors {
            let FlavorBody::Blob { name } = &f.body else { continue };
            let subject = format!("flavor {hash} {}", f.uti);
            let print = flavor_print(name, board);
            if applied(&subject).as_deref() == Some(print.as_slice()) {
                continue;
            }
            if let Some(bytes) = blob(name) {
                out.push(Planned {
                    subject,
                    fingerprint: print,
                    op: Apply::AttachFlavor { hash: hash.clone(), uti: f.uti.clone(), bytes },
                });
            }
        }
    }
    // A tombstone removes what was applied here. One another Mac's "Erase everything" wrote ERASES
    // it — live or already held in this Mac's delete window — so ⌘Z here cannot read it or bring
    // it back to every Mac; a delete is held for ⌘Z, as a delete made here is.
    let erased = erases(view);
    for (hash, tombstone) in &view.tombstones {
        if view.clips.contains_key(hash) {
            continue;
        }
        let subject = format!("clip {hash}");
        let erase = erased.contains(&(tombstone.existence_lamport, tombstone.deleted_at.clone()));
        match applied(&subject) {
            Some(print) if erase && print != ERASED => {
                out.push(Planned { subject, fingerprint: ERASED.to_vec(), op: Apply::EraseClip { hash: hash.clone() } });
            }
            Some(print) if !erase && print != REMOVED && print != ERASED => {
                out.push(Planned { subject, fingerprint: REMOVED.to_vec(), op: Apply::RemoveClip { hash: hash.clone() } });
            }
            // Named by an erase and never applied here: what this Mac had of it before it read the
            // erase goes too — a Mac that joins a new synced copy keeps none of what was erased
            // into it, and seeds none of it back (`local::capture`'s seed rule).
            None if erase => {
                let op = Apply::EraseCopiedBefore { hash: hash.clone(), at: tombstone.deleted_at.clone() };
                out.push(Planned { subject, fingerprint: ERASED.to_vec(), op });
            }
            _ => {}
        }
    }

    // Boards and snippets: removals first, so a board removed and one made in the same round fit
    // under the cap together.
    for (key, _) in view.items.iter().filter(|(_, item)| !item.live) {
        let (subject, op) = match key.collection.as_str() {
            BOARDS => (format!("board {}", key.id), Apply::RemoveBoard { id: key.id.clone() }),
            SNIPPETS => (format!("snippet {}", key.id), Apply::RemoveSnippet { id: key.id.clone() }),
            _ => continue,
        };
        if applied(&subject).is_some_and(|p| p != REMOVED) {
            out.push(Planned { subject, fingerprint: REMOVED.to_vec(), op });
        }
    }
    for mut board in boards {
        board_as_applied(view, &mut board, applied);
        let subject = format!("board {}", board.id);
        let fingerprint = board_print(&board, print_key);
        // A board that names a clip revived this round is applied again, unchanged or not: the
        // executor kept the clip's membership while it was held, for ⌘Z here, and a copy made
        // since on another Mac is not a ⌘Z — after a delete it is on no board (design §5.2), as
        // it is not pinned (`upsert_clip` applies the resolved pin).
        let revives_one = board.mentioned.iter().any(|hash| revived.contains(hash));
        if revives_one || applied(&subject).as_deref() != Some(&fingerprint) {
            out.push(Planned { subject, fingerprint, op: Apply::UpsertBoard(Box::new(board)) });
        }
    }
    for mut snippet in snippets {
        let subject = format!("snippet {}", snippet.id);
        let fingerprint = snippet_print(&snippet, print_key);
        let before = applied(&subject);
        if before.as_deref() != Some(&fingerprint) {
            let was_hidden = before.is_some_and(|p| p.len() == fingerprint.len() && p.last() == Some(&HIDDEN_MARK));
            snippet.shown_again = was_hidden && !snippet.secret;
            out.push(Planned { subject, fingerprint, op: Apply::UpsertSnippet(Box::new(snippet)) });
        }
    }

    for (key, item) in &view.items {
        let field = |name: &str| item.fields.get(name).cloned().unwrap_or_default();
        match key.collection.as_str() {
            NOTES => {
                let subject = format!("note {}", key.id);
                if item.live {
                    let (title, body, pinned) = (field("title"), field("body"), field("pinned") == "true");
                    let fingerprint = note_print(&title, &body, pinned, print_key);
                    if applied(&subject).as_deref() != Some(&fingerprint) {
                        out.push(Planned { subject, fingerprint, op: Apply::UpsertNote { id: key.id.clone(), title, body, pinned } });
                    }
                } else if applied(&subject).is_some_and(|p| p != REMOVED) {
                    out.push(Planned { subject, fingerprint: REMOVED.to_vec(), op: Apply::RemoveNote { id: key.id.clone() } });
                }
            }
            SETTINGS => {
                let Some(value) = item.fields.get("value").filter(|_| item.live) else { continue };
                let subject = format!("setting {}", key.id);
                let fingerprint = keyed(fingerprint_of(&[value]), print_key);
                if applied(&subject).as_deref() != Some(&fingerprint) {
                    out.push(Planned {
                        subject,
                        fingerprint,
                        op: Apply::SetSetting { key: key.id.clone(), value_json: value.clone() },
                    });
                }
            }
            NOTICES => {
                let subject = format!("notice {}", key.id);
                if item.live && applied(&subject).is_none() {
                    out.push(Planned {
                        subject,
                        fingerprint: b"shown".to_vec(),
                        op: Apply::Notice { device_name: field("device_name"), erased_at: field("erased_at") },
                    });
                }
            }
            // Boards and snippets are planned below, as a set; a collection this build does not
            // know is kept in the lattice and synced, and applied by the build that knows it.
            _ => {}
        }
    }
    out
}

/// Every blob a live, unhidden clip in the view needs and has not had attached, by name: what the
/// engine fetches before it plans.
pub fn wanted_blobs(
    view: &ResolvedState,
    content: &dyn Fn(&str) -> Option<ClipContent>,
    applied: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> Vec<String> {
    let mut out = BTreeMap::new();
    let on_board = on_live_boards(view);
    for (hash, clip) in &view.clips {
        if clip.is_secret() {
            continue;
        }
        // Erased on this Mac alone, and not copied since: nothing of it is fetched.
        if still_erased_here(applied, hash, clip.existence_lamport) {
            continue;
        }
        let Some(c) = content(hash) else { continue };
        for f in &c.flavors {
            if let FlavorBody::Blob { name } = &f.body {
                if applied(&format!("flavor {hash} {}", f.uti)) != Some(flavor_print(name, on_board.contains(hash))) {
                    out.insert(name.clone(), ());
                }
            }
        }
    }
    out.into_keys().collect()
}
