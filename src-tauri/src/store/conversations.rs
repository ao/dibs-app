//! Conversations, messages, and saved prompts — the persistent half of Ask
//! (spec §8.2).
//!
//! Reads and writes the three tables migration 2 already created. It adds no
//! schema of its own, by design: `migrations.rs` is append-only and shared, so a
//! stream that needed "just one more column" would be reaching into a file every
//! other stream depends on.
//!
//! Two decisions worth stating up front.
//!
//! **The writer is `ai::kept`**: `ask_send` and `ask_verb` wrap their event sink in
//! it, and it writes each finished turn with [`keep_turn`]. Until it existed the
//! table had no production writer at all — `append_message` was called only from
//! tests — so ⌘Y and resume read an archive that was always empty.
//!
//! **Nothing here consults `ai.keepConversationHistory`.** A store that silently
//! discarded writes depending on a setting is a store whose bugs are
//! unreproducible — the caller looks at its own successful `append_message` and
//! at an empty table and has nowhere to go. The gate belongs one level up, where
//! "do not persist this" is an explicit decision at the call site: `ai::keep_history`,
//! read per turn by the two commands that wrap their sink.
//!
//! **"Erase everything now" erases them** ([`forget_with_history`], the owner's decision of
//! 2026-11-05): every conversation and message, in the Clear sheet's erase, before its scrub, so
//! their text is overwritten in `dibs.db` and gone from its log as a clip's is. Not the saved
//! prompts, and not "Clear history when Dibs quits", whose tooltip says they are kept.
//!
//! **Timestamps come from SQLite, not from Rust.** `strftime('%Y-%m-%dT%H:%M:%fZ',
//! 'now')` produces exactly the ISO 8601 UTC shape `contracts::Clip` already uses
//! and that the `updated_at DESC` index sorts correctly as text. It also means
//! one clock orders every row, rather than a mix of clocks that could disagree.

use crate::ai::provider::{Message, Role, Usage};
use crate::store::{Result, Store, StoreError};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;
use thiserror::Error;

/// The one timestamp expression used by every write in this module, so no two
/// rows can disagree about what "now" looks like. Millisecond precision, because
/// two messages in the same conversation can land in the same second and the
/// list has to stay in order.
const NOW: &str = "strftime('%Y-%m-%dT%H:%M:%fZ','now')";

/// The columns every conversation read selects, in the order `row_to_conversation`
/// expects. One constant rather than four copies: a column added to one query and
/// not another is a silent mis-mapping, not a compile error.
const CONVERSATION_COLUMNS: &str =
    "id, title, provider, model, created_at, updated_at";

/// One Ask thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    /// uuidv7 — time-sortable, so id order matches creation order and ties in
    /// `updated_at` break deterministically.
    pub id: String,
    /// Empty until something names it. Not `Option`, because the column is
    /// `NOT NULL DEFAULT ''` and two ways to spell "unnamed" is one too many.
    pub title: String,
    /// The `ProviderId::as_str()` in force when the thread started.
    pub provider: String,
    pub model: String,
    /// ISO 8601 UTC.
    pub created_at: String,
    /// ISO 8601 UTC. Bumped by `append_message`, so "recent" means "recently
    /// spoken in" rather than "recently created" — which is what a resumable
    /// archive needs.
    pub updated_at: String,
}

/// One turn, as stored.
///
/// Distinct from `ai::provider::Message` because a row has an identity, a time,
/// and a usage report that a request payload has no business carrying.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredMessage {
    pub id: String,
    pub conversation_id: String,
    pub role: Role,
    pub content: String,
    pub created_at: String,
    /// `None` when the provider reported nothing, which is the normal case for a
    /// local model.
    pub usage: Option<Usage>,
}

impl StoredMessage {
    /// The request-shaped view of this row.
    ///
    /// Exists so resuming a thread for a follow-up (spec §8.2's `↵`) is a
    /// projection rather than a translation: providers are stateless, so a
    /// follow-up means resending history, and a second vocabulary for "a turn"
    /// would be a second thing to keep in sync.
    pub fn as_message(&self) -> Message {
        Message {
            role: self.role,
            content: self.content.clone(),
        }
    }
}

/// A thread and its turns, in order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadedConversation {
    pub conversation: Conversation,
    pub messages: Vec<StoredMessage>,
}

impl LoadedConversation {
    /// The turns as a provider request payload, ready to have the new user turn
    /// appended.
    pub fn as_messages(&self) -> Vec<Message> {
        self.messages.iter().map(StoredMessage::as_message).collect()
    }
}

// ─── Conversations ───────────────────────────────────────────────────────────

/// Start a thread.
///
/// The provider and model are recorded at creation because they are properties
/// of the conversation, not of the app's current settings: reopening a thread a
/// week later should show what actually answered it, even if the default has
/// changed since.
pub fn create(store: &Store, provider: &str, model: &str, title: &str) -> Result<Conversation> {
    let conn = store.conn();
    let id = new_id();

    // `'now'` is evaluated once per statement, so created_at and updated_at are
    // guaranteed equal rather than merely likely to be.
    let (created_at, updated_at): (String, String) = conn.query_row(
        &format!(
            "INSERT INTO conversations (id, title, provider, model, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, {NOW}, {NOW})
             RETURNING created_at, updated_at"
        ),
        params![id, title, provider, model],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;

    Ok(Conversation {
        id,
        title: title.to_owned(),
        provider: provider.to_owned(),
        model: model.to_owned(),
        created_at,
        updated_at,
    })
}

/// Append a turn and mark the thread as active.
///
/// The insert and the `updated_at` bump run in one transaction: a message that
/// landed without its conversation moving to the top of the archive would be a
/// message the user cannot find again.
pub fn append_message(
    store: &Store,
    conversation_id: &str,
    role: Role,
    content: &str,
    usage: Option<Usage>,
) -> Result<StoredMessage> {
    let mut conn = store.conn();
    let tx = conn.transaction()?;

    let id = new_id();
    let usage_json = usage
        .map(|u| serde_json::to_string(&u))
        .transpose()
        // The only way this fails is a serde bug on two u32 fields; mapping it to
        // a store error keeps the signature honest without inventing a variant.
        .map_err(|e| StoreError::Sqlite(rusqlite::Error::ToSqlConversionFailure(Box::new(e))))?;

    // A message whose conversation does not exist is rejected by the foreign key
    // rather than orphaned — `store::init` turns `foreign_keys` on for exactly
    // this class of guarantee.
    let created_at: String = tx.query_row(
        &format!(
            "INSERT INTO messages (id, conversation_id, role, content, created_at, token_usage_json)
             VALUES (?1, ?2, ?3, ?4, {NOW}, ?5)
             RETURNING created_at"
        ),
        params![id, conversation_id, role.as_str(), content, usage_json],
        |row| row.get(0),
    )?;

    tx.execute(
        &format!("UPDATE conversations SET updated_at = {NOW} WHERE id = ?1"),
        params![conversation_id],
    )?;
    tx.commit()?;

    Ok(StoredMessage {
        id,
        conversation_id: conversation_id.to_owned(),
        role,
        content: content.to_owned(),
        created_at,
        usage,
    })
}

/// The assistant half of a kept turn: whatever text arrived, and the provider's token report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeptAnswer<'a> {
    pub text: &'a str,
    pub usage: Option<Usage>,
    /// The clips cited anywhere in what the turn sent — the thread the panel resent, less what a clip
    /// hidden since took out of it (`ipc::commands::resendable`), or a verb's clip. The answer was made from all of it, so a clip among them that is hidden by the
    /// time the turn is kept takes the answer with it (`keep_turn`).
    ///
    /// Only clips *linked* in what was sent (`dibs://clip/<id>`, `sync::derived::cited_clips`),
    /// and a verb's own. Not a clip whose text went without its link (a shell run's output with a
    /// clip as its stdin, which the hide's scrub cannot find either), nor one a look-up found during
    /// this turn: an answer citing that one is caught by its own text, one quoting it unlinked is
    /// not. And a follow-up to a verb card in the panel would slip past it, though the scrub finds
    /// its thread: the card's question there is "Summary: <label>" (`useAsk.ts`), and only the kept
    /// copy carries the link (`kept_verb_question`). Nothing makes one today: ⌘J refuses a verb
    /// card, a new card is a new thread (`useFieldAsk.ts`), and a resumed one replays the kept
    /// question, link and all. If a verb card ever takes a follow-up in memory, its thread must
    /// carry the link as well, or an answer that streams across the hide is kept with the clip's
    /// text — and the next follow-up resends it, since `resendable` finds a hidden clip by its link
    /// too.
    pub sent_clips: &'a [String],
}

/// Keep one Ask turn — its question and, if any text arrived, its answer — in one transaction.
///
/// Creates the conversation if `conversation_id` has no row, with `provider`, `model` and an empty
/// title, which are never changed after (`create`'s doc: reopening a thread shows what answered
/// it, and its follow-ups go there). Then appends `question` as the user's message and `answer`,
/// unless it is `None` or blank, as the assistant's, and bumps `updated_at`. Returns whether the
/// row was created.
///
/// The id is the caller's, not `new_id()`'s: the panel names a conversation before its first
/// token can arrive and every `ai:*` event of it is tagged with that name (`useAsk.ts`,
/// `newConversationId`), so the row ⌘Y resumes must be found under the same one.
///
/// One transaction, so a crash between the halves cannot leave a question whose answer is lost
/// with nothing to say so, nor an answer with no question; and `append_message` is not called,
/// because it opens a transaction of its own.
pub fn keep_turn(
    store: &Store,
    conversation_id: &str,
    provider: &str,
    model: &str,
    question: &str,
    answer: Option<KeptAnswer<'_>>,
) -> Result<bool> {
    let mut conn = store.conn();
    let tx = conn.transaction()?;

    // `DO NOTHING`, not `OR REPLACE`: a replace deletes the row, and `ON DELETE CASCADE` would take
    // every message of the thread with it.
    tx.execute(
        &format!(
            "INSERT INTO conversations (id, title, provider, model, created_at, updated_at)
             VALUES (?1, '', ?2, ?3, {NOW}, {NOW})
             ON CONFLICT(id) DO NOTHING"
        ),
        params![conversation_id, provider, model],
    )?;
    let created = tx.changes() > 0;

    let answer = answer.filter(|a| !a.text.trim().is_empty());
    // A clip hidden while this turn streamed was hidden after `set_secret`'s scrub ran over the
    // archive, so the write is the last chance to keep it out — under the same lock the hide
    // takes, so one of the two always sees the other.
    let question_hidden = cites_a_hidden_clip(&tx, question)?;
    let answer_hidden = match answer {
        // Decided from what the turn sent, not from what the thread holds (REREVIEW2 N9): a follow-up
        // that streamed across the hide sent the clip from the panel's memory, and its answer goes;
        // a resumed thread resent only the sentences that replaced it, and its answer stays.
        Some(a) => {
            question_hidden
                || cites_a_hidden_clip(&tx, a.text)?
                || any_hidden(&tx, a.sent_clips.iter().map(String::as_str))?
        }
        None => false,
    };
    let question = if question_hidden { HIDDEN_QUESTION } else { question };
    let answer = answer.map(|a| KeptAnswer { text: if answer_hidden { HIDDEN_ANSWER } else { a.text }, ..a });
    let usage_json = answer
        .and_then(|a| a.usage)
        .map(|u| serde_json::to_string(&u))
        .transpose()
        .map_err(|e| StoreError::Sqlite(rusqlite::Error::ToSqlConversionFailure(Box::new(e))))?;

    let turn = [
        Some((Role::User, question, None)),
        answer.map(|a| (Role::Assistant, a.text, usage_json)),
    ];
    for (role, content, usage_json) in turn.into_iter().flatten() {
        // `new_id()` is a uuidv7 and monotonic within the process, so when both halves land in one
        // millisecond the `id` tie-break in `messages_for` still reads the question first.
        tx.execute(
            &format!(
                "INSERT INTO messages (id, conversation_id, role, content, created_at, token_usage_json)
                 VALUES (?1, ?2, ?3, ?4, {NOW}, ?5)"
            ),
            params![new_id(), conversation_id, role.as_str(), content, usage_json],
        )?;
    }

    tx.execute(
        &format!("UPDATE conversations SET updated_at = {NOW} WHERE id = ?1"),
        params![conversation_id],
    )?;
    tx.commit()?;
    Ok(created)
}

