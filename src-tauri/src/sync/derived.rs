//! Clips made from other clips, and what they inherit.
//!
//! Decision 9 inserts every Dibs-made clip directly. The producer passes its source ids to
//! `self_write::record_new_clip`, which resolves them under the secrecy-transition lock and calls
//! [`inherited`]. [`annotate_meta`] then adds all ancestry to the metadata before the row's one
//! insertion transaction. No digest, pasteboard registration, delayed capture, or post-insert
//! backfill carries privacy state.
//!
//! Ask still needs the process-local [`Registry`] to remember which clips a turn and conversation
//! used. `push_clip` reads that provenance synchronously and passes it to the direct-insert helper.
//! A resumed thread whose beginning this process did not see is unknown and therefore stays on
//! this Mac.

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

use serde_json::Value;

use crate::store::{clips, Store};

pub const META_DERIVED_FROM: &str = "derivedFrom";
pub const META_DERIVED_APPS: &str = "derivedFromApps";
pub const META_KEPT_HERE: &str = "syncKeptHere";
/// Made from a clip whose secrecy is uncertain — a password manager's, or one its app marked
/// concealed (`capture::secrecy::clip_is_uncertain`), or one made from such a clip. Ask never
/// reads it, as it never reads its source. Absent on every other row.
pub const META_DERIVED_UNCERTAIN: &str = "derivedFromUncertain";

/// Turns whose sources are remembered: Ask's own ledger keeps 32 finished answers.
pub const TURNS_KEPT: usize = 32;
/// Conversations whose sources are remembered, so a follow-up inherits what its thread began with.
pub const CONVERSATIONS_KEPT: usize = 32;

/// Where a text Dibs made came from: the clips it was made from, or — when that cannot be told —
/// UNKNOWN, which keeps what is made from it on this Mac. FAIL CLOSED, by the ruling of round 2:
/// a thread resumed after a relaunch, or one older than this registry keeps, has sources this run
/// never saw, and an answer that no noted turn wrote may have been made from anything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Provenance {
    pub sources: Vec<String>,
    /// The sources cannot be told: kept here.
    pub unknown: bool,
}

impl Provenance {
    /// Made from these clips.
    pub fn from_clips(sources: &[String]) -> Self {
        Self { sources: unique(sources), unknown: false }
    }

    /// Made from something this run cannot name.
    pub fn unknown() -> Self {
        Self { sources: Vec::new(), unknown: true }
    }

    fn join(&self, other: &Provenance) -> Provenance {
        Provenance { sources: unique(&[self.sources.clone(), other.sources.clone()].concat()), unknown: self.unknown || other.unknown }
    }

    /// Made from nothing a sync rule is about: an ordinary clip.
    pub fn is_ordinary(&self) -> bool {
        !self.unknown && self.sources.is_empty()
    }
}

#[derive(Default)]
struct Noted {
    turns: VecDeque<(String, Provenance)>,
    conversations: VecDeque<(String, Provenance)>,
}

/// What has been noted. The app's one is [`shared`]; a test makes its own.
#[derive(Default)]
pub struct Registry(Mutex<Noted>);

/// The app's registry.
pub fn shared() -> &'static Registry {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    REGISTRY.get_or_init(Registry::default)
}

fn unique(ids: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in ids {
        if !id.is_empty() && !out.contains(id) {
            out.push(id.clone());
        }
    }
    out
}

fn bounded<T>(queue: &mut VecDeque<T>, cap: usize) {
    while queue.len() >= cap {
        queue.pop_front();
    }
}

impl Registry {
    fn noted(&self) -> std::sync::MutexGuard<'_, Noted> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Ask's turn `turn_id` has this provenance.
    pub fn note_turn(&self, turn_id: &str, provenance: &Provenance) {
        if turn_id.is_empty() {
            return;
        }
        let mut noted = self.noted();
        noted.turns.retain(|(id, _)| id != turn_id);
        bounded(&mut noted.turns, TURNS_KEPT);
        noted.turns.push_back((turn_id.to_owned(), provenance.clone()));
    }

