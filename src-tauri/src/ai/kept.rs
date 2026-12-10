//! Ask's conversations, kept: the sink that writes each finished turn to `store::conversations`,
//! so ⌘Y lists it, ↵ resumes it and All finds it by a word of its question.
//!
//! **A wrapper, not a step in the service.** `AiEventSink`'s own doc says the natural production
//! sink persists the finished turn and then delegates; [`Keeping`] is that sink. `AiService` stays
//! a thing that streams one turn and holds no history, and the decision to keep — Ask on and
//! [`super::keep_history`] — is made where the turn is sent (`ask_send`, `ask_verb`), per turn.
//!
//! **At `finished`, not at `begin`.** A turn refused before it started (no key, an unknown model)
//! must leave nothing behind, and `ask_send` is a synchronous command on the main thread that
//! should do no store work. `finished` runs in the turn's own task, exactly once
//! (`AiEventSink::finished`). The cost: a crash or a quit mid-answer loses that one question.
//!
//! **What is kept** is the question as it was sent for ordinary attachments, plus the vault gate's
//! per-note outcome and whatever answer arrived. A vault note's text is never archived: its outcome
//! says `sent (N characters)` or `not sent (reason)`, and a follow-up carries the earlier answer
//! instead of rereading the note. A stopped or failed turn keeps whatever answer was shown, or no
//! answer if nothing came.
//! Except a clip the user hides: hiding replaces every kept question that cites it and every
//! answer in its thread from there on (`conversations::redact_clip_on`, in `clips::set_secret`'s
//! transaction), and a turn that ends after the hide is written without it (`conversations::keep_turn`).
//!
//! **A thread deleted in ⌘Y while its turn streams** is not written back when that turn ends:
//! `delete_conversation` calls [`forget`] before it deletes, and a turn that began before the
//! forget is never kept. One begun after it is — the field's answer card can still hold a thread
//! deleted from ⌘Y, and its next follow-up starts the thread again rather than vanishing.
//!
//! **"Erase everything now" forgets every conversation at once** ([`forget_every_conversation`],
//! the owner's decision of 2026-11-05): `erase_history` calls it, stops every turn, and then erases
//! them all, so no turn begun before the erase is kept after it, whatever its thread. One begun
//! after it is kept as a new thread, as after a ⌘Y delete.

use super::service::{AiEventSink, TurnOutcome};
use super::tools::{Policy, ToolCard, ToolPhase};
use crate::store::conversations::{self, KeptAnswer};
use crate::store::Store;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

/// The card's `tool` when a turn could not be kept: no tool the model can call, so no provider is
/// told of it; the panel draws it as a failed card (`ToolCards.tsx`).
pub const NOT_KEPT_TOOL: &str = "conversation_kept";

/// How many deleted ids are remembered: far more than can be deleted while one turn streams.
const FORGOTTEN: usize = 64;

/// The conversations deleted this run, newest last, each with when — shaped like
/// `answered::Ledger` — and when all of them last were. "When" is a count of forgets, not a clock:
/// a [`Keeping`] notes the count it was made at, and is held back only by a forget that came after.
#[derive(Default)]
pub struct Forgotten {
    forgets: Mutex<Forgets>,
    /// How many forgets there have been. An atomic, so a turn reads it to begin — in `ask_send`, on
    /// the main thread — without the lock a turn being kept holds across its write (REVIEW M1).
    count: AtomicU64,
}

/// What [`Forgotten`]'s lock guards.
#[derive(Default)]
struct Forgets {
    /// One conversation at a time — ⌘Y's delete — each with the count it was forgotten at.
    ids: VecDeque<(String, u64)>,
    /// The count at the last forget of every conversation — Erase everything — or `0` for none:
    /// a forget that matches every id, so it is never pushed out by the newer ones in `ids`.
    every: u64,
}

impl Forgets {
    /// Whether a turn of `conversation_id` begun at `born` was forgotten after it began.
    fn hold_back(&self, conversation_id: &str, born: u64) -> bool {
        self.every > born || self.ids.iter().any(|(id, at)| id == conversation_id && *at > born)
    }
}