// ─── A clip hidden after Ask used it ─────────────────────────────────────────

/// What a kept question says in place of one that used a clip the user has since hidden.
pub const HIDDEN_QUESTION: &str =
    "This question used a clip you have since hidden, so Dibs no longer keeps its text.";
/// What a kept answer says in place of one to such a question, or one that cited the clip itself.
pub const HIDDEN_ANSWER: &str =
    "This answer used a clip you have since hidden, so Dibs no longer keeps its text.";

/// How a kept message names a clip: an @-chip's and a handed context's head, the quoted line a
/// verb's or a saved prompt's question ends with, and an answer's citation chip.
const CLIP_LINK: &str = crate::links::CLIP;

/// Whether `c` continues a clip id, by `sync::derived::cited_clips`'s grammar.
fn in_an_id(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-'
}

/// The clips `text` cites, each once.
fn cited(text: &str) -> Vec<&str> {
    let mut ids = Vec::new();
    for (at, _) in text.match_indices(CLIP_LINK) {
        let after = &text[at + CLIP_LINK.len()..];
        let id = &after[..after.find(|c: char| !in_an_id(c)).unwrap_or(after.len())];
        if !id.is_empty() && !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// Whether `text` cites `clip_id` — that id exactly, not one it is the start of.
fn cites(text: &str, clip_id: &str) -> bool {
    cited(text).contains(&clip_id)
}

/// Whether a clip `text` cites is hidden.
fn cites_a_hidden_clip(conn: &Connection, text: &str) -> rusqlite::Result<bool> {
    any_hidden(conn, cited(text))
}

/// Whether any of `ids` is a hidden clip: the archive's one read of the secret flag
/// (`tests/privacy.rs`'s census). A clip whose flags cannot be read counts as hidden, as it does
/// for the search index; one that is gone for good cannot be hidden, and its text stays.
fn any_hidden<'a>(conn: &Connection, ids: impl IntoIterator<Item = &'a str>) -> rusqlite::Result<bool> {
    for id in ids {
        let meta_json: Option<String> = conn
            .query_row("SELECT meta_json FROM clips WHERE id = ?1", [id], |row| row.get(0))
            .optional()?;
        if meta_json.is_some_and(|meta_json| !crate::store::clips::may_index_contents(&meta_json)) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The conversations with a kept message citing `clip_id`. `instr` finds the candidates and
/// [`cites`] the real ones.
fn conversations_citing_on(conn: &Connection, clip_id: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT conversation_id, content FROM messages WHERE instr(content, ?1) > 0 ORDER BY conversation_id",
    )?;
    let rows = stmt.query_map([format!("{CLIP_LINK}{clip_id}")], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut ids: Vec<String> = Vec::new();
    for row in rows {
        let (conversation, content) = row?;
        if cites(&content, clip_id) && ids.last() != Some(&conversation) {
            ids.push(conversation);
        }
    }
    Ok(ids)
}

/// How many kept conversations cite `clip_id` — what hiding it will take out, for the hide's toast.
pub fn citing_clip(store: &Store, clip_id: &str) -> Result<u32> {
    let conn = store.conn();
    Ok(conversations_citing_on(&conn, clip_id)?.len() as u32)
}

/// Take a clip the user has just hidden out of every kept conversation: each question that cites
/// it becomes [`HIDDEN_QUESTION`], and every answer from the first message citing it on — a question,
/// or an answer a look-up made from it — becomes [`HIDDEN_ANSWER`]. The user's own later questions
/// stay. Returns how many conversations changed.
///
/// Called by `clips::set_secret` inside its own transaction, so a clip is never marked hidden
/// with its text still in the archive. Whole messages rather than the clip's block: a verb's
/// question is the clip's first sixty characters, a saved prompt's has the clip's text inlined,
/// and an answer may quote any of it, so nothing short of the message is known to be clean.
/// Not undone by showing the clip again — the text is gone, as a hidden clip's preview is — and
/// `updated_at` is left alone: this is not the thread being spoken in.
pub fn redact_clip_on(conn: &Connection, clip_id: &str) -> rusqlite::Result<usize> {
    let mut changed = 0;
    for conversation in conversations_citing_on(conn, clip_id)? {
        let turns: Vec<(String, String, String)> = {
            let mut stmt = conn.prepare(
                "SELECT id, role, content FROM messages WHERE conversation_id = ?1 ORDER BY created_at ASC, id ASC",
            )?;
            let rows = stmt.query_map([&conversation], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let thread = turns.iter().map(|(_, role, content)| (role == Role::User.as_str(), content.as_str()));
        for ((id, _, _), with) in turns.iter().zip(redaction(thread, |cited| cited == clip_id)) {
            if let Some(with) = with {
                conn.execute("UPDATE messages SET content = ?2 WHERE id = ?1", params![id, with])?;
            }
        }
        changed += 1;
    }
    Ok(changed)
}

/// What hiding takes out of a thread, message by message — `(is the user's, content)` in order —
/// when `hidden` says which of the clips it cites are hidden: a question citing one becomes
/// [`HIDDEN_QUESTION`], and every answer from the first message citing one on becomes
/// [`HIDDEN_ANSWER`]; `None` keeps the message. The archive's rule ([`redact_clip_on`]), and the one
/// `ask_send` applies to the thread an open panel resends from its memory, so that a follow-up
/// sends a provider what a resumed thread would (the 0.5.0 bug hunt's release blocker).
pub fn redaction<'a>(
    thread: impl IntoIterator<Item = (bool, &'a str)>,
    hidden: impl Fn(&str) -> bool,
) -> Vec<Option<&'static str>> {
    // Whether a message so far — a question, or an answer a look-up made from the clip — cited
    // it. Not reset at the next question: the thread is resent whole with every follow-up, so
    // every answer after it was made with the clip in its context (REREVIEW N1, REREVIEW2 N8).
    let mut used_it = false;
    thread
        .into_iter()
        .map(|(from_the_user, content)| {
            let cites_it = cited(content).into_iter().any(&hidden);
            let with = if from_the_user {
                cites_it.then_some(HIDDEN_QUESTION)
            } else {
                (used_it || cites_it).then_some(HIDDEN_ANSWER)
            };
            used_it |= cites_it;
            with
        })
        .collect()
}

/// Every clip `texts` cite, each once, read as the hide reads a link ([`redaction`]).
pub fn clips_cited<'a>(texts: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for id in texts.into_iter().flat_map(cited) {
        if !ids.iter().any(|known| known == id) {
            ids.push(id.to_owned());
        }
    }
    ids
}

/// A thread with all of its turns, or `None` if there is no such thread.
///
/// `None` rather than an error, because "the user deleted it in another window"
/// is an ordinary outcome the UI handles by closing the tab, not a failure.
pub fn load(store: &Store, id: &str) -> Result<Option<LoadedConversation>> {
    let conn = store.conn();

    let conversation: Option<Conversation> = conn
        .query_row(
            &format!("SELECT {CONVERSATION_COLUMNS} FROM conversations WHERE id = ?1"),
            [id],
            row_to_conversation,
        )
        .optional()?;

    let Some(conversation) = conversation else {
        return Ok(None);
    };

    Ok(Some(LoadedConversation {
        messages: messages_for(&conn, id)?,
        conversation,
    }))
}

/// Every turn of one thread, oldest first.
fn messages_for(conn: &Connection, conversation_id: &str) -> Result<Vec<StoredMessage>> {
    let mut stmt = conn.prepare(
        "SELECT id, conversation_id, role, content, created_at, token_usage_json
           FROM messages
          WHERE conversation_id = ?1
          ORDER BY created_at ASC, id ASC",
    )?;
    let rows = stmt.query_map([conversation_id], row_to_message)?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
}

/// Delete a thread. `true` if there was one to delete.
///
/// Messages go with it through `ON DELETE CASCADE`, so there is no second call to
/// forget. Reporting whether anything was deleted lets the UI tell "removed" from
/// "already gone" without a prior read.
pub fn delete(store: &Store, id: &str) -> Result<bool> {
    let conn = store.conn();
    let affected = conn.execute("DELETE FROM conversations WHERE id = ?1", [id])?;
    Ok(affected > 0)
}

/// **"Erase everything now" erases Ask's kept conversations too** — the owner's decision of
/// 2026-11-05, which reversed the bug hunt's sentence (F2-3) that they were kept. A conversation
/// holds the text of every clip a question attached or handed over, in the same database, so an
/// erase that left them would leave that text readable. This constant is the whole of the
/// decision: [`forget_with_history`] reads it, `ipc::commands::erase_history` reads it to stop and
/// forget the turns in flight first, and the sheet's sentence
/// (`src/surfaces/clipboard/boards/eraseCopy.ts`) mirrors it —
/// `the_erase_copy_says_what_the_erase_does_to_conversations` holds the two together.
///
/// "Clear history when Dibs quits" keeps them whatever this says (`trash::forget_history_on_quit`):
/// the owner's decision is the Clear sheet's button alone.
pub const ERASE_EVERYTHING_ERASES_CONVERSATIONS: bool = true;

/// Erase everything's half here (`trash::forget_everything`): every kept conversation and every
/// message, in one transaction, while [`ERASE_EVERYTHING_ERASES_CONVERSATIONS`] says so.
///
/// **Before the erase's `Store::scrub`**, which is what makes it an erase: `secure_delete`
/// overwrites the pages the rows held, and the checkpoint empties the log that still held them.
/// The messages by name, not left to `ON DELETE CASCADE`: an erase must not rest on a pragma.
///
/// **The saved prompts stay**: they are the user's templates, not conversations.
///
/// A turn still streaming would write its thread straight back when it ends (`keep_turn` creates
/// the row), so the command forgets every turn in flight and stops them before it calls the erase
/// (`ai::kept::forget_every_conversation`, then `AiService::cancel_all`), as ⌘Y's delete does for
/// one.
pub(crate) fn forget_with_history(store: &Store) -> Result<()> {
    if !ERASE_EVERYTHING_ERASES_CONVERSATIONS {
        return Ok(());
    }
    let mut conn = store.conn();
    let tx = conn.transaction()?;
    let messages = tx.execute("DELETE FROM messages", [])?;
    let threads = tx.execute("DELETE FROM conversations", [])?;
    tx.commit()?;
    if threads > 0 || messages > 0 {
        tracing::info!("erased {threads} Ask conversations and {messages} messages with the history");
    }
    Ok(())
}

/// Name or rename a thread. `true` if there was one to rename.
pub fn rename(store: &Store, id: &str, title: &str) -> Result<bool> {
    let conn = store.conn();
    let affected = conn.execute(
        &format!("UPDATE conversations SET title = ?2, updated_at = {NOW} WHERE id = ?1"),
        params![id, title],
    )?;
    Ok(affected > 0)
}

/// How much of an opening question to keep for an archive row. A list row shows
/// one line; anything more is bytes the UI immediately throws away.
const PREVIEW_CHARS: usize = 200;

/// A conversation as the archive list renders it.
///
/// Distinct from `Conversation` because a list row needs two things a row of the
/// table does not have: how many turns it holds, and the opening question to
/// show as its label. Computing both in the same statement rather than letting
/// the caller loop is the difference between one query and one per row — the
/// archive is opened by a keystroke and sits on spec §8.1's latency budget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationSummary {
    pub id: String,
    pub title: String,
    pub provider: String,
    pub model: String,
    pub created_at: String,
    pub updated_at: String,
    pub message_count: u32,
    /// First line of the opening question, truncated. Empty for a thread whose
    /// first turn never got sent.
    pub preview: String,
}

/// Which messages of a thread a search reads.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Within {
    /// Titles, questions and answers — ⌘Y's search, where "the one where it told me the vault
    /// number" is found by the answer.
    Everything,
    /// Titles and questions only — All's, which runs on every keystroke on the store's one lock
    /// and labels its rows by the question. An answer is usually the longest text in a thread, so
    /// leaving it out is most of the cost of a `LIKE` over the archive.
    Questions,
}

