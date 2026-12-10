//! What Dibs says about privacy, from the tables that decide it.
//!
//! [`network`] is every network call Dibs makes, held to the source by `tests/network_calls.rs`.
//! [`facts`] gathers it with the password managers capture refuses (`capture::secrecy`), the routes
//! it cannot tell are a password (`capture::reach`) and what sync keeps on this Mac
//! ([`NEVER_LEAVES`]). Settings › Privacy shows them (`privacy_facts`, [`commands`]) and
//! `docs/privacy.md` is rendered from them ([`page`]), so neither can say what the code does not
//! do.

pub mod commands;
pub mod network;
pub mod page;

use serde::Serialize;
use ts_rs::TS;

/// Everything Settings › Privacy states, as data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct PrivacyFacts {
    /// The password managers capture refuses while the switch is on, by name, in table order.
    pub password_managers: Vec<PasswordManagerView>,
    /// The routes on which a copied password is still recorded: `capture::reach`'s `Captured` rows.
    pub cannot_tell: Vec<RouteView>,
    /// What sync keeps on this Mac, one sentence each ([`NEVER_LEAVES`]).
    pub never_leaves: Vec<String>,
    /// Every network call ([`network::NETWORK_CALLS`]).
    pub network: Vec<NetworkCallView>,
}

/// A password manager, as the pane names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct PasswordManagerView {
    pub name: String,
    pub bundle_id: String,
}

/// A route a password still reaches the history by, and the pane's sentence for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct RouteView {
    pub id: String,
    pub says: String,
}

/// One network call, as the pane draws it. The state of a `setting` switch is read in the webview
/// from the settings it already holds, so a change shows while the pane is open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../packages/api/src/generated/")]
pub struct NetworkCallView {
    pub id: String,
    pub what: String,
    #[ts(type = "\"socket\" | \"throughMacOS\" | \"onThisMac\"")]
    pub connection: String,
    pub hosts: Vec<String>,
    pub sends: String,
    pub when: String,
    #[ts(type = "\"setting\" | \"askProvider\" | \"youRunIt\" | \"none\"")]
    pub switch: String,
    /// The setting, for a `setting` switch.
    pub setting: Option<String>,
    /// Its shipped default, for a `setting` switch.
    pub on_by_default: Option<bool>,
}

/// What sync keeps on this Mac: one sentence per reason `sync::local::tally` counts a clip kept
/// here by (its tally name first), then what never syncs at all. The free sentences are the site's
/// "What never syncs" list, checked against `sync::local::NEVER_SYNCED` and `sync::derived`.
pub const NEVER_LEAVES: &[(Option<&str>, &str)] = &[
    (
        Some("hidden"),
        "A clip you hide before it syncs. Hidden after it synced, it shows only its name on your other Macs from then on.",
    ),
    (
        Some("concealed"),
        "A copy an app marks as concealed or transient, or with Apple's com.apple.is-sensitive marker: Dibs does not record it at all.",
    ),
    (
        Some("password manager"),
        "A copy from a password manager, recorded because Never capture from password managers is off.",
    ),
    (
        Some("marked concealed"),
        "A copy its app marked private, such as one from a private browsing window, kept because the app is in \
         Capture concealed content from these apps anyway.",
    ),
    (Some("excluded app"), "Clips from the apps in Never sync clips from these apps."),
    (Some("file reference"), "A file you copied in Finder: it names a file on this Mac. Its path, copied as text, syncs."),
    (
        Some("made from a clip kept here"),
        "Anything made from one of these, such as a summary or a rewrite. None of them can become a note, a sticky or a \
         snippet either, because those sync.",
    ),
    (None, "The page a clip was copied from, and the words read from an image."),
    (
        None,
        "Your Ask conversations and API keys, your command history in commands.db, places.db, semantic.db, the vault \
         index, and where your stickies sit on screen.",
    ),
    (
        None,
        "These settings: hotkeys, Ask and AI, the shell, Calendar and Reminders, Shortcuts, folders and paths, launch at \
         login, the capture pause, and sync's own settings.",
    ),
];