    /// An Ask turn in `conversation` begins, made from `sources`. It is noted with them AND with
    /// everything its conversation was noted with before, and the conversation keeps them all — so
    /// a follow-up ("make it shorter" after ⌘⇧S on a clip, whose own message cites nothing) is made
    /// from that clip too. `resumed` is a thread with earlier turns: if this run never saw its
    /// beginning (a relaunch since, or more than [`CONVERSATIONS_KEPT`] threads ago), its sources
    /// are UNKNOWN, and so is everything made from it. Returns what the turn was noted with.
    pub fn note_ask(&self, conversation: &str, turn: &str, sources: &[String], resumed: bool) -> Provenance {
        let all = {
            let mut noted = self.noted();
            let before = match noted.conversations.iter().find(|(id, _)| id == conversation) {
                Some((_, known)) => known.clone(),
                None if resumed => Provenance::unknown(),
                None => Provenance::default(),
            };
            let all = before.join(&Provenance::from_clips(sources));
            if !conversation.is_empty() {
                noted.conversations.retain(|(id, _)| id != conversation);
                bounded(&mut noted.conversations, CONVERSATIONS_KEPT);
                noted.conversations.push_back((conversation.to_owned(), all.clone()));
            }
            all
        };
        self.note_turn(turn, &all);
        all
    }

    /// More sources for a turn under way — the clips an Ask look-up (`ai.tools`) found and handed
    /// to the model — added to the turn and to its conversation.
    pub fn note_found(&self, conversation: &str, turn: &str, found: &[String]) {
        if found.is_empty() {
            return;
        }
        let extra = Provenance::from_clips(found);
        let mut noted = self.noted();
        for (id, provenance) in noted.turns.iter_mut() {
            if id == turn {
                *provenance = provenance.join(&extra);
            }
        }
        for (id, provenance) in noted.conversations.iter_mut() {
            if id == conversation {
                *provenance = provenance.join(&extra);
            }
        }
    }

    /// The provenance of `push_clip`'s text: the newest noted turn whose answer Ask's ledger says
    /// the text is (`ai::answered::Ledger::check`, so the answer as the card drew it matches) —
    /// or UNKNOWN when no noted turn's is: `push_clip` only ever files text Dibs made, so a text
    /// nothing here accounts for was made from something this run cannot name.
    pub fn provenance_of_answer(&self, is_answer_of: &dyn Fn(&str) -> bool) -> Provenance {
        let turns: Vec<(String, Provenance)> = self.noted().turns.iter().rev().cloned().collect();
        turns.into_iter().find(|(turn, _)| is_answer_of(turn)).map(|(_, p)| p).unwrap_or_else(Provenance::unknown)
    }
}

/// Every clip id `texts` cite as `dibs://clip/<id>` (`crate::links::CLIP`) — what an Ask look-up's
/// items cite (`ipc::commands::NotingTool`), and, in `ask_send`, every clip a kept turn was sent with
/// (`ai::kept`), read as the hide reads a link. Not how a question's sources are read: a note
/// attached to one cites clips the question never handed over (`ipc::commands::asked_about_clips`).
pub fn cited_clips<'a>(texts: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    cited_clips_after(crate::links::CLIP, texts)
}

/// [`cited_clips`]'s grammar after another ASCII prefix: each id once, in order. Only for the
/// provider gate's reading of 0.5.0's clip links (`bridge_0_5_0::clips_cited_in_0_5_0_links`); every
/// other reader reads [`cited_clips`].
pub fn cited_clips_after<'a>(prefix: &str, texts: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out = Vec::new();
    // An empty prefix is found at every position, and the loop below would never move on.
    if prefix.is_empty() {
        return out;
    }
    for text in texts {
        let mut rest = text;
        while let Some(at) = rest.find(prefix) {
            let after = &rest[at + prefix.len()..];
            let id: String = after.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
            if !id.is_empty() && !out.contains(&id) {
                out.push(id);
            }
            // On from the end of the link's prefix, which is ASCII: one byte into `after` split a
            // character that is not (`dibs://clip/…`), and the slice panicked in `ask_send`.
            rest = after;
        }
    }
    out
}

/// What a derived clip inherits from its sources.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Inherited {
    pub from: Vec<String>,
    pub apps: Vec<String>,
    pub kept_here: bool,
    pub hidden: bool,
    /// A source's secrecy is uncertain (`capture::secrecy::clip_is_uncertain`), so this one's is:
    /// recorded as [`META_DERIVED_UNCERTAIN`], since the source may be gone when Ask asks.
    pub uncertain: bool,
}