/// Private metadata after a kept user message. Search and previews use only the visible prefix;
/// `vault::ask` owns the typed payload and removes this suffix before IPC.
pub(crate) const VAULT_OUTCOME_SUFFIX: &str = "\n\u{1e}dibs-vault-outcomes:";

/// The archive: recent threads, or those matching `query`, with a row label.
///
/// One entry point for both cases because the surface has one search box that
/// starts empty — a caller that had to choose between two functions would have
/// to encode "empty means everything" itself, and would eventually get it wrong
/// in one of the two places.
///
/// `LIKE` rather than FTS5 because migration 2 created no FTS table over `messages`, and a new
/// migration would make every user's first launch back up the whole history first
/// (`migrations::back_up_before_migrating`). What bounds its cost instead is `within`, and that
/// the caller runs it off the main thread.
pub fn list_summaries(store: &Store, query: &str, limit: u32, within: Within) -> Result<Vec<ConversationSummary>> {
    let trimmed = query.trim();
    // `NULL` rather than `'%%'`: a null pattern short-circuits the whole WHERE
    // clause, so the empty-query case never runs a LIKE over every message.
    let pattern = (!trimmed.is_empty()).then(|| like_pattern(trimmed));

    let conn = store.conn();
    let mut stmt = conn.prepare(
        "SELECT c.id, c.title, c.provider, c.model, c.created_at, c.updated_at,
                (SELECT COUNT(*) FROM messages m WHERE m.conversation_id = c.id),
                (SELECT m.content FROM messages m
                  WHERE m.conversation_id = c.id AND m.role = 'user'
                  ORDER BY m.created_at ASC, m.id ASC
                  LIMIT 1)
           FROM conversations c
          WHERE ?1 IS NULL
             OR c.title LIKE ?1 ESCAPE '\\'
             OR EXISTS (
                  SELECT 1 FROM messages m
                   WHERE m.conversation_id = c.id
                     AND (?3 OR m.role = 'user')
                     AND substr(
                           m.content,
                           1,
                           COALESCE(NULLIF(instr(m.content, ?4), 0) - 1, length(m.content))
                         ) LIKE ?1 ESCAPE '\\'
                )
          ORDER BY c.updated_at DESC, c.id DESC
          LIMIT ?2",
    )?;

    let answers_too = within == Within::Everything;
    let rows = stmt.query_map(params![pattern, limit as i64, answers_too, VAULT_OUTCOME_SUFFIX], |row| {
        let opening: Option<String> = row.get(7)?;
        Ok(ConversationSummary {
            id: row.get(0)?,
            title: row.get(1)?,
            provider: row.get(2)?,
            model: row.get(3)?,
            created_at: row.get(4)?,
            updated_at: row.get(5)?,
            message_count: row.get::<_, i64>(6)?.max(0) as u32,
            preview: opening.as_deref().map(first_line).unwrap_or_default(),
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
}

/// The first non-empty line of `text`, truncated to `PREVIEW_CHARS`.
///
/// Truncates by characters, not bytes, so a multi-byte character can never be
/// cut in half — a preview is rendered directly, and half a character renders as
/// a replacement glyph.
fn first_line(text: &str) -> String {
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    if line.chars().count() <= PREVIEW_CHARS {
        return line.to_owned();
    }
    let cut: String = line.chars().take(PREVIEW_CHARS).collect();
    format!("{cut}…")
}

// ─── Saved prompts ───────────────────────────────────────────────────────────

/// Why a saved prompt could not be stored.
///
/// A local error type rather than a new `StoreError` variant, because
/// `store/mod.rs` is shared and a bad keyword is not a storage failure — it is a
/// validation failure that happens to be caught on the way to storage.
#[derive(Debug, Error)]
pub enum PromptError {
    /// A keyword is typed as the first word of a query, so one that is empty or
    /// contains whitespace could never be invoked. Rejected at the write rather
    /// than stored and mysteriously inert.
    #[error("'{0}' cannot be a keyword: it must be one word with no spaces")]
    BadKeyword(String),
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// A named prompt, invoked by keyword (spec §8.2: `tr` → translate to French).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedPrompt {
    pub id: String,
    /// Normalised: trimmed and lowercased. Unique.
    pub keyword: String,
    pub title: String,
    /// May contain `{{clip}}`, `{{selection}}` and `{{query}}`. See
    /// `render_template`.
    pub template: String,
    /// `None` means "use whatever the default is at invocation time", which is
    /// what most prompts want; a value pins the prompt to one provider.
    pub provider: Option<String>,
    pub model: Option<String>,
}

impl SavedPrompt {
    /// This prompt's template with the context substituted in.
    pub fn render(&self, context: &PromptContext) -> String {
        render_template(&self.template, context)
    }
}

/// Normalise a keyword, or `None` if the string cannot be one.
///
/// Lowercased so `TR` and `tr` are the same prompt — the keyword is typed in a
/// hurry, and a case-sensitive lookup would fail in a way that looks like the
/// prompt was lost. Whitespace is rejected rather than stripped: silently turning
/// "to french" into "tofrench" would leave the user typing something that never
/// matches.
pub fn normalise_keyword(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    Some(trimmed.to_lowercase())
}

/// Create or replace the prompt with this keyword.
///
/// Upsert rather than insert-or-error because the keyword *is* the user-facing
/// identity: someone editing "tr" expects to edit the prompt they already have,
/// not to be told it exists. The row id is preserved across an update, so
/// anything holding a reference to it stays valid.
pub fn upsert_prompt(
    store: &Store,
    keyword: &str,
    title: &str,
    template: &str,
    provider: Option<&str>,
    model: Option<&str>,
) -> std::result::Result<SavedPrompt, PromptError> {
    let keyword = normalise_keyword(keyword)
        .ok_or_else(|| PromptError::BadKeyword(keyword.to_owned()))?;

    let conn = store.conn();
    let id: String = conn
        .query_row(
            "INSERT INTO saved_prompts (id, keyword, title, template, provider, model)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(keyword) DO UPDATE SET
               title = excluded.title,
               template = excluded.template,
               provider = excluded.provider,
               model = excluded.model
             RETURNING id",
            params![new_id(), keyword, title, template, provider, model],
            |row| row.get(0),
        )
        .map_err(StoreError::from)?;

    Ok(SavedPrompt {
        id,
        keyword,
        title: title.to_owned(),
        template: template.to_owned(),
        provider: provider.map(str::to_owned),
        model: model.map(str::to_owned),
    })
}

/// Every saved prompt, in keyword order — which is the order a list of things
/// invoked by typing should be in.
pub fn list_prompts(store: &Store) -> Result<Vec<SavedPrompt>> {
    let conn = store.conn();
    let mut stmt = conn.prepare(
        "SELECT id, keyword, title, template, provider, model
           FROM saved_prompts ORDER BY keyword ASC",
    )?;
    let rows = stmt.query_map([], row_to_prompt)?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
}

/// Look a prompt up by keyword. Normalises first, so what the user typed matches
/// what was stored regardless of case or stray spaces.
pub fn prompt_by_keyword(store: &Store, keyword: &str) -> Result<Option<SavedPrompt>> {
    let Some(keyword) = normalise_keyword(keyword) else {
        // Not an error: the user has simply not typed a keyword yet.
        return Ok(None);
    };

    let conn = store.conn();
    conn.query_row(
        "SELECT id, keyword, title, template, provider, model
           FROM saved_prompts WHERE keyword = ?1",
        [keyword],
        row_to_prompt,
    )
    .optional()
    .map_err(Into::into)
}

/// Delete a prompt by keyword. `true` if there was one.
pub fn delete_prompt(store: &Store, keyword: &str) -> Result<bool> {
    let Some(keyword) = normalise_keyword(keyword) else {
        return Ok(false);
    };
    let conn = store.conn();
    let affected = conn.execute("DELETE FROM saved_prompts WHERE keyword = ?1", [keyword])?;
    Ok(affected > 0)
}

// ─── Templating ──────────────────────────────────────────────────────────────

/// What a template's placeholders may resolve to.
///
/// Every field is optional because spec §8.4 makes context explicit: a chip the
/// user removed, or never had, is simply absent. The type mirrors that — there is
/// no "empty selection" distinct from "no selection".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PromptContext {
    /// The selected clip's text.
    pub clip: Option<String>,
    /// Text selected in the frontmost app (spec §8.2).
    pub selection: Option<String>,
    /// What the user typed after the keyword.
    pub query: Option<String>,
}

impl PromptContext {
    /// The value for a known placeholder name, or `None` if the name is not one
    /// Dibs defines.
    ///
    /// `{{input}}` is accepted as an alias for `{{query}}` because the Ask
    /// surface's own docs tell users to write `{{input}}`. Without the alias that
    /// spelling would fall through to the "not ours" rule and survive into the
    /// prompt verbatim — a placeholder that is documented and visibly broken is
    /// worse than one name too many. The two spellings are not independently
    /// meaningful, and which one is canonical wants settling in one place.
    fn lookup(&self, name: &str) -> Option<Option<&str>> {
        match name {
            "clip" => Some(self.clip.as_deref()),
            "selection" => Some(self.selection.as_deref()),
            "query" | "input" => Some(self.query.as_deref()),
            _ => None,
        }
    }
}

/// Matches `{{name}}`, tolerating spaces inside the braces.
///
/// Compiled once: templating runs on every keystroke that resolves a keyword, and
/// recompiling a regex per call would put allocation on the 300ms path in spec
/// §8.1.
static PLACEHOLDER: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"\{\{\s*([A-Za-z_][A-Za-z0-9_]*)\s*\}\}")
        .expect("the placeholder pattern is a compile-time constant")
});