/// The facts, from the tables.
pub fn facts() -> PrivacyFacts {
    use crate::capture::reach::{Reach, NO_MARKER_REACHES};
    use network::{Connection, Switch};
    let mut password_managers: Vec<PasswordManagerView> = Vec::new();
    for manager in crate::capture::secrecy::PASSWORD_MANAGERS {
        if !password_managers.iter().any(|m| m.name == manager.name) {
            password_managers.push(PasswordManagerView { name: manager.name.into(), bundle_id: manager.bundle_id.into() });
        }
    }
    let network = network::NETWORK_CALLS
        .iter()
        .map(|call| {
            let (switch, setting, on_by_default) = match call.switch {
                Switch::Setting { key, on_by_default } => ("setting", Some(key.to_owned()), Some(on_by_default)),
                Switch::AskProvider => ("askProvider", None, None),
                Switch::YouRunIt => ("youRunIt", None, None),
                Switch::None => ("none", None, None),
            };
            NetworkCallView {
                id: call.id.into(),
                what: call.what.into(),
                connection: match call.connection {
                    Connection::Socket => "socket",
                    Connection::ThroughMacOS => "throughMacOS",
                    Connection::OnThisMac => "onThisMac",
                }
                .into(),
                hosts: call.hosts.iter().map(|h| (*h).to_owned()).collect(),
                sends: call.sends.into(),
                when: call.when.into(),
                switch: switch.into(),
                setting,
                on_by_default,
            }
        })
        .collect();
    PrivacyFacts {
        password_managers,
        cannot_tell: NO_MARKER_REACHES
            .iter()
            .filter(|r| r.reach == Reach::Captured)
            .map(|r| RouteView { id: r.id.into(), says: r.says.into() })
            .collect(),
        never_leaves: NEVER_LEAVES.iter().map(|(_, sentence)| (*sentence).to_owned()).collect(),
        network,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::reach::{Reach, NO_MARKER_REACHES};
    use crate::capture::secrecy::Uncertain;
    use crate::sync::local::{tally, Refusal};

    /// DIBS-M84 criterion 2, the Rust half: the pane lists exactly the routes the privacy suite
    /// measures as captured, in their order — a seventh captured row is on screen the moment it is
    /// in the table, and a refused one never is.
    #[test]
    fn the_facts_name_every_captured_route_and_nothing_else() {
        let captured: Vec<&str> = NO_MARKER_REACHES.iter().filter(|r| r.reach == Reach::Captured).map(|r| r.id).collect();
        let listed: Vec<String> = facts().cannot_tell.into_iter().map(|r| r.id).collect();
        assert_eq!(listed, captured);
        assert_eq!(listed.len(), 4, "the four routes DIBS-M84 names");
        for route in facts().cannot_tell {
            assert!(route.says.ends_with('.'), "{}: no sentence", route.id);
        }
        let managers: Vec<String> = facts().password_managers.into_iter().map(|m| m.name).collect();
        assert_eq!(managers.first().map(String::as_str), Some("Passwords"));
        assert_eq!(managers.len(), crate::capture::secrecy::PASSWORD_MANAGERS.len());
    }

    #[test]
    fn the_facts_name_apples_sensitive_marker_where_capture_refuses_it() {
        // The capture gate rejects this UTI before bytes are read. If its exact name is absent
        // here, the generated privacy page and Settings both understate the same refusal.
        let marker = "com.apple.is-sensitive";
        let privacy = facts();
        let named: Vec<&str> = privacy
            .never_leaves
            .iter()
            .filter_map(|sentence| sentence.contains(marker).then_some(sentence.as_str()))
            .collect();
        assert_eq!(named.len(), 1, "the privacy facts must name {marker} exactly once: {named:?}");
        assert!(named[0].contains("does not record it at all"), "{}", named[0]);
    }

    /// Decision 12: model look-ups may send Dibs history and notes, but an Obsidian note leaves
    /// only after the user chose that note explicitly.
    #[test]
    fn asks_row_distinguishes_look_ups_from_explicit_vault_notes() {
        let ask = network::NETWORK_CALLS.iter().find(|c| c.id == "ask.hosted").expect("Ask's row");
        assert!(ask.sends.contains("look-ups find in your Dibs history and notes"), "{}", ask.sends);
        assert!(ask.sends.contains("Obsidian note only after you explicitly attach or choose that note"), "{}", ask.sends);
        assert!(ask.sends.contains("sent only with that question"), "{}", ask.sends);
        // Fix round 2: nor anything made from such a clip (`derivedFromUncertain`, `derivedFromApps`).
        assert!(ask.sends.contains("Once a hide commits"), "{}", ask.sends);
        assert!(ask.sends.contains("cannot recall"), "{}", ask.sends);
    }

    /// REL2 finding 1. With Ask on, the Ask tab lists the models at launch, and the list asks every
    /// provider with a saved key, chosen or not, and the OpenAI-compatible base URL with or without
    /// one (`ai::service`'s `listing_the_models_asks_every_provider_with_a_key_whichever_is_chosen`,
    /// and Bedrock's `a_bedrock_key_is_listed_whether_or_not_bedrock_is_chosen`). Only a question
    /// waits for the provider to be chosen. So the row says which is which, and the switch shown
    /// beside it says Ask, not "that provider chosen".
    #[test]
    fn asks_row_says_which_providers_are_asked_for_their_models() {
        let ask = network::NETWORK_CALLS.iter().find(|c| c.id == "ask.hosted").expect("Ask's row");
        for says in [
            "every provider you saved a key for",
            "Amazon Bedrock with your AWS profile once you choose it",
            "the OpenAI-compatible base URL in Settings › Ask",
            "Your questions go only to the provider you chose",
        ] {
            assert!(ask.when.contains(says), "{says:?} is not in {:?}", ask.when);
        }
        assert!(!ask.when.contains("that provider chosen"), "{}", ask.when);
        // The OpenAI-compatible base URL is sent the key saved for it when there is one, and none otherwise.
        assert!(ask.sends.contains("To list its models, a request with the key you saved for it, if any, or your AWS profile"), "{}", ask.sends);
        assert!(ask.sends.contains("and nothing you copied"), "{}", ask.sends);
        let page = page::render("network").expect("the network block");
        assert!(!page.contains("with that provider chosen"), "the switch line still says a provider must be chosen");
    }

    #[test]
    fn every_network_call_is_on_the_wire_once() {
        let ids: Vec<String> = facts().network.into_iter().map(|c| c.id).collect();
        let table: Vec<&str> = network::NETWORK_CALLS.iter().map(|c| c.id).collect();
        assert_eq!(ids, table);
        let mut unique = ids.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), ids.len(), "an id twice: {ids:?}");
        let updates = facts().network.into_iter().find(|c| c.id == "updates").expect("the update check");
        assert_eq!((updates.connection.as_str(), updates.switch.as_str()), ("socket", "setting"));
        assert_eq!(updates.setting.as_deref(), Some("updates.checkAutomatically"));
        assert_eq!(updates.on_by_default, Some(true));
    }

    /// Whether a refusal is of a clip — and so a reason Settings › Sync says a clip stayed here.
    /// Exhaustive on purpose: a new reason is a compile error here until it is decided.
    fn keeps_a_clip_here(refusal: &Refusal) -> bool {
        match refusal {
            Refusal::Hidden
            | Refusal::ConcealedType(_)
            | Refusal::ExcludedApp(_)
            | Refusal::FileReference
            | Refusal::DerivedFromKeptHere
            | Refusal::UncertainSecret(_) => true,
            Refusal::NotASyncedSetting(_) | Refusal::NeverSyncedSetting(_) | Refusal::NothingToTell => false,
        }
    }

    #[test]
    fn never_leaves_explains_every_reason_sync_keeps_a_clip_here() {
        let every = [
            Refusal::Hidden,
            Refusal::ConcealedType("org.nspasteboard.ConcealedType".into()),
            Refusal::ExcludedApp("com.work.app".into()),
            Refusal::FileReference,
            Refusal::DerivedFromKeptHere,
            Refusal::UncertainSecret(Uncertain::PasswordManager { bundle_id: "com.apple.Passwords".into() }),
            Refusal::UncertainSecret(Uncertain::MarkedConcealed),
            Refusal::NotASyncedSetting("x".into()),
            Refusal::NeverSyncedSetting("x".into()),
            Refusal::NothingToTell,
        ];
        let mut named = Vec::new();
        for refusal in every.iter().filter(|r| keeps_a_clip_here(r)) {
            let name = *tally(std::slice::from_ref(refusal)).keys().next().expect("a tally name");
            assert!(
                NEVER_LEAVES.iter().any(|(reason, sentence)| *reason == Some(name) && sentence.ends_with('.')),
                "nothing in NEVER_LEAVES explains {name:?}, which Settings › Sync counts"
            );
            named.push(name);
        }
        for (reason, _) in NEVER_LEAVES {
            if let Some(reason) = reason {
                assert!(named.contains(reason), "{reason:?} is no reason sync keeps a clip here");
            }
        }
        assert_eq!(facts().never_leaves.len(), NEVER_LEAVES.len());
    }

    /// `src/fixtures/privacy-facts.json`, for the browser harness and the webview's tests — the
    /// `export_settings_schema_fixture` pattern, compared by the contracts gate.
    #[test]
    fn export_privacy_facts_fixture() {
        let json = serde_json::to_string_pretty(&facts()).expect("the facts serialise");
        let path = std::path::Path::new("../src/fixtures/privacy-facts.json");
        std::fs::write(path, json + "\n").expect("write the privacy facts fixture");
    }
}