impl Forgotten {
    fn lock(&self) -> MutexGuard<'_, Forgets> {
        self.forgets.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn remember(&self, conversation_id: &str) {
        let mut forgets = self.lock();
        let at = self.count.fetch_add(1, Ordering::SeqCst) + 1;
        let ids = &mut forgets.ids;
        ids.retain(|(id, _)| id != conversation_id);
        if ids.len() >= FORGOTTEN {
            ids.pop_front();
        }
        ids.push_back((conversation_id.to_owned(), at));
    }

    /// Every conversation at once, counted as one forget and under the same lock, so a turn being
    /// written now finishes first and the erase that follows takes it.
    fn remember_every(&self) {
        let mut forgets = self.lock();
        forgets.every = self.count.fetch_add(1, Ordering::SeqCst) + 1;
    }

    fn now(&self) -> u64 {
        self.count.load(Ordering::SeqCst)
    }
}

/// The app's one set of forgotten ids: `delete_conversation` adds to it, every [`Keeping`] reads it.
fn shared() -> &'static Forgotten {
    static FORGOTTEN_IDS: OnceLock<Forgotten> = OnceLock::new();
    FORGOTTEN_IDS.get_or_init(Forgotten::default)
}

/// Keep no turn of `conversation_id` that has already begun: it has been deleted, and a turn of it
/// still streaming will end with a `finished` that must not write it back.
///
/// Taken under the same lock a [`Keeping`] holds while it writes, so a turn that was already
/// writing finishes first and the delete that follows takes its turn with it.
pub fn forget(conversation_id: &str) {
    shared().remember(conversation_id);
}

/// Keep no turn that has already begun, of any conversation: "Erase everything now" is about to
/// erase them all (`conversations::forget_with_history`), and a turn still streaming would end with
/// a `finished` that writes its thread straight back. [`forget`] for every id, under its lock.
pub fn forget_every_conversation() {
    shared().remember_every();
}

/// A sink that keeps the turn when it ends, then passes every event on unchanged.
pub struct Keeping<S> {
    inner: S,
    store: Arc<Store>,
    conversation_id: String,
    provider: String,
    model: String,
    question: String,
    /// The provider gate's result for this turn. It is recorded before the first provider call.
    vault_outcomes: crate::vault::ask::VaultOutcomeLedger,
    /// The clips cited anywhere in what the turn sent (`KeptAnswer::sent_clips`).
    sent_clips: Vec<String>,
    forgotten: &'static Forgotten,
    /// How many forgets there had been when this turn began (`Forgotten`).
    born: u64,
}

impl<S> Keeping<S> {
    /// `provider` and `model` are recorded only if this turn creates the conversation
    /// (`conversations::keep_turn`); `question` is kept byte for byte; `sent_clips` are the clips
    /// what the turn sent cites, so one hidden before the turn ends takes its answer.
    pub fn new(
        inner: S,
        store: Arc<Store>,
        conversation_id: &str,
        provider: &str,
        model: &str,
        question: String,
        sent_clips: Vec<String>,
    ) -> Self {
        let forgotten = shared();
        Self {
            inner,
            store,
            conversation_id: conversation_id.to_owned(),
            provider: provider.to_owned(),
            model: model.to_owned(),
            question,
            vault_outcomes: crate::vault::ask::VaultOutcomeLedger::default(),
            sent_clips,
            born: forgotten.now(),
            forgotten,
        }
    }

    pub fn with_vault_outcomes(mut self, outcomes: crate::vault::ask::VaultOutcomeLedger) -> Self {
        self.vault_outcomes = outcomes;
        self
    }
}

impl<S: AiEventSink> Keeping<S> {
    /// Write the turn, unless its conversation was deleted. The error, if any, is the store's.
    fn keep(&self, outcome: &TurnOutcome) -> Result<(), crate::store::StoreError> {
        // Held across the write, so `forget` cannot fall between the check and the insert.
        let forgets = self.forgotten.lock();
        if forgets.hold_back(&self.conversation_id, self.born) {
            return Ok(());
        }
        let usage = match outcome {
            TurnOutcome::Done { usage, .. } => *usage,
            TurnOutcome::Failed { .. } | TurnOutcome::Cancelled { .. } => None,
        };
        let answer = KeptAnswer { text: outcome.answer(), usage, sent_clips: &self.sent_clips };
        let question = crate::vault::ask::encode_kept(&self.question, &self.vault_outcomes.snapshot());
        conversations::keep_turn(&self.store, &self.conversation_id, &self.provider, &self.model, &question, Some(answer))
            .map(|_| ())
    }
}