/// Substitute `{{clip}}`, `{{selection}}` and `{{query}}` into `template`.
///
/// Two rules, and they are deliberately different:
///
/// - **A known placeholder with no value becomes empty.** Sending a model the
///   literal text `{{clip}}` is worse than sending it nothing — it makes the
///   model answer about the placeholder. Spec §8.4 already says absent context is
///   absent, and an empty expansion is what that means in a string.
/// - **An unknown placeholder is left verbatim.** It is not Dibs's, so deleting
///   part of someone's prompt would be presumptuous, and leaving it visible makes
///   a typo like `{{clipp}}` obvious the first time the prompt is used.
///
/// Substitution is single-pass, so a value that happens to contain `{{query}}` is
/// inserted as text rather than expanded again — otherwise a clipped template
/// could rewrite the prompt around it.
pub fn render_template(template: &str, context: &PromptContext) -> String {
    PLACEHOLDER
        .replace_all(template, |caps: &regex::Captures<'_>| {
            let name = &caps[1];
            match context.lookup(name) {
                // Known, with a value.
                Some(Some(value)) => value.to_owned(),
                // Known, absent.
                Some(None) => String::new(),
                // Not one of ours.
                None => caps[0].to_owned(),
            }
        })
        .into_owned()
}

// ─── Row mapping ─────────────────────────────────────────────────────────────

/// uuidv7 so ids sort by creation time, which is what lets `updated_at` ties
/// break deterministically instead of flickering.
fn new_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