/// Read what `sources` pass on, from their rows as they are now.
pub fn inherited(store: &Store, sources: &[String]) -> Inherited {
    let mut out = Inherited { from: sources.to_vec(), ..Inherited::default() };
    for id in sources {
        let Ok(Some(source)) = clips::get(store, id) else {
            // Gone already — deleted, evicted — so what it was cannot be read: kept here, the
            // direction that never sends a clip the user may have meant to keep to one Mac.
            out.kept_here = true;
            continue;
        };
        if clips::is_secret(&source) {
            out.hidden = true;
            out.kept_here = true;
        }
        // A password manager's clip, one its app marked concealed, or one made from either: not
        // hidden, so nothing else here keeps what is made of it — and Ask must not read it either.
        if crate::capture::secrecy::clip_is_uncertain(&source) {
            out.kept_here = true;
            out.uncertain = true;
        }
        if let Some(app) = source.source.bundle_id.clone().filter(|a| !a.is_empty()) {
            if !out.apps.contains(&app) {
                out.apps.push(app);
            }
        }
        let facts = super::service::facts_of(&source.meta);
        if let Some(derived) = &facts.derived {
            out.kept_here |= derived.kept_here;
            for app in &derived.apps {
                if !out.apps.contains(app) {
                    out.apps.push(app.clone());
                }
            }
        }
        // A source that is only a file reference never syncs, so neither does what was made from
        // it. (A clip made from a file's CONTENTS is not derived from a clip at all.)
        if let Some(local) = super::service::local_clip(store, id) {
            if super::local::shareable(&local).is_none() {
                out.kept_here = true;
            }
        }
    }
    out
}