impl<S: AiEventSink> AiEventSink for Keeping<S> {
    fn delta(&self, conversation_id: &str, delta: &str) {
        self.inner.delta(conversation_id, delta);
    }

    fn alive(&self, conversation_id: &str) {
        self.inner.alive(conversation_id);
    }

    fn tool(&self, conversation_id: &str, card: &ToolCard) {
        self.inner.tool(conversation_id, card);
    }

    fn vault(&self, conversation_id: &str, outcomes: &[crate::vault::ask::VaultOutcome]) {
        self.inner.vault(conversation_id, outcomes);
    }

    fn finished(&self, conversation_id: &str, outcome: TurnOutcome) {
        if let Err(e) = self.keep(&outcome) {
            // The store's error and the id, never the question or the answer (AGENTS.md §1.4).
            tracing::warn!(conversation = %self.conversation_id, "an Ask turn was not kept: {e}");
            // Before `finished`: the panel stops hearing a turn at `ai:done`.
            self.inner.tool(conversation_id, &not_kept(&e));
        }
        self.inner.finished(conversation_id, outcome);
    }
}

/// The card a turn that could not be kept ends with: what happened, and that the answer is only
/// on screen now.
fn not_kept(error: &crate::store::StoreError) -> ToolCard {
    ToolCard {
        call_id: "kept".into(),
        tool: NOT_KEPT_TOOL.into(),
        policy: Policy::Auto,
        phase: ToolPhase::Failed,
        summary: "Not saved to your conversations".into(),
        outcome: Some(format!(
            "Dibs could not save this turn: {error}. It stays on screen until you close the thread."
        )),
        items: vec![],
        preview: None,
        approval_id: None,
        sent: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::provider::{Role, Usage};
    use crate::ai::tools::{Policy, ToolCard, ToolPhase};
    use crate::store::conversations;
    use std::sync::Mutex;

    /// Every event the wrapped sink heard, in order — the panel's view of the turn.
    #[derive(Default)]
    struct Heard(Mutex<Vec<String>>, Mutex<Vec<ToolCard>>);

    impl Heard {
        fn events(&self) -> Vec<String> {
            self.0.lock().unwrap().clone()
        }
        fn cards(&self) -> Vec<ToolCard> {
            self.1.lock().unwrap().clone()
        }
    }

    impl AiEventSink for Arc<Heard> {
        fn delta(&self, _: &str, delta: &str) {
            self.0.lock().unwrap().push(format!("delta:{delta}"));
        }
        fn alive(&self, _: &str) {
            self.0.lock().unwrap().push("alive".into());
        }
        fn tool(&self, _: &str, card: &ToolCard) {
            self.0.lock().unwrap().push(format!("tool:{}", card.tool));
            self.1.lock().unwrap().push(card.clone());
        }
        fn finished(&self, _: &str, outcome: TurnOutcome) {
            self.0.lock().unwrap().push(format!("finished:{}", outcome.answer()));
        }
    }

    fn keeping(id: &str, question: &str) -> (Arc<Store>, Arc<Heard>, Keeping<Arc<Heard>>) {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let heard = Arc::new(Heard::default());
        let sink = Keeping::new(heard.clone(), store.clone(), id, "anthropic", "m", question.to_owned(), vec![]);
        (store, heard, sink)
    }

    fn kept(store: &Store, id: &str) -> Vec<(Role, String)> {
        conversations::load(store, id)
            .unwrap()
            .map(|c| c.messages.into_iter().map(|m| (m.role, m.content)).collect())
            .unwrap_or_default()
    }

    #[test]
    fn a_finished_turn_is_kept_before_the_panel_hears_it_end() {
        // The panel may reopen ⌘Y the moment it hears `ai:done`; the thread must already be there.
        let (store, heard, sink) = keeping("conv-kept-done", "why?");
        let usage = Usage { input_tokens: 2, output_tokens: 3 };
        sink.finished("conv-kept-done", TurnOutcome::Done { answer: "because".into(), usage: Some(usage) });

        assert_eq!(
            kept(&store, "conv-kept-done"),
            vec![(Role::User, "why?".to_owned()), (Role::Assistant, "because".to_owned())]
        );
        let loaded = conversations::load(&store, "conv-kept-done").unwrap().unwrap();
        assert_eq!(loaded.conversation.provider, "anthropic");
        assert_eq!(loaded.messages[1].usage, Some(usage), "a finished turn's token report is kept with it");
        assert_eq!(heard.events(), vec!["finished:because"], "the panel hears the end exactly once");
    }

    #[test]
    fn a_stopped_turn_keeps_what_was_read() {
        // Esc mid-answer: the user read part of it and may follow up on it, so it is the answer.
        let (store, _heard, sink) = keeping("conv-kept-stopped", "q");
        sink.finished("conv-kept-stopped", TurnOutcome::Cancelled { answer: "part".into() });

        assert_eq!(kept(&store, "conv-kept-stopped")[1], (Role::Assistant, "part".to_owned()));
    }

    #[test]
    fn a_turn_that_failed_before_a_word_keeps_its_question_alone() {
        // The question is still worth finding again; an empty answer would draw as a blank one.
        let (store, _heard, sink) = keeping("conv-kept-failed", "q");
        sink.finished(
            "conv-kept-failed",
            TurnOutcome::Failed { answer: String::new(), message: "401".into(), status: Some(401) },
        );

        assert_eq!(kept(&store, "conv-kept-failed"), vec![(Role::User, "q".to_owned())]);
    }

    #[test]
    fn the_question_it_was_given_is_kept_byte_for_byte() {
        // What `ask_send` chose to keep (the last user message as sent, `kept_question`) is
        // written unaltered: the handed clip's link has to survive, because a resumed thread's
        // follow-up names its sources from it (`ipc::commands::asked_about_clips`).
        let question = format!("q\n\n(Quoted above: {}x)", crate::links::CLIP);
        let question = question.as_str();
        let (store, _heard, sink) = keeping("conv-kept-verbatim", question);
        sink.finished("conv-kept-verbatim", TurnOutcome::Done { answer: "a".into(), usage: None });

        assert_eq!(kept(&store, "conv-kept-verbatim")[0].1, question);
    }

    #[test]
    fn a_turn_keeps_the_provider_gates_vault_outcome() {
        let (store, _heard, sink) = keeping("conv-vault-outcome", "summarise");
        let ledger = crate::vault::ask::VaultOutcomeLedger::default();
        ledger.record(vec![crate::vault::ask::VaultOutcome {
            reference: crate::vault::ask::VaultRef {
                vault_id: crate::vault::ask::VaultId { root: "/vault".into(), device: "1".into(), inode: "2".into() },
                path: "Plan.md".into(),
                heading: None,
                label: "Plan".into(),
                max_chars: 100,
                presentation: crate::vault::ask::VaultPresentation::Attachment,
            },
            sent_chars: Some(37),
            reason: None,
            truncated: false,
            detail: None,
        }]);
        let sink = sink.with_vault_outcomes(ledger);

        sink.finished("conv-vault-outcome", TurnOutcome::Done { answer: "done".into(), usage: None });

        let question = &conversations::load(&store, "conv-vault-outcome").unwrap().unwrap().messages[0].content;
        let (visible, outcomes) = crate::vault::ask::decode_kept(question);
        assert_eq!(visible, "summarise");
        assert_eq!(outcomes[0].sent_chars, Some(37));
    }

    #[test]
    fn a_conversation_deleted_while_its_turn_streams_is_not_kept_again() {
        // ⌘Y's delete on the open thread stops its turn, and the stop ends that turn with a
        // `finished` — which must not write the thread back the moment after it was deleted.
        let (store, heard, sink) = keeping("conv-kept-forgotten", "q");
        forget("conv-kept-forgotten");
        sink.finished("conv-kept-forgotten", TurnOutcome::Cancelled { answer: "part".into() });

        assert!(conversations::load(&store, "conv-kept-forgotten").unwrap().is_none());
        assert_eq!(heard.events(), vec!["finished:part"], "the panel still hears the turn end");
    }

    #[test]
    fn a_turn_begun_after_its_conversation_was_deleted_is_kept_again() {
        // Premise: the field's answer card still holds a thread deleted from ⌘Y (only the Ask
        // tab's own thread is reset by the delete), and the user asks it a follow-up. Forgetting
        // is for the turn that was streaming when the delete came; a turn begun after it starts
        // the thread again, or every follow-up there is lost for the rest of the run, unsaid.
        let store = Arc::new(Store::open_in_memory().unwrap());
        let heard = Arc::new(Heard::default());
        forget("conv-kept-after-delete");
        let sink = Keeping::new(heard, store.clone(), "conv-kept-after-delete", "anthropic", "m", "again?".into(), vec![]);
        sink.finished("conv-kept-after-delete", TurnOutcome::Done { answer: "yes".into(), usage: None });

        assert_eq!(
            kept(&store, "conv-kept-after-delete"),
            vec![(Role::User, "again?".to_owned()), (Role::Assistant, "yes".to_owned())]
        );
    }

    impl<S> Keeping<S> {
        /// As [`Keeping::new`] made it, held back by `forgotten` rather than the app's one set: a
        /// test that forgets every conversation would otherwise hold back any other test's turn
        /// begun beside it in this process.
        fn against(mut self, forgotten: &'static Forgotten) -> Self {
            self.born = forgotten.now();
            self.forgotten = forgotten;
            self
        }
    }

    #[test]
    fn a_turn_streaming_across_erase_everything_is_not_kept_and_one_begun_after_it_is() {
        // The owner's decision (2026-11-05): "Erase everything now" erases every kept conversation.
        // A turn streaming across it is stopped, and its `finished` — whatever its thread — must not
        // write the thread back the moment after the erase (`keep_turn` creates the row). A turn
        // begun after the erase is kept as a new thread, as after ⌘Y's delete.
        let forgotten: &'static Forgotten = Box::leak(Box::default());
        let store = Arc::new(Store::open_in_memory().unwrap());
        let heard = Arc::new(Heard::default());
        let begun = |id: &str, question: &str| {
            Keeping::new(heard.clone(), store.clone(), id, "anthropic", "m", question.to_owned(), vec![]).against(forgotten)
        };
        let open = begun("conv-erase-open", "q");
        let card = begun("conv-erase-card", "q2");

        // `erase_history`'s order: forget, stop (the turns' own `finished` below), erase.
        forgotten.remember_every();
        crate::store::trash::forget_everything(&store).unwrap();
        open.finished("conv-erase-open", TurnOutcome::Cancelled { answer: "part".into() });
        card.finished("conv-erase-card", TurnOutcome::Done { answer: "all".into(), usage: None });

        for id in ["conv-erase-open", "conv-erase-card"] {
            assert!(conversations::load(&store, id).unwrap().is_none(), "{id} was written back after Erase everything");
        }
        assert_eq!(heard.events(), vec!["finished:part", "finished:all"], "the panel still hears each turn end");

        let after = begun("conv-erase-open", "again?");
        after.finished("conv-erase-open", TurnOutcome::Done { answer: "yes".into(), usage: None });
        assert_eq!(
            kept(&store, "conv-erase-open"),
            vec![(Role::User, "again?".to_owned()), (Role::Assistant, "yes".to_owned())],
            "a turn begun after the erase is not kept"
        );
    }

    #[test]
    fn a_turn_begins_without_waiting_on_a_write() {
        // REVIEW M1. `Keeping::new` runs in `ask_send`, a synchronous command on the main thread,
        // and a `Keeping` writing a turn holds the forgets' lock across `keep_turn` — through the
        // store's one connection lock too. Reading the count under that lock froze the panel for as
        // long as any other turn took to be kept. So the count is an atomic, read with no lock.
        let src = include_str!("kept.rs");
        let src = &src[..src.find("#[cfg(test)]\nmod tests {").expect("the tests module")];
        let body = |signature: &str| {
            let at = src.find(signature).unwrap_or_else(|| panic!("{signature} is gone"));
            let rest = &src[at..];
            rest[..rest.find("\n    }\n").expect("the body's end")].to_owned()
        };
        let now = body("fn now(&self) -> u64 {");
        assert!(!now.contains("lock()") && now.contains(".load("), "the count is read under the lock:\n{now}");
        assert!(!body("    pub fn new(").contains("lock()"), "a turn waits on the forgets' lock to begin");
    }

    #[test]
    fn a_turn_that_sent_a_clip_hidden_before_it_ended_keeps_no_answer() {
        // REREVIEW2 N9: the follow-up names no clip, but the thread it sent did, and the clip was
        // hidden while it streamed. What the turn sent is what `Keeping` hands the store.
        use crate::contracts::{ClipKind, ClipSource};
        use crate::store::clips::{insert, new_id, FlavorBytes, NewClip, NewFlavor};
        let store = Arc::new(Store::open_in_memory().unwrap());
        let clip = new_id();
        insert(
            &store,
            &NewClip {
                id: clip.clone(),
                kind: ClipKind::Text,
                hash: format!("h-{clip}"),
                preview_text: "PIN 4242".into(),
                source: ClipSource { bundle_id: None, app_name: None },
                meta: serde_json::json!({}),
                flavors: vec![NewFlavor { uti: crate::capture::classify::UTI_TEXT.into(), bytes: FlavorBytes::Inline(b"PIN 4242".to_vec()) }],
                copied_at: "2026-11-05T10:00:00Z".into(),
            },
        )
        .unwrap();
        let heard = Arc::new(Heard::default());
        let sink = Keeping::new(heard, store.clone(), "conv-kept-sent", "anthropic", "m", "say it again".into(), vec![clip.clone()]);
        crate::store::clips::set_secret(&store, &clip, true).unwrap();
        sink.finished("conv-kept-sent", TurnOutcome::Done { answer: "4242".into(), usage: None });

        assert_eq!(
            kept(&store, "conv-kept-sent"),
            vec![(Role::User, "say it again".to_owned()), (Role::Assistant, conversations::HIDDEN_ANSWER.to_owned())]
        );
    }

    #[test]
    fn a_turn_that_cannot_be_saved_says_so_on_the_answer() {
        // A failure the user can act on reaches the screen (AGENTS.md §1.1): an answer that
        // looks kept and is not is found missing a week later, with nothing to say why.
        let (store, heard, sink) = keeping("conv-kept-unsaved", "the secret plan for Tuesday");
        store.conn().execute_batch("DROP TABLE messages").unwrap();
        sink.finished("conv-kept-unsaved", TurnOutcome::Done { answer: "a".into(), usage: None });

        // Before `finished`, because the panel stops hearing a turn at `ai:done`.
        assert_eq!(heard.events(), vec![format!("tool:{NOT_KEPT_TOOL}"), "finished:a".to_owned()]);
        let card = &heard.cards()[0];
        assert_eq!(card.phase, ToolPhase::Failed);
        assert_eq!(card.policy, Policy::Auto);
        let shown = format!("{} {}", card.summary, card.outcome.clone().unwrap_or_default());
        assert!(shown.contains("could not save"), "{shown}");
        for word in ["secret", "plan", "Tuesday"] {
            assert!(!shown.contains(word), "the card quotes the question: {shown}");
        }
    }

    #[test]
    fn deltas_and_cards_pass_through_untouched() {
        // Only the end of a turn is kept; a turn still streaming has written nothing, so a crash
        // mid-answer loses that one question and nothing else.
        let (store, heard, sink) = keeping("conv-kept-passing", "q");
        let card = ToolCard {
            call_id: "1".into(),
            tool: "search_clips".into(),
            policy: Policy::Auto,
            phase: ToolPhase::Done,
            summary: "Searched".into(),
            outcome: None,
            items: vec![],
            preview: None,
            approval_id: None,
            sent: None,
        };
        sink.delta("conv-kept-passing", "par");
        sink.alive("conv-kept-passing");
        sink.tool("conv-kept-passing", &card);

        assert_eq!(heard.events(), vec!["delta:par", "alive", "tool:search_clips"]);
        assert_eq!(heard.cards(), vec![card]);
        assert!(conversations::load(&store, "conv-kept-passing").unwrap().is_none());
    }
}