/// Escape `LIKE`'s metacharacters so searching for `100%` or `a_b` matches
/// literally. Mirrors the clipboard surface's escaping, since a user searching
/// two lists should not get two different meanings for `%`.
fn like_pattern(query: &str) -> String {
    let escaped = query
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

fn row_to_conversation(row: &rusqlite::Row<'_>) -> rusqlite::Result<Conversation> {
    Ok(Conversation {
        id: row.get(0)?,
        title: row.get(1)?,
        provider: row.get(2)?,
        model: row.get(3)?,
        created_at: row.get(4)?,
        updated_at: row.get(5)?,
    })
}

fn row_to_message(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredMessage> {
    let role_str: String = row.get(2)?;
    let usage_json: Option<String> = row.get(5)?;

    Ok(StoredMessage {
        id: row.get(0)?,
        conversation_id: row.get(1)?,
        // An unrecognised role means the row was written by a newer build.
        // Reading it as `User` would misattribute the turn, so it is dropped to
        // `System`, which renders as context rather than as either speaker.
        role: Role::from_str_opt(&role_str).unwrap_or(Role::System),
        content: row.get(3)?,
        created_at: row.get(4)?,
        // Unparseable usage is treated as absent rather than failing the whole
        // read: losing a token count is nothing, losing the message is not.
        usage: usage_json.and_then(|j| serde_json::from_str(&j).ok()),
    })
}

fn row_to_prompt(row: &rusqlite::Row<'_>) -> rusqlite::Result<SavedPrompt> {
    Ok(SavedPrompt {
        id: row.get(0)?,
        keyword: row.get(1)?,
        title: row.get(2)?,
        template: row.get(3)?,
        provider: row.get(4)?,
        model: row.get(5)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Store {
        Store::open_in_memory().unwrap()
    }

    fn a_conversation(store: &Store) -> Conversation {
        create(store, "anthropic", "claude-opus-5", "").unwrap()
    }

    // ── Conversations ────────────────────────────────────────────────────

    #[test]
    fn a_new_conversation_records_the_provider_that_will_answer_it() {
        // Reopening a thread later should show what actually answered it, even if
        // the default has changed since.
        let store = store();
        let conversation = create(&store, "gemini", "gemini-test", "Birds").unwrap();

        assert_eq!(conversation.provider, "gemini");
        assert_eq!(conversation.model, "gemini-test");
        assert_eq!(conversation.title, "Birds");
        // Both timestamps come from one statement, so they cannot disagree.
        assert_eq!(conversation.created_at, conversation.updated_at);
        assert!(
            conversation.created_at.ends_with('Z'),
            "expected ISO 8601 UTC, got {}",
            conversation.created_at
        );
    }

    #[test]
    fn appending_messages_round_trips_them_in_order() {
        let store = store();
        let conversation = a_conversation(&store);

        append_message(&store, &conversation.id, Role::User, "why jackdaws?", None).unwrap();
        append_message(
            &store,
            &conversation.id,
            Role::Assistant,
            "They like shiny things.",
            Some(Usage {
                input_tokens: 4,
                output_tokens: 5,
            }),
        )
        .unwrap();

        let loaded = load(&store, &conversation.id).unwrap().unwrap();
        assert_eq!(loaded.messages.len(), 2);
        assert_eq!(loaded.messages[0].role, Role::User);
        assert_eq!(loaded.messages[0].content, "why jackdaws?");
        assert_eq!(loaded.messages[1].role, Role::Assistant);
        assert_eq!(
            loaded.messages[1].usage,
            Some(Usage {
                input_tokens: 4,
                output_tokens: 5
            })
        );
        // A local model reports nothing, and that must read as unknown not zero.
        assert_eq!(loaded.messages[0].usage, None);
    }

    #[test]
    fn a_loaded_thread_becomes_a_request_payload_without_translation() {
        // This is what a follow-up needs: providers are stateless, so `↵` resends
        // the history.
        let store = store();
        let conversation = a_conversation(&store);
        append_message(&store, &conversation.id, Role::User, "one", None).unwrap();
        append_message(&store, &conversation.id, Role::Assistant, "two", None).unwrap();

        let messages = load(&store, &conversation.id).unwrap().unwrap().as_messages();
        assert_eq!(
            messages,
            vec![Message::user("one"), Message::assistant("two")]
        );
    }

    /// Force a thread's `updated_at` to a known value.
    ///
    /// Ordering tests need distinguishable timestamps. `strftime`'s finest
    /// resolution is a millisecond, and two conversations created in the same test
    /// land inside one — so asserting order against the wall clock would be
    /// asserting how fast the machine is. Setting the values makes the test about
    /// the ordering rule instead.
    fn backdate(store: &Store, id: &str, when: &str) {
        let affected = store
            .conn()
            .execute(
                "UPDATE conversations SET updated_at = ?2 WHERE id = ?1",
                params![id, when],
            )
            .unwrap();
        assert_eq!(affected, 1, "backdating must have found the row");
    }

    #[test]
    fn appending_a_message_moves_its_thread_to_the_top_of_the_archive() {
        // "Recent" must mean recently spoken in, or a resumed conversation
        // disappears down the list. Asked of `list_summaries`, the archive ⌘Y draws;
        // `list_recent`, which only tests called, was deleted (AGENTS.md §1.8).
        let store = store();
        let older = a_conversation(&store);
        let newer = a_conversation(&store);

        backdate(&store, &older.id, "2026-01-01T00:00:00.000Z");
        backdate(&store, &newer.id, "2026-01-02T00:00:00.000Z");
        assert_eq!(list_summaries(&store, "", 10, Within::Everything).unwrap()[0].id, newer.id);

        append_message(&store, &older.id, Role::User, "still here", None).unwrap();

        let recent = list_summaries(&store, "", 10, Within::Everything).unwrap();
        assert_eq!(recent[0].id, older.id, "the thread just spoken in must lead");
    }

    #[test]
    fn appending_a_message_bumps_updated_at_but_never_created_at() {
        // The archive sorts on updated_at, so it has to move; created_at is the
        // thread's identity in time and must not.
        let store = store();
        let conversation = a_conversation(&store);
        backdate(&store, &conversation.id, "2020-01-01T00:00:00.000Z");

        append_message(&store, &conversation.id, Role::User, "hi", None).unwrap();

        let reloaded = load(&store, &conversation.id).unwrap().unwrap().conversation;
        assert!(
            reloaded.updated_at.as_str() > "2020-01-01T00:00:00.000Z",
            "updated_at did not move: {}",
            reloaded.updated_at
        );
        assert_eq!(reloaded.created_at, conversation.created_at);
    }

    #[test]
    fn a_message_for_a_conversation_that_does_not_exist_is_rejected() {
        // The foreign key, not application code, is what makes an orphaned
        // message impossible.
        let store = store();
        let err = append_message(&store, "no-such-conversation", Role::User, "hi", None);
        assert!(err.is_err(), "expected a foreign-key violation");
    }

    #[test]
    fn deleting_a_conversation_takes_its_messages_with_it() {
        let store = store();
        let conversation = a_conversation(&store);
        append_message(&store, &conversation.id, Role::User, "hi", None).unwrap();

        assert!(delete(&store, &conversation.id).unwrap());
        assert!(load(&store, &conversation.id).unwrap().is_none());

        let orphans: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))
            .unwrap();
        assert_eq!(orphans, 0, "ON DELETE CASCADE must clear the turns");
    }

    #[test]
    fn deleting_something_already_gone_is_false_rather_than_an_error() {
        // Lets the UI tell "removed" from "already gone" without a prior read.
        let store = store();
        assert!(!delete(&store, "never-existed").unwrap());
    }

    #[test]
    fn loading_a_missing_conversation_is_none_rather_than_an_error() {
        // Deleted in another window is an ordinary outcome, not a failure.
        let store = store();
        assert!(load(&store, "never-existed").unwrap().is_none());
    }

    #[test]
    fn renaming_reports_whether_there_was_anything_to_rename() {
        let store = store();
        let conversation = a_conversation(&store);

        assert!(rename(&store, &conversation.id, "Corvids").unwrap());
        assert_eq!(
            load(&store, &conversation.id).unwrap().unwrap().conversation.title,
            "Corvids"
        );
        assert!(!rename(&store, "never-existed", "x").unwrap());
    }

    // ── Search ───────────────────────────────────────────────────────────
    //
    // `list_recent` and `search` were a second archive beside `list_summaries` that nothing but
    // these tests called, and were deleted (AGENTS.md §1.8); their claims are kept here, asked of
    // the one ⌘Y and All read.

    #[test]
    fn the_archive_honours_its_limit() {
        let store = store();
        for _ in 0..5 {
            a_conversation(&store);
        }
        assert_eq!(list_summaries(&store, "", 3, Within::Everything).unwrap().len(), 3);
        assert_eq!(list_summaries(&store, "", 0, Within::Everything).unwrap().len(), 0);
    }

    #[test]
    fn the_archive_search_matches_a_title_or_any_message_in_the_thread() {
        let store = store();
        let titled = create(&store, "anthropic", "m", "jackdaw facts").unwrap();
        let by_content = a_conversation(&store);
        append_message(
            &store,
            &by_content.id,
            Role::Assistant,
            "corvids are clever",
            None,
        )
        .unwrap();

        let found = list_summaries(&store, "jackdaw", 10, Within::Everything).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, titled.id);

        // A hit inside a message finds the thread, which is what makes the
        // archive searchable rather than just titled.
        let found = list_summaries(&store, "corvids", 10, Within::Everything).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, by_content.id);

        assert_eq!(list_summaries(&store, "penguins", 10, Within::Everything).unwrap().len(), 0);
    }

    #[test]
    fn the_archive_search_does_not_return_a_thread_twice_when_several_messages_match() {
        // `EXISTS` rather than a join, precisely so this cannot happen.
        let store = store();
        let conversation = a_conversation(&store);
        for _ in 0..3 {
            append_message(&store, &conversation.id, Role::User, "shiny", None).unwrap();
        }

        assert_eq!(list_summaries(&store, "shiny", 10, Within::Everything).unwrap().len(), 1);
        assert_eq!(list_summaries(&store, "shiny", 10, Within::Questions).unwrap().len(), 1);
    }

    #[test]
    fn the_archive_search_treats_like_metacharacters_literally() {
        // Otherwise searching for `100%` matches everything.
        let store = store();
        create(&store, "anthropic", "m", "100% certain").unwrap();
        create(&store, "anthropic", "m", "nothing to do with it").unwrap();

        let found = |q: &str| list_summaries(&store, q, 10, Within::Everything).unwrap().len();
        assert_eq!(found("100%"), 1);
        assert_eq!(found("%"), 1);
        // `_` is LIKE's single-character wildcard.
        assert_eq!(found("_"), 0);
    }

    #[test]
    fn an_empty_archive_search_lists_everything_like_the_clipboard_surface_does() {
        let store = store();
        a_conversation(&store);
        a_conversation(&store);

        assert_eq!(list_summaries(&store, "   ", 10, Within::Everything).unwrap().len(), 2);
        assert_eq!(list_summaries(&store, "   ", 10, Within::Questions).unwrap().len(), 2);
    }

    #[test]
    fn a_questions_only_search_does_not_match_an_answer() {
        // All searches the archive on every keystroke, on the store's one lock; it reads the
        // questions and titles, which is what a row there is labelled by. ⌘Y searches the answers
        // too, because that is where "the one where it told me the vault number" is.
        let store = store();
        keep_turn(&store, "c", "anthropic", "m", "where is the deploy key", answer("in vault 7")).unwrap();

        assert!(list_summaries(&store, "vault 7", 10, Within::Questions).unwrap().is_empty());
        assert_eq!(list_summaries(&store, "vault 7", 10, Within::Everything).unwrap().len(), 1);
        assert_eq!(list_summaries(&store, "deploy", 10, Within::Questions).unwrap().len(), 1);
        assert_eq!(list_summaries(&store, "deploy", 10, Within::Everything).unwrap().len(), 1);
    }

    #[test]
    fn private_vault_outcomes_do_not_match_conversation_search() {
        // R21G-7: hex hides paths from plain-text search, but common byte pairs such as `22`
        // still matched the private suffix and returned unrelated conversations.
        let store = store();
        let outcome = crate::vault::ask::VaultOutcome {
            reference: crate::vault::ask::VaultRef {
                vault_id: crate::vault::ask::VaultId {
                    root: "/vault".into(),
                    device: "1".into(),
                    inode: "2".into(),
                },
                path: "Projects/Plan.md".into(),
                heading: None,
                label: "Plan".into(),
                max_chars: 64,
                presentation: crate::vault::ask::VaultPresentation::Attachment,
            },
            sent_chars: Some(12),
            reason: None,
            truncated: false,
            detail: Some("Projects/Plan.md".into()),
        };
        let kept = crate::vault::ask::encode_kept("ordinary question", &[outcome]);
        let encoded = kept
            .rsplit_once("\u{1e}dibs-vault-outcomes:")
            .expect("encode_kept must append the private outcome")
            .1;
        assert!(encoded.contains("22"), "the query must occur only in the private suffix");
        keep_turn(&store, "c", "anthropic", "m", &kept, answer("ordinary answer")).unwrap();

        assert!(list_summaries(&store, "22", 10, Within::Questions).unwrap().is_empty());
        assert!(list_summaries(&store, "22", 10, Within::Everything).unwrap().is_empty());
    }

    /// 2,000 threads of five turns each, with "zanzibar" in three answers and "quokka" in four
    /// questions.
    fn a_long_archive() -> Store {
        let store = store();
        for t in 0..2_000 {
            let id = format!("conv-{t:04}");
            for turn in 0..5 {
                let question = if turn == 2 && t % 500 == 7 { "what is a quokka" } else { "an ordinary question" };
                let reply = if turn == 4 && t % 700 == 3 { "it is in zanzibar" } else { "an ordinary answer" };
                keep_turn(&store, &id, "anthropic", "m", question, answer(reply)).unwrap();
            }
        }
        store
    }

    #[test]
    fn the_archive_search_stays_right_at_two_thousand_threads() {
        // The scale a heavy user reaches in a year (COMMON.md class 8), with bounded counts and
        // no timing: each thread is found once however many of its messages match, and a
        // questions-only search never reaches into an answer.
        let store = a_long_archive();
        let count = |q: &str, within| list_summaries(&store, q, 50, within).unwrap().len();

        assert_eq!(count("zanzibar", Within::Everything), 3);
        assert_eq!(count("zanzibar", Within::Questions), 0);
        assert_eq!(count("quokka", Within::Everything), 4);
        assert_eq!(count("quokka", Within::Questions), 4);
        assert_eq!(list_summaries(&store, "quokka", 2, Within::Questions).unwrap().len(), 2);
        let first = &list_summaries(&store, "", 1, Within::Everything).unwrap()[0];
        assert_eq!(first.message_count, 10, "five turns, each a question and an answer");
    }

    #[test]
    #[ignore = "a measurement, run on purpose: prints what a search of a long archive costs"]
    fn the_archive_search_costs() {
        let store = a_long_archive();
        let time = |within| {
            let started = std::time::Instant::now();
            let found = list_summaries(&store, "nothing matches this", 50, within).unwrap();
            assert!(found.is_empty());
            started.elapsed()
        };
        println!(
            "[archive] 2,000 threads: everything {:?}, questions {:?}",
            time(Within::Everything),
            time(Within::Questions)
        );
    }

    // ── Archive summaries ────────────────────────────────────────────────

    #[test]
    fn a_summary_carries_the_turn_count_and_the_opening_question() {
        // The archive row needs both, and computing them per row in the caller
        // would be one query per row on a keystroke-opened list.
        let store = store();
        let conversation = a_conversation(&store);
        append_message(
            &store,
            &conversation.id,
            Role::User,
            "Why do jackdaws collect things?\nsecond line",
            None,
        )
        .unwrap();
        append_message(&store, &conversation.id, Role::Assistant, "They do not.", None).unwrap();

        let summaries = list_summaries(&store, "", 10, Within::Everything).unwrap();
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].message_count, 2);
        // Only the first line, so a row cannot grow to the height of an answer.
        assert_eq!(summaries[0].preview, "Why do jackdaws collect things?");
        assert_eq!(summaries[0].provider, "anthropic");
    }

    #[test]
    fn a_summary_previews_the_question_not_the_answer() {
        // Rows are labelled by what was asked; an assistant turn arriving first
        // (a resumed or seeded thread) must not become the label.
        let store = store();
        let conversation = a_conversation(&store);
        append_message(&store, &conversation.id, Role::Assistant, "unprompted", None).unwrap();
        append_message(&store, &conversation.id, Role::User, "the question", None).unwrap();

        assert_eq!(list_summaries(&store, "", 10, Within::Everything).unwrap()[0].preview, "the question");
    }

    #[test]
    fn a_thread_with_no_turns_yet_summarises_without_a_preview() {
        // A conversation row exists the moment Ask opens, before anything is sent.
        let store = store();
        a_conversation(&store);

        let summaries = list_summaries(&store, "", 10, Within::Everything).unwrap();
        assert_eq!(summaries[0].message_count, 0);
        assert_eq!(summaries[0].preview, "");
    }

    #[test]
    fn summaries_are_ordered_most_recently_active_first() {
        let store = store();
        let older = a_conversation(&store);
        let newer = a_conversation(&store);
        backdate(&store, &older.id, "2026-01-01T00:00:00.000Z");
        backdate(&store, &newer.id, "2026-01-02T00:00:00.000Z");

        let ids: Vec<String> = list_summaries(&store, "", 10, Within::Everything)
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(ids, vec![newer.id, older.id]);
    }

    #[test]
    fn a_long_opening_question_is_truncated_on_a_character_boundary() {
        // A preview is rendered directly, and half a multi-byte character renders
        // as a replacement glyph.
        let long = "é".repeat(PREVIEW_CHARS + 50);
        let preview = first_line(&long);

        assert_eq!(preview.chars().count(), PREVIEW_CHARS + 1);
        assert!(preview.ends_with('…'));
        // Truncated by characters, so the bytes stay valid UTF-8 by construction.
        assert!(preview.chars().all(|c| c == 'é' || c == '…'));
    }

    #[test]
    fn a_preview_skips_leading_blank_lines() {
        assert_eq!(first_line("\n\n  the question  \nmore"), "the question");
        assert_eq!(first_line(""), "");
        assert_eq!(first_line("   "), "");
    }

    #[test]
    fn a_summary_serialises_to_the_shape_the_archive_list_reads() {
        let store = store();
        let conversation = a_conversation(&store);
        append_message(&store, &conversation.id, Role::User, "q", None).unwrap();

        let json = serde_json::to_value(&list_summaries(&store, "", 1, Within::Everything).unwrap()[0]).unwrap();
        for key in ["id", "title", "provider", "model", "createdAt", "updatedAt", "messageCount", "preview"] {
            assert!(json.get(key).is_some(), "missing {key} in {json}");
        }
        assert_eq!(json["messageCount"], 1);
    }

    // ── Keeping a turn ───────────────────────────────────────────────────

    fn answer(text: &str) -> Option<KeptAnswer<'_>> {
        Some(KeptAnswer { text, usage: None, sent_clips: &[] })
    }

    /// An answer made from a turn whose sent messages cited `clips`.
    fn answer_sent<'a>(text: &'a str, clips: &'a [String]) -> Option<KeptAnswer<'a>> {
        Some(KeptAnswer { text, usage: None, sent_clips: clips })
    }

    fn turns(store: &Store, id: &str) -> Vec<(Role, String)> {
        load(store, id)
            .unwrap()
            .expect("the thread must exist")
            .messages
            .into_iter()
            .map(|m| (m.role, m.content))
            .collect()
    }

    #[test]
    fn keeping_a_first_turn_creates_the_thread_under_the_callers_id() {
        // The panel names the conversation before the first token arrives, and every `ai:*` event
        // is tagged with that name — so the row must be found under it, or ⌘Y's ↵ resumes a
        // thread the panel cannot match to anything it has heard.
        let store = store();
        let created = keep_turn(&store, "conv-abc", "anthropic", "m", "why?", answer("because")).unwrap();

        assert!(created, "the first turn creates the thread");
        let loaded = load(&store, "conv-abc").unwrap().unwrap();
        assert_eq!(loaded.conversation.provider, "anthropic");
        assert_eq!(loaded.conversation.model, "m");
        assert_eq!(loaded.conversation.title, "");
        assert_eq!(
            turns(&store, "conv-abc"),
            vec![(Role::User, "why?".to_owned()), (Role::Assistant, "because".to_owned())]
        );
    }

    #[test]
    fn a_follow_up_appends_one_turn_not_the_thread() {
        // The panel resends the whole thread with every follow-up, because providers are
        // stateless. Only the new question is the turn: keeping what was resent would double the
        // thread on every question.
        let store = store();
        keep_turn(&store, "c", "anthropic", "m", "why?", answer("because")).unwrap();
        let created = keep_turn(&store, "c", "anthropic", "m", "and then?", answer("then this")).unwrap();

        assert!(!created, "a follow-up finds the thread already there");
        assert_eq!(
            turns(&store, "c"),
            vec![
                (Role::User, "why?".to_owned()),
                (Role::Assistant, "because".to_owned()),
                (Role::User, "and then?".to_owned()),
                (Role::Assistant, "then this".to_owned()),
            ]
        );
        assert_eq!(list_summaries(&store, "", 10, Within::Everything).unwrap()[0].message_count, 4);
    }

    #[test]
    fn a_thread_is_kept_from_the_turn_it_was_first_kept() {
        // Premise: "Keep conversation history" was off for this thread's first questions and was
        // switched on before this one. Nothing asked while it was off was written then, and
        // nothing written now may bring it back — so the thread begins at this turn, even though
        // the panel's thread (and what it resent) is longer.
        let store = store();
        keep_turn(&store, "c", "anthropic", "m", "the third question", answer("the third answer")).unwrap();

        assert_eq!(turns(&store, "c").len(), 2);
    }

    #[test]
    fn a_later_turn_never_rewrites_the_provider_the_thread_began_with() {
        // Reopening a thread shows what answered it and sends its follow-ups there; a model
        // switched mid-thread is the panel's choice for that turn, not a new identity for the
        // conversation (`create`'s doc).
        let store = store();
        keep_turn(&store, "c", "anthropic", "m", "one", answer("a")).unwrap();
        keep_turn(&store, "c", "openai", "gpt", "two", answer("b")).unwrap();

        let conversation = load(&store, "c").unwrap().unwrap().conversation;
        assert_eq!(conversation.provider, "anthropic");
        assert_eq!(conversation.model, "m");
    }

    #[test]
    fn a_blank_answer_keeps_the_question_alone() {
        // A turn that failed before its first word, or was stopped before one, still had a
        // question worth finding again — but an empty assistant row would draw as a blank answer
        // and be resent to the provider as one.
        let store = store();
        keep_turn(&store, "blank", "anthropic", "m", "q", answer("  \n")).unwrap();
        keep_turn(&store, "none", "anthropic", "m", "q", None).unwrap();

        assert_eq!(turns(&store, "blank"), vec![(Role::User, "q".to_owned())]);
        assert_eq!(turns(&store, "none"), vec![(Role::User, "q".to_owned())]);
    }

    #[test]
    fn a_kept_thread_reads_back_in_the_order_it_was_had() {
        // Twelve turns in a tight loop land in one millisecond more often than not, so
        // `created_at` ties; the order must still be the order they were had in, or a resumed
        // thread reads its answers before its questions.
        let store = store();
        for i in 0..12 {
            keep_turn(&store, "c", "anthropic", "m", &format!("q{i}"), answer(&format!("a{i}"))).unwrap();
        }

        let expected: Vec<(Role, String)> = (0..12)
            .flat_map(|i| [(Role::User, format!("q{i}")), (Role::Assistant, format!("a{i}"))])
            .collect();
        assert_eq!(turns(&store, "c"), expected);
    }

    #[test]
    fn keeping_a_turn_moves_its_thread_to_the_top() {
        // "Recent" is recently spoken in, so a resumed thread with a new question leads ⌘Y.
        let store = store();
        keep_turn(&store, "older", "anthropic", "m", "one", answer("a")).unwrap();
        keep_turn(&store, "newer", "anthropic", "m", "two", answer("b")).unwrap();
        backdate(&store, "older", "2026-01-01T00:00:00.000Z");
        backdate(&store, "newer", "2026-01-02T00:00:00.000Z");

        keep_turn(&store, "older", "anthropic", "m", "three", answer("c")).unwrap();

        assert_eq!(list_summaries(&store, "", 10, Within::Everything).unwrap()[0].id, "older");
    }

    #[test]
    fn usage_rides_on_the_answer() {
        // The provider's token report belongs to the answer it measured, not the question.
        let store = store();
        let usage = Usage { input_tokens: 3, output_tokens: 5 };
        keep_turn(&store, "c", "anthropic", "m", "q", Some(KeptAnswer { text: "a", usage: Some(usage), sent_clips: &[] })).unwrap();

        let messages = load(&store, "c").unwrap().unwrap().messages;
        assert_eq!(messages[0].usage, None);
        assert_eq!(messages[1].usage, Some(usage));
    }

    // ── A clip hidden after Ask used it ──────────────────────────────────

    fn a_clip(store: &Store, text: &str) -> String {
        use crate::contracts::{ClipKind, ClipSource};
        use crate::store::clips::{insert, new_id, FlavorBytes, NewClip, NewFlavor};
        let id = new_id();
        insert(
            store,
            &NewClip {
                id: id.clone(),
                kind: ClipKind::Text,
                hash: format!("h-{id}"),
                preview_text: text.into(),
                source: ClipSource { bundle_id: None, app_name: Some("Notes".into()) },
                meta: serde_json::json!({}),
                flavors: vec![NewFlavor {
                    uti: crate::capture::classify::UTI_TEXT.into(),
                    bytes: FlavorBytes::Inline(text.as_bytes().to_vec()),
                }],
                copied_at: "2026-11-04T10:00:00Z".into(),
            },
        )
        .unwrap();
        id
    }

    fn texts(store: &Store, id: &str) -> Vec<String> {
        turns(store, id).into_iter().map(|(_, text)| text).collect()
    }

    #[test]
    fn hiding_a_clip_takes_it_out_of_the_conversations_it_was_used_in() {
        // REVIEW I1. Ask keeps a question as it was sent and its answer as it came, so a clip
        // used in one — @-attached, handed over, or rewritten with ⌘⇧R — stayed in ⌘Y, in All's
        // search and in what a resumed thread resends, after the user hid it: the one thing
        // hiding is for (AGENTS.md §1.4). Hiding now replaces every kept turn that cites it.
        let store = store();
        let secret = a_clip(&store, "AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI");
        let other = a_clip(&store, "the shopping list");
        let link = format!("{CLIP_LINK}{secret}");

        // An @-chip, then a follow-up that names no clip — but was answered with the clip in its
        // context, because the whole thread goes with every question.
        let attached = format!(
            "what is this key for?\n\nAttached clip “AWS_SECRET_ACCESS_KEY=wJalr” ({link}):\n\"\"\"\nAWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI\n\"\"\""
        );
        keep_turn(&store, "c-attached", "anthropic", "m", &attached, answer("It signs AWS requests: wJalrXUtnFEMI.")).unwrap();
        keep_turn(&store, "c-attached", "anthropic", "m", "and the weather?", answer("Sunny.")).unwrap();
        // A one-key verb, which names its clip by the quoted line (`ask_verb`).
        let verb = format!("Rewrite: AWS_SECRET_ACCESS_KEY=wJalr\n\n(Quoted above: {link})");
        keep_turn(&store, "c-verb", "apple", "apple-on-device", &verb, answer("AWS_SECRET_ACCESS_KEY = wJalrXUtnFEMI")).unwrap();
        // An answer that cited the clip from a look-up, to a question that did not name it.
        keep_turn(&store, "c-found", "anthropic", "m", "where is my AWS key?", answer(&format!("In [this clip]({link})."))).unwrap();
        // Another clip's thread.
        let unrelated = format!("sort this\n\n(Quoted above: {CLIP_LINK}{other})");
        keep_turn(&store, "c-other", "anthropic", "m", &unrelated, answer("Done.")).unwrap();

        assert_eq!(citing_clip(&store, &secret).unwrap(), 3, "counted before hiding, for the toast");
        crate::store::clips::set_secret(&store, &secret, true).unwrap();

        assert_eq!(
            texts(&store, "c-attached"),
            vec![HIDDEN_QUESTION, HIDDEN_ANSWER, "and the weather?", HIDDEN_ANSWER],
            "every answer after the question that used it goes, not only that question's (REREVIEW N1)"
        );
        assert_eq!(texts(&store, "c-verb"), vec![HIDDEN_QUESTION, HIDDEN_ANSWER]);
        assert_eq!(texts(&store, "c-found"), vec!["where is my AWS key?", HIDDEN_ANSWER]);
        assert_eq!(texts(&store, "c-other"), vec![unrelated.as_str(), "Done."], "another clip's thread is untouched");
        for within in [Within::Questions, Within::Everything] {
            assert!(list_summaries(&store, "wJalr", 50, within).unwrap().is_empty(), "{within:?} still finds it");
        }
        assert_eq!(citing_clip(&store, &secret).unwrap(), 0);

        // Showing it again does not bring the passages back: what hiding took is gone.
        crate::store::clips::set_secret(&store, &secret, false).unwrap();
        assert_eq!(texts(&store, "c-verb"), vec![HIDDEN_QUESTION, HIDDEN_ANSWER]);
    }

    #[test]
    fn a_follow_up_answered_from_a_hidden_clip_is_taken_out_with_it() {
        // REREVIEW N1, in Ask's most common flow: attach a clip, then follow up without naming it.
        // The follow-up's answer was made from the clip — the thread is resent whole — so hiding it
        // has to take that answer too, or ⌘Y finds the key, a resumed thread shows it and the next
        // follow-up sends it to a provider again.
        let store = store();
        let secret = a_clip(&store, "AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI");
        let attached = format!(
            "what is this?\n\nAttached clip “k” ({CLIP_LINK}{secret}):\n\"\"\"\nAWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI\n\"\"\""
        );
        keep_turn(&store, "c", "anthropic", "m", &attached, answer("An AWS secret key.")).unwrap();
        keep_turn(&store, "c", "anthropic", "m", "write it as an export line", answer("export AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI")).unwrap();

        crate::store::clips::set_secret(&store, &secret, true).unwrap();

        assert!(list_summaries(&store, "wJalr", 50, Within::Everything).unwrap().is_empty(), "⌘Y's search finds it");
        let resumed = load(&store, "c").unwrap().unwrap();
        assert!(resumed.messages.iter().all(|m| !m.content.contains("wJalr")), "a resumed thread shows it");
        let resent = resumed.as_messages();
        assert!(resent.iter().all(|m| !m.content.contains("wJalr")), "the next follow-up resends it");
        assert_eq!(texts(&store, "c")[2], "write it as an export line", "the user's own follow-up stays");
    }

    #[test]
    fn a_follow_up_to_a_look_up_that_cited_a_hidden_clip_is_taken_out_with_it() {
        // REREVIEW2 N8: the clip came in through a look-up, so only the *answer* cites it. The
        // follow-up's answer was made with that answer — and the key — in its context, because the
        // thread is resent whole, so it goes as well; the user's own questions stay.
        let store = store();
        let secret = a_clip(&store, "AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI");
        let found = format!("It's in [this clip]({CLIP_LINK}{secret}): `AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI`");
        keep_turn(&store, "c", "anthropic", "m", "where is my AWS key?", answer(&found)).unwrap();
        keep_turn(&store, "c", "anthropic", "m", "write it as an export line", answer("export AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI")).unwrap();

        crate::store::clips::set_secret(&store, &secret, true).unwrap();

        assert!(list_summaries(&store, "wJalr", 50, Within::Everything).unwrap().is_empty(), "⌘Y's search finds it");
        let resumed = load(&store, "c").unwrap().unwrap();
        assert!(resumed.as_messages().iter().all(|m| !m.content.contains("wJalr")), "a resumed thread shows and resends it");
        assert_eq!(
            texts(&store, "c"),
            vec!["where is my AWS key?", HIDDEN_ANSWER, "write it as an export line", HIDDEN_ANSWER]
        );
    }

    #[test]
    fn a_follow_up_that_ends_after_the_hide_is_kept_without_its_answer() {
        // The follow-up was streaming when the clip was hidden: its question names no clip, but the
        // panel sent the clip with it from the thread it holds — so what the turn *sent* cites a
        // clip that is hidden now, and its answer goes (REREVIEW2 N9: decided from what was sent,
        // not from what the thread holds).
        let store = store();
        let secret = a_clip(&store, "PIN 4242");
        let first = format!("this?\n\n(Quoted above: {CLIP_LINK}{secret})");
        keep_turn(&store, "c", "anthropic", "m", &first, answer("A PIN.")).unwrap();
        crate::store::clips::set_secret(&store, &secret, true).unwrap();

        let sent = [secret.clone()];
        keep_turn(&store, "c", "anthropic", "m", "say it again", answer_sent("4242", &sent)).unwrap();

        assert_eq!(texts(&store, "c"), vec![HIDDEN_QUESTION, HIDDEN_ANSWER, "say it again", HIDDEN_ANSWER]);
    }

    #[test]
    fn a_resumed_thread_keeps_its_new_answers_after_a_hide() {
        // REREVIEW2 N9. Resumed after the hide, a thread resends only the sentences that replaced
        // the clip, so its new answers cannot hold it — and stamping each one "This answer used a
        // clip you have since hidden" would be a sentence that is false, forever, in every later
        // turn of the thread.
        let store = store();
        let secret = a_clip(&store, "PIN 4242");
        keep_turn(&store, "c", "anthropic", "m", &format!("this?\n\n(Quoted above: {CLIP_LINK}{secret})"), answer("A PIN.")).unwrap();
        crate::store::clips::set_secret(&store, &secret, true).unwrap();

        keep_turn(&store, "c", "anthropic", "m", "what else can you do?", answer_sent("Summaries, rewrites.", &[])).unwrap();

        assert_eq!(texts(&store, "c")[3], "Summaries, rewrites.");
    }

    #[test]
    fn a_turn_kept_after_its_clip_was_hidden_keeps_none_of_it() {
        // A turn asked about a clip that is hidden while it streams ends after the hide's scrub
        // has run; the write is the last chance to keep the clip out.
        let store = store();
        let secret = a_clip(&store, "PIN 4242");
        crate::store::clips::set_secret(&store, &secret, true).unwrap();
        let link = format!("{CLIP_LINK}{secret}");

        keep_turn(&store, "c-asked", "anthropic", "m", &format!("summarise\n\n(Quoted above: {link})"), answer("The PIN is 4242.")).unwrap();
        keep_turn(&store, "c-cited", "anthropic", "m", "my PIN?", answer(&format!("4242, from [a clip]({link})."))).unwrap();
        keep_turn(&store, "c-blank", "anthropic", "m", &format!("q\n\n(Quoted above: {link})"), None).unwrap();

        assert_eq!(texts(&store, "c-asked"), vec![HIDDEN_QUESTION, HIDDEN_ANSWER]);
        assert_eq!(texts(&store, "c-cited"), vec!["my PIN?", HIDDEN_ANSWER]);
        assert_eq!(texts(&store, "c-blank"), vec![HIDDEN_QUESTION]);
    }

    /// The open panel redacts its own thread by this module's rule (`src/surfaces/ask/redact.ts`, the
    /// bug hunt), and says the archive's words: one home for each sentence, held here.
    #[test]
    fn the_open_panel_says_the_archives_words_for_a_hidden_clip() {
        let panel = include_str!("../../../src/surfaces/ask/redact.ts");
        for said in [HIDDEN_QUESTION, HIDDEN_ANSWER] {
            assert!(panel.contains(&format!("'{said}'")), "redact.ts does not say {said:?}");
        }
    }

    #[test]
    fn a_link_to_a_longer_id_is_not_a_citation_of_a_shorter_one() {
        // `cited_clips`'s grammar: an id is the run of letters, digits and hyphens after the
        // link's slash, so `abc` is not cited by `abcd`.
        assert!(cites(&format!("see {CLIP_LINK}abc)"), "abc"));
        assert!(cites(&format!("{CLIP_LINK}abc"), "abc"));
        assert!(!cites(&format!("{CLIP_LINK}abcd"), "abc"));
        assert!(!cites(&format!("{CLIP_LINK}abc-1"), "abc"));
        assert!(cites(&format!("{CLIP_LINK}abcd and {CLIP_LINK}abc."), "abc"));
        assert!(!cites("clip/abc", "abc"));
    }

    #[test]
    fn the_quit_clear_keeps_ask_conversations_and_its_tooltip_says_so() {
        // REVIEW M5. "Clear history when Dibs quits" lists what the quit's erase keeps, and Ask
        // conversations — attachments, verb results made from clips — survive it unsaid. A user
        // who turned it on for privacy would find clip text kept across quits. Behaviour and copy
        // in one test: if the erase ever takes conversations, this sentence has to change with it.
        let store = store();
        keep_turn(&store, "c", "anthropic", "m", "q", answer("a")).unwrap();
        crate::store::trash::forget_history_on_quit(&store).unwrap();

        assert_eq!(texts(&store, "c"), vec!["q", "a"], "the quit's erase keeps Ask conversations");
        let said = crate::store::boards::CLEAR_ON_QUIT_TOOLTIP;
        assert!(said.contains("Ask conversations are"), "{said}");
    }

    /// The decision is one constant; the Clear sheet's sentence must say what it says.
    #[test]
    fn the_erase_copy_says_what_the_erase_does_to_conversations() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let copy = std::fs::read_to_string(root.join("src/surfaces/clipboard/boards/eraseCopy.ts")).unwrap();
        let mirrored = format!("ERASE_EVERYTHING_ERASES_CONVERSATIONS = {ERASE_EVERYTHING_ERASES_CONVERSATIONS};");
        assert!(copy.contains(&mirrored), "eraseCopy.ts must declare `{mirrored}`");
    }

    #[test]
    fn erase_everything_takes_every_conversation_and_keeps_the_saved_prompts() {
        // The owner's decision (2026-11-05). The prompts are the user's templates, not conversations.
        let store = store();
        keep_turn(&store, "one", "anthropic", "m", "q1", answer("a1")).unwrap();
        keep_turn(&store, "two", "openai", "m", "q2", answer("a2")).unwrap();
        upsert_prompt(&store, "tr", "Translate", "Translate: {{input}}", None, None).unwrap();

        crate::store::trash::forget_everything(&store).unwrap();

        let rows = |table: &str| -> i64 {
            store.conn().query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0)).unwrap()
        };
        assert_eq!((rows("conversations"), rows("messages")), (0, 0), "a conversation outlived Erase everything");
        assert!(list_summaries(&store, "", 50, Within::Everything).unwrap().is_empty(), "⌘Y still lists one");
        assert_eq!(list_prompts(&store).unwrap().len(), 1, "a saved prompt went with the conversations");
    }

    // ── Saved prompts ────────────────────────────────────────────────────

    #[test]
    fn a_prompt_is_stored_and_found_by_its_keyword() {
        let store = store();
        let saved = upsert_prompt(
            &store,
            "tr",
            "Translate to French",
            "Translate to French:\n\n{{clip}}",
            None,
            None,
        )
        .unwrap();

        let found = prompt_by_keyword(&store, "tr").unwrap().unwrap();
        assert_eq!(found.id, saved.id);
        assert_eq!(found.title, "Translate to French");
        assert_eq!(found.provider, None);
    }

    #[test]
    fn upserting_the_same_keyword_edits_the_existing_prompt_and_keeps_its_id() {
        // The keyword is the user-facing identity: editing "tr" must edit the
        // prompt they already have, not fail.
        let store = store();
        let first = upsert_prompt(&store, "tr", "Old", "old template", None, None).unwrap();
        let second = upsert_prompt(
            &store,
            "tr",
            "New",
            "new template",
            Some("openai"),
            Some("gpt-test"),
        )
        .unwrap();

        assert_eq!(second.id, first.id, "the row id must survive an edit");
        assert_eq!(list_prompts(&store).unwrap().len(), 1);

        let found = prompt_by_keyword(&store, "tr").unwrap().unwrap();
        assert_eq!(found.title, "New");
        assert_eq!(found.template, "new template");
        assert_eq!(found.provider.as_deref(), Some("openai"));
        assert_eq!(found.model.as_deref(), Some("gpt-test"));
    }

    #[test]
    fn keywords_are_case_insensitive_because_they_are_typed_in_a_hurry() {
        let store = store();
        upsert_prompt(&store, "TR", "Translate", "{{query}}", None, None).unwrap();

        assert_eq!(prompt_by_keyword(&store, "tr").unwrap().unwrap().keyword, "tr");
        assert!(prompt_by_keyword(&store, "  Tr  ").unwrap().is_some());
    }

    #[test]
    fn a_keyword_that_could_never_be_invoked_is_rejected_at_the_write() {
        // A keyword with a space is unreachable — the first word is what matches —
        // so storing it would leave the user with a prompt that mysteriously
        // never fires.
        let store = store();
        assert!(matches!(
            upsert_prompt(&store, "to french", "t", "x", None, None),
            Err(PromptError::BadKeyword(_))
        ));
        assert!(matches!(
            upsert_prompt(&store, "   ", "t", "x", None, None),
            Err(PromptError::BadKeyword(_))
        ));
        assert!(list_prompts(&store).unwrap().is_empty());
    }

    #[test]
    fn normalising_a_keyword_accepts_what_can_be_typed_and_rejects_what_cannot() {
        assert_eq!(normalise_keyword("  TR  ").as_deref(), Some("tr"));
        assert_eq!(normalise_keyword("explain_this").as_deref(), Some("explain_this"));
        assert_eq!(normalise_keyword(""), None);
        assert_eq!(normalise_keyword("   "), None);
        assert_eq!(normalise_keyword("two words"), None);
        assert_eq!(normalise_keyword("tab\there"), None);
    }

    #[test]
    fn prompts_are_listed_in_keyword_order() {
        let store = store();
        for keyword in ["tr", "ex", "sum"] {
            upsert_prompt(&store, keyword, keyword, "{{query}}", None, None).unwrap();
        }

        let keywords: Vec<String> = list_prompts(&store)
            .unwrap()
            .into_iter()
            .map(|p| p.keyword)
            .collect();
        assert_eq!(keywords, vec!["ex", "sum", "tr"]);
    }

    #[test]
    fn deleting_a_prompt_reports_whether_there_was_one() {
        let store = store();
        upsert_prompt(&store, "tr", "t", "x", None, None).unwrap();

        assert!(delete_prompt(&store, "TR").unwrap());
        assert!(!delete_prompt(&store, "tr").unwrap());
        // An unusable keyword is simply not found, rather than an error.
        assert!(!delete_prompt(&store, "  ").unwrap());
    }

    #[test]
    fn looking_up_an_unusable_keyword_is_none_rather_than_an_error() {
        // The user has just not typed a keyword yet.
        let store = store();
        assert!(prompt_by_keyword(&store, "").unwrap().is_none());
    }

    // ── Templating ───────────────────────────────────────────────────────

    fn full_context() -> PromptContext {
        PromptContext {
            clip: Some("the clip".into()),
            selection: Some("the selection".into()),
            query: Some("the query".into()),
        }
    }

    #[test]
    fn every_placeholder_dibs_defines_is_substituted() {
        let rendered = render_template(
            "clip={{clip}} selection={{selection}} query={{query}}",
            &full_context(),
        );
        assert_eq!(
            rendered,
            "clip=the clip selection=the selection query=the query"
        );
    }

    #[test]
    fn a_known_placeholder_with_no_value_becomes_empty_not_literal() {
        // Sending a model the text `{{clip}}` makes it answer about the
        // placeholder; spec §8.4 says absent context is simply absent.
        let rendered = render_template("Summarise:\n\n{{clip}}", &PromptContext::default());
        assert_eq!(rendered, "Summarise:\n\n");
        assert!(!rendered.contains("{{"), "{rendered}");
    }

    #[test]
    fn the_input_spelling_resolves_to_the_same_value_as_query() {
        // The Ask surface's docs tell users to write `{{input}}`; without the
        // alias that spelling would survive into the prompt verbatim.
        assert_eq!(render_template("{{input}}", &full_context()), "the query");
        assert_eq!(
            render_template("{{ input }}/{{query}}", &full_context()),
            "the query/the query"
        );
        // And it is absent-means-empty like every other known placeholder.
        assert_eq!(render_template("{{input}}", &PromptContext::default()), "");
    }

    #[test]
    fn an_unknown_placeholder_is_left_verbatim() {
        // It is not Dibs's, so deleting part of someone's prompt would be
        // presumptuous — and leaving it visible makes a typo obvious.
        let rendered = render_template("{{clipp}} and {{unknown}}", &full_context());
        assert_eq!(rendered, "{{clipp}} and {{unknown}}");
    }

    #[test]
    fn a_template_with_no_placeholders_is_returned_unchanged() {
        let template = "Explain this like I am five.";
        assert_eq!(render_template(template, &full_context()), template);
        assert_eq!(render_template("", &full_context()), "");
    }

    #[test]
    fn spaces_inside_the_braces_are_tolerated() {
        // A hand-written template will have them sooner or later.
        assert_eq!(
            render_template("{{ clip }}/{{  query  }}", &full_context()),
            "the clip/the query"
        );
    }

    #[test]
    fn a_placeholder_used_twice_is_substituted_twice() {
        assert_eq!(
            render_template("{{query}} then {{query}}", &full_context()),
            "the query then the query"
        );
    }

    #[test]
    fn a_substituted_value_is_not_expanded_again() {
        // A clipped template must not be able to rewrite the prompt around it.
        let context = PromptContext {
            clip: Some("{{query}}".into()),
            query: Some("SECRET".into()),
            ..PromptContext::default()
        };
        assert_eq!(render_template("{{clip}}", &context), "{{query}}");
    }

    #[test]
    fn a_lone_or_malformed_brace_pair_is_left_alone() {
        // Nothing here should ever panic or eat text.
        assert_eq!(render_template("{{}}", &full_context()), "{{}}");
        assert_eq!(render_template("{{clip", &full_context()), "{{clip");
        assert_eq!(render_template("a { b } c", &full_context()), "a { b } c");
        assert_eq!(render_template("{{1clip}}", &full_context()), "{{1clip}}");
    }

    #[test]
    fn a_saved_prompt_renders_its_own_template() {
        let store = store();
        let prompt = upsert_prompt(
            &store,
            "tr",
            "Translate",
            "Translate to French:\n\n{{clip}}",
            None,
            None,
        )
        .unwrap();

        assert_eq!(
            prompt.render(&full_context()),
            "Translate to French:\n\nthe clip"
        );
    }

    // ── Wire format ──────────────────────────────────────────────────────

    #[test]
    fn rows_serialise_to_the_camel_case_the_webview_expects() {
        let store = store();
        let conversation = create(&store, "anthropic", "m", "T").unwrap();
        let message = append_message(
            &store,
            &conversation.id,
            Role::Assistant,
            "hi",
            Some(Usage {
                input_tokens: 1,
                output_tokens: 2,
            }),
        )
        .unwrap();

        let json = serde_json::to_value(&conversation).unwrap();
        assert!(json.get("createdAt").is_some(), "{json}");
        assert!(json.get("created_at").is_none(), "snake_case must not leak");

        let json = serde_json::to_value(&message).unwrap();
        assert_eq!(json["role"], "assistant");
        assert_eq!(json["conversationId"], conversation.id);
        assert_eq!(json["usage"]["inputTokens"], 1);
    }

    #[test]
    fn an_unrecognised_role_on_disk_is_not_misattributed_to_a_speaker() {
        // A row written by a newer build must not turn up as the user's own words.
        let store = store();
        let conversation = a_conversation(&store);
        store
            .conn()
            .execute(
                "INSERT INTO messages (id, conversation_id, role, content, created_at)
                 VALUES ('m1', ?1, 'oracle', 'from the future', '2026-09-15T00:00:00.000Z')",
                [&conversation.id],
            )
            .unwrap();

        let loaded = load(&store, &conversation.id).unwrap().unwrap();
        assert_eq!(loaded.messages[0].role, Role::System);
        assert_eq!(loaded.messages[0].content, "from the future");
    }

    #[test]
    fn unparseable_usage_json_loses_the_count_not_the_message() {
        let store = store();
        let conversation = a_conversation(&store);
        store
            .conn()
            .execute(
                "INSERT INTO messages (id, conversation_id, role, content, created_at, token_usage_json)
                 VALUES ('m1', ?1, 'assistant', 'kept', '2026-09-15T00:00:00.000Z', 'not json')",
                [&conversation.id],
            )
            .unwrap();

        let loaded = load(&store, &conversation.id).unwrap().unwrap();
        assert_eq!(loaded.messages[0].content, "kept");
        assert_eq!(loaded.messages[0].usage, None);
    }
}