/// Put direct new-clip ancestry into the metadata that [`clips::insert`] commits.
///
/// Decision 9 makes this part of the row's insertion rather than a second update after a
/// pasteboard capture. A process handover or expired in-memory registration therefore cannot
/// separate the clip from the uncertainty and sync restrictions it inherited.
pub fn annotate_meta(meta: &mut Value, inherited: &Inherited) {
    let map = match meta {
        Value::Object(map) => map,
        _ => {
            *meta = serde_json::json!({});
            meta.as_object_mut().expect("the replacement is an object")
        }
    };
    map.insert(META_DERIVED_FROM.to_owned(), Value::from(inherited.from.clone()));
    map.insert(META_DERIVED_APPS.to_owned(), Value::from(inherited.apps.clone()));
    if inherited.kept_here {
        map.insert(META_KEPT_HERE.to_owned(), Value::Bool(true));
    }
    if inherited.uncertain {
        map.insert(META_DERIVED_UNCERTAIN.to_owned(), Value::Bool(true));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::Clip;
    use crate::links::{CLIP, NOTE};

    fn insert(store: &Store, hash: &str, text: &str, app: Option<&str>) -> Clip {
        clips::insert(
            store,
            &clips::NewClip {
                id: clips::new_id(),
                kind: crate::contracts::ClipKind::Text,
                hash: hash.into(),
                preview_text: text.into(),
                source: crate::contracts::ClipSource { bundle_id: app.map(str::to_owned), app_name: None },
                meta: serde_json::json!({}),
                flavors: vec![clips::NewFlavor {
                    uti: crate::capture::classify::UTI_TEXT.into(),
                    bytes: clips::FlavorBytes::Inline(text.as_bytes().to_vec()),
                }],
                copied_at: "2026-10-29T09:00:00Z".into(),
            },
        )
        .expect("inserts")
    }

    #[test]
    fn hidden_ancestry_is_identified_before_direct_insertion() {
        let store = Store::open_in_memory().expect("store");
        let source = insert(&store, "h-src", "the original", Some("com.work.app"));
        clips::set_secret(&store, &source.id, true).expect("hidden");
        let inherited = inherited(&store, std::slice::from_ref(&source.id));
        assert!(inherited.hidden);
        assert!(inherited.kept_here);
        assert_eq!(inherited.apps, ["com.work.app"]);
    }

    #[test]
    fn a_clip_made_from_a_marked_or_password_manager_clip_is_kept_here() {
        // A summary of a password copied from Passwords, or a rewrite of a private window's copy,
        // is made of something Dibs cannot judge to be anything but a secret — so it stays on
        // this Mac as its source does (`capture::secrecy::uncertain`). Neither source is hidden,
        // so nothing else here would keep it.
        let store = Store::open_in_memory().expect("store");
        let from_passwords = insert(&store, "h-pw", "a password", Some("COM.APPLE.PASSWORDS"));
        let private = insert(&store, "h-private", "a private copy", Some("org.mozilla.firefox"));
        clips::mark_concealed(&store, &private.id).expect("marked");
        let ordinary = insert(&store, "h-ok", "an ordinary copy", Some("com.apple.Safari"));

        assert!(inherited(&store, std::slice::from_ref(&from_passwords.id)).kept_here, "made from a password manager's clip");
        assert!(inherited(&store, std::slice::from_ref(&private.id)).kept_here, "made from a marked clip");
        assert!(!inherited(&store, std::slice::from_ref(&ordinary.id)).kept_here, "the control: an ordinary source");
        assert!(!inherited(&store, std::slice::from_ref(&ordinary.id)).hidden, "kept here, not hidden");
    }

    /// An uncertain source makes the metadata prepared for direct insertion uncertain too.
    #[test]
    fn direct_metadata_inherits_uncertainty_from_marked_and_password_manager_sources() {
        let store = Store::open_in_memory().expect("store");
        let marked = insert(&store, "h-private", "a private copy", Some("org.mozilla.firefox"));
        clips::mark_concealed(&store, &marked.id).expect("marked");
        let manager = insert(&store, "h-pw", "a password", Some("com.apple.Passwords"));
        let ordinary = insert(&store, "h-ok", "an ordinary copy", Some("com.apple.Safari"));

        for source in [&marked, &manager] {
            let inherited = inherited(&store, std::slice::from_ref(&source.id));
            let mut meta = serde_json::json!({});
            annotate_meta(&mut meta, &inherited);
            assert_eq!(meta[META_DERIVED_UNCERTAIN], serde_json::json!(true), "{meta}");
        }
        let mut meta = serde_json::json!({});
        annotate_meta(&mut meta, &inherited(&store, std::slice::from_ref(&ordinary.id)));
        assert!(meta.get(META_DERIVED_UNCERTAIN).is_none(), "{meta}");
    }

    /// The parser, alone: each id once, in order, and a note's link is not a clip's. Which texts it
    /// is given decides what is a source — a look-up's item cites; a question's sources are its
    /// headers' clips, read by `ipc::commands::asked_about_clips` (fix round 4). The name is older
    /// than that, and kept: the release gate's baselines list tests by name.
    #[test]
    fn the_clips_an_ask_message_cites_are_its_sources() {
        let message = format!("What is this?\n\nAttached clip “deploy” ({CLIP}0192aaaa-0000-7000-8000-000000000001, Tue · Mail):\n\"\"\"\nx\n\"\"\"\nand {CLIP}b2, {CLIP}b2 again; {NOTE}n1 is a note");
        assert_eq!(cited_clips([message.as_str()]), vec!["0192aaaa-0000-7000-8000-000000000001".to_owned(), "b2".to_owned()]);
        assert!(cited_clips(["no citations here", CLIP]).is_empty());
    }

    /// The bug hunt (0.5.0): a link cut off by a character outside ASCII — a model's
    /// `dibs://clip/…`, a quote's `dibs://clip/”` — names no clip, and is read past rather than
    /// sliced through; and a doubled link names the id at its end, as the hide's scrub reads it
    /// (`store::conversations`), so the two cannot disagree about what a turn sent.
    #[test]
    fn a_link_cut_off_by_a_character_outside_ascii_names_no_clip() {
        let (cut, quoted) = (format!("see {CLIP}… for the clip"), format!("“{CLIP}”"));
        assert!(cited_clips([cut.as_str(), quoted.as_str()]).is_empty());
        assert_eq!(cited_clips([format!("{CLIP}é then {CLIP}b2").as_str()]), vec!["b2".to_owned()]);
        assert!(cited_clips([format!("[x]({CLIP}{CLIP}b3)").as_str()]).contains(&"b3".to_owned()));
    }

    /// Phase 2, item 4: "Ask AI about this" hands a clip over as the question's context, and
    /// `composeUserContent` (`surfaces/ask/context.ts`) cites it by its link in that header — so it
    /// is the turn's source, and an answer kept as a clip inherits where it came from: an excluded
    /// app's clip, asked about, makes an answer that stays on this Mac too.
    #[test]
    fn a_clip_handed_to_ask_as_its_context_is_a_source_of_the_answer() {
        let store = Store::open_in_memory().expect("store");
        let source = insert(&store, "h-vault", "the vault's recovery steps", Some("com.work.vault"));
        let message = format!("summarise this\n\nContext from Recovery ({CLIP}{}):\n\"\"\"\nthe vault's recovery steps\n\"\"\"", source.id);
        let registry = Registry::default();
        let noted = registry.note_ask("conv-handed", "turn-handed", &cited_clips([message.as_str()]), false);
        assert_eq!(noted.sources, vec![source.id.clone()]);
        let provenance = registry.provenance_of_answer(&|turn| turn == "turn-handed");
        let inherited = inherited(&store, &provenance.sources);
        let mut meta = serde_json::json!({});
        annotate_meta(&mut meta, &inherited);
        assert_eq!(meta[META_DERIVED_APPS], serde_json::json!(["com.work.vault"]), "the answer does not inherit the clip's app");
    }

    #[test]
    fn a_follow_up_in_a_thread_inherits_what_the_thread_began_with() {
        let registry = Registry::default();
        let clip = |ids: &[&str]| Provenance::from_clips(&ids.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>());
        // ⌘⇧S on a clip, then "make it shorter", whose own message cites nothing.
        registry.note_ask("conv-1", "verb-turn", &["the-clip".to_owned()], false);
        assert_eq!(registry.note_ask("conv-1", "follow-up", &[], true), clip(&["the-clip"]));
        assert_eq!(registry.provenance_of_answer(&|turn| turn == "follow-up"), clip(&["the-clip"]));
        // A later turn that attaches another clip carries both.
        assert_eq!(registry.note_ask("conv-1", "third", &["another".to_owned()], true), clip(&["the-clip", "another"]));
        // A new conversation inherits nothing, and is ordinary.
        assert!(registry.note_ask("conv-2", "elsewhere", &[], false).is_ordinary());
        assert!(registry.provenance_of_answer(&|turn| turn == "elsewhere").is_ordinary());
        // What a look-up found during a turn is the turn's, and its thread's, too.
        registry.note_found("conv-2", "elsewhere", &["found-by-search".to_owned()]);
        assert_eq!(registry.provenance_of_answer(&|turn| turn == "elsewhere"), clip(&["found-by-search"]));
        assert_eq!(registry.note_ask("conv-2", "next", &[], true), clip(&["found-by-search"]));
    }

    /// FAIL CLOSED: a thread this run never saw begin — Dibs was relaunched since, or it is
    /// older than [`CONVERSATIONS_KEPT`] threads — has sources this run cannot name, and an answer
    /// no noted turn wrote may have been made from anything. Both are kept here.
    #[test]
    fn what_this_run_cannot_trace_is_kept_here() {
        let registry = Registry::default();
        assert!(registry.note_ask("from-before-the-relaunch", "t", &[], true).unknown);
        assert!(registry.provenance_of_answer(&|turn| turn == "t").unknown);
        assert!(registry.provenance_of_answer(&|_| false).unknown, "an answer nobody noted");
        registry.note_ask("new", "fresh", &[], false);
        for n in 0..CONVERSATIONS_KEPT {
            registry.note_ask(&format!("c{n}"), &format!("t{n}"), &[], false);
        }
        assert!(registry.note_ask("new", "much-later", &[], true).unknown, "pushed out by count, so unknown");

        let mut meta = serde_json::json!({});
        annotate_meta(
            &mut meta,
            &Inherited { kept_here: true, ..Inherited::default() },
        );
        assert_eq!(meta[META_KEPT_HERE], serde_json::json!(true));
        assert_eq!(meta[META_DERIVED_FROM], serde_json::json!([]));
    }

    #[test]
    fn an_answer_is_tied_to_the_newest_turn_whose_answer_it_is() {
        let registry = Registry::default();
        registry.note_turn("t1", &Provenance::from_clips(&["c1".to_owned()]));
        registry.note_turn("t2", &Provenance::from_clips(&["c2".to_owned()]));
        assert_eq!(registry.provenance_of_answer(&|turn| turn == "t1").sources, vec!["c1".to_owned()]);
        assert_eq!(registry.provenance_of_answer(&|_| true).sources, vec!["c2".to_owned()]);
        for n in 0..(TURNS_KEPT + 4) {
            registry.note_turn(&format!("x{n}"), &Provenance::from_clips(&["c".to_owned()]));
        }
        assert!(registry.provenance_of_answer(&|turn| turn == "t1").unknown, "bounded by count, and then unknown");
    }
}
