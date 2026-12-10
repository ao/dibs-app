//! **Every network call Dibs makes**, as one table: what it is, where it goes, what it sends, when,
//! and the switch that controls it.
//!
//! Settings › Privacy's *What leaves this Mac* renders this table (`privacy::facts`), so does
//! `docs/privacy.md` (`privacy::page`), and the README and the site link to or port that page — one
//! list, so no copy of it can say what the code does not do. `tests/network_calls.rs` holds it to
//! the source: every place Dibs's own code opens a connection is named by a row's `opened_from`,
//! and every address written in the code is a row's host or a [`NOT_DESTINATIONS`] entry. Anything
//! else the census finds is a missing row, never a new allowance.
//!
//! Each `sends` and `when` sentence was checked against the code it describes: the update request
//! (`updates/mod.rs`, `docs/distribution.md` "What is sent"), the live answers' cadence
//! (`answers/live.rs`, `answers/rates.rs`, `answers/weather.rs`), and what Ask adds to a question
//! (`ai/system_prompt.rs`, `ai/selection.rs`). A sentence must not claim a detail the code does
//! not show.

/// Who opens the connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connection {
    /// Dibs's own process opens a socket to the hosts listed.
    Socket,
    /// Something macOS runs on Dibs's behalf — a sync folder's service, your browser, a command
    /// you ran — and not a connection of Dibs's own.
    ThroughMacOS,
    /// Nothing leaves this Mac.
    OnThisMac,
}

/// What turns a call on or off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switch {
    /// A setting, with its shipped default (held to the schema by `tests/network_calls.rs`).
    Setting { key: &'static str, on_by_default: bool },
    /// Ask is on (Settings › Ask). Which providers a row reaches, and when, is its `when`: a question
    /// goes only to the provider chosen, while the model list asks every provider set up.
    AskProvider,
    /// Only when the user runs or opens it.
    YouRunIt,
    /// No switch: it is how Dibs works, and it sends nothing anywhere.
    None,
}

/// One network call.
#[derive(Debug, Clone, Copy)]
pub struct NetworkCall {
    /// Stable, for the pane and the page.
    pub id: &'static str,
    /// What it is, as the user knows it.
    pub what: &'static str,
    pub connection: Connection,
    /// Where it goes. `<region>` marks a part the user's own setting fills in. Empty for a call
    /// that is not Dibs's own connection.
    pub hosts: &'static [&'static str],
    /// What it sends, and what it never sends.
    pub sends: &'static str,
    /// When it happens.
    pub when: &'static str,
    pub switch: Switch,
    /// The files under `src-tauri/src` that open it (`Socket` rows only).
    pub opened_from: &'static [&'static str],
}

/// The OpenAI-compatible provider's shipped endpoint (`ai.compatibleBaseUrl`'s default) is a model
/// on this Mac; any address the user sets is theirs.
const ASK_HOSTS: &[&str] = &[
    "api.anthropic.com",
    "api.openai.com",
    "generativelanguage.googleapis.com",
    "bedrock-runtime.<region>.amazonaws.com",
    "bedrock.<region>.amazonaws.com",
    "localhost",
];

/// Every network call, Dibs's own connections first.
pub const NETWORK_CALLS: &[NetworkCall] = &[
    NetworkCall {
        id: "updates",
        what: "Update checks",
        connection: Connection::Socket,
        hosts: &["github.com", "release-assets.githubusercontent.com", "objects.githubusercontent.com"],
        sends: "One request for the update file, with the updater's own name and version and nothing about you, \
                this Mac or your clipboard. If GitHub's answer is not the update file, the same request once more, \
                to learn why. An update is downloaded only when you press Restart to update, and its signature is \
                checked before it is installed.",
        when: "About 30 seconds after Dibs starts, then once a day, if the switch is on. Check for updates, in \
               About, asks whenever you press it.",
        switch: Switch::Setting { key: "updates.checkAutomatically", on_by_default: true },
        opened_from: &["updates/macos.rs", "updates/mod.rs"],
    },
    NetworkCall {
        id: "answers.rates",
        what: "Live answers: exchange rates",
        connection: Connection::Socket,
        hosts: &["api.frankfurter.dev"],
        sends: "One request for the day's whole exchange-rate table, the same for everyone. Never what you typed: \
                every conversion is worked out on your Mac.",
        when: "At most once a day, when you ask a currency question with live answers on.",
        switch: Switch::Setting { key: "answers.live", on_by_default: false },
        opened_from: &["answers/live.rs", "answers/rates.rs"],
    },
    NetworkCall {
        id: "answers.weather",
        what: "Live answers: weather",
        connection: Connection::Socket,
        hosts: &["api.open-meteo.com"],
        sends: "The coordinates of the city you asked about, rounded to about a kilometre. Never what you typed: \
                city names come from a list built into Dibs, so no place is looked up online.",
        when: "When you ask about a city's weather with live answers on, at most every 15 minutes per city.",
        switch: Switch::Setting { key: "answers.live", on_by_default: false },
        opened_from: &["answers/live.rs", "answers/weather.rs"],
    },
    NetworkCall {
        id: "ask.hosted",
        what: "Ask, with a provider on the internet",
        connection: Connection::Socket,
        hosts: ASK_HOSTS,
        sends: "Your question, the earlier messages in that conversation, anything you attached or asked it to work \
                on, what its look-ups find in your Dibs history and notes, and an Obsidian note only after you \
                explicitly attach or choose that note; a vault note is sent only with that question and is not read \
                or sent again for a follow-up, today's date and time, your time zone and locale, and your \
                About me text if you wrote one, with your own key or AWS profile. A clip currently hidden, from a \
                password manager, or marked private by its app is refused. Once a hide commits, new requests never \
                send that clip and a request already using it is \
                cancelled as soon as Dibs can stop it. Earlier answers in the conversation may still be sent as \
                conversation text; hiding cannot recall text already pasted or bytes a provider already received. To \
                list its models, a request with the key you saved for it, if any, or your AWS profile, and nothing you \
                copied. What the provider does with it is governed by its own terms.",
        // Listing the models is not choosing a provider: `AiService::catalog` asks every provider that
        // could answer, and the Ask tab, made at launch, lists them then (`providerCatalogue.ts`,
        // `AskSurface.tsx`). Held to the code by `privacy`'s and `ai::service`'s tests (REL2 finding 1).
        when: "With Ask on, Dibs lists the models you can choose when it starts, and again to refresh that list \
               while you use Ask or Settings › Ask. For that list it asks every provider you saved a key for, \
               Amazon Bedrock with your AWS profile once you choose it, and the OpenAI-compatible base URL in \
               Settings › Ask, which as shipped points at a model server on this Mac. Your questions go only to the \
               provider you chose: when you ask something or use a verb a model answers.",
        switch: Switch::AskProvider,
        opened_from: &[
            "ai/service.rs",
            "ai/anthropic.rs",
            "ai/openai.rs",
            "ai/gemini.rs",
            "ai/bedrock.rs",
            "ai/compatible.rs",
        ],
    },
    NetworkCall {
        id: "ask.aws-sign-in",
        what: "Ask with Amazon Bedrock: signing in",
        connection: Connection::Socket,
        hosts: &["portal.sso.<region>.amazonaws.com", "oidc.<region>.amazonaws.com", "sts.<region>.amazonaws.com"],
        sends: "What signing in the way the AWS command line does needs, for the profile you named: AWS's own \
                sign-in requests, recorded by AWS like any other. A credential_process your profile names runs \
                on your Mac and connects where it was written to.",
        when: "Only with Bedrock the provider you chose, when Ask needs fresh credentials.",
        switch: Switch::AskProvider,
        opened_from: &["ai/aws.rs"],
    },
    NetworkCall {
        id: "sync",
        what: "Sync",
        connection: Connection::ThroughMacOS,
        hosts: &[],
        sends: "Your history, notes, boards, snippets and the settings that sync, encrypted on your Mac first, as \
                files in the sync folder you chose. The service behind that folder copies them to your other \
                Macs; Dibs connects to no server for sync.",
        when: "Only once another of your Macs has joined, or you keep an encrypted copy in the folder.",
        switch: Switch::Setting { key: "sync.enabled", on_by_default: true },
        opened_from: &[],
    },
    NetworkCall {
        id: "cloud-files",
        what: "Files in a cloud folder",
        connection: Connection::ThroughMacOS,
        hosts: &[],
        sends: "Listing a cloud folder can make its provider fetch the list, and a file whose contents are only in \
                the cloud is downloaded by that provider, not by Dibs.",
        when: "Only when you go into such a folder, and a download only after you say yes.",
        switch: Switch::YouRunIt,
        opened_from: &[],
    },
    NetworkCall {
        id: "links",
        what: "Links you open",
        connection: Connection::ThroughMacOS,
        hosts: &[],
        sends: "Whatever the page asks for: your browser opens it, not Dibs.",
        when: "When you open a link from a clip, a note or an answer.",
        switch: Switch::YouRunIt,
        opened_from: &[],
    },
    NetworkCall {
        id: "commands",
        what: "Shell commands and shortcuts you run",
        connection: Connection::ThroughMacOS,
        hosts: &[],
        sends: "Whatever the command or shortcut does: it can reach the internet as it could from Terminal or the \
                Shortcuts app.",
        when: "Only when you run one.",
        switch: Switch::YouRunIt,
        opened_from: &[],
    },
    NetworkCall {
        id: "ask.on-device",
        what: "Ask, with Apple's on-device model",
        connection: Connection::OnThisMac,
        hosts: &[],
        sends: "Nothing leaves your Mac: the model runs on it, and Dibs uses only the on-device model, never \
                Apple's server-based one.",
        when: "With Ask on and Apple's on-device model the provider.",
        switch: Switch::AskProvider,
        opened_from: &[],
    },
    NetworkCall {
        id: "translate",
        what: "Translation",
        connection: Connection::OnThisMac,
        hosts: &[],
        sends: "Nothing: Apple's Translation framework translates on your Mac, for the languages you downloaded. \
                Only when your Mac cannot translate a pair at all, and Ask is on, does it ask your Ask provider.",
        when: "When you translate a clip, a note or the selection.",
        switch: Switch::None,
        opened_from: &[],
    },
    NetworkCall {
        id: "window",
        what: "Dibs's window",
        connection: Connection::OnThisMac,
        hosts: &[],
        sends: "Nothing: the window loads nothing from the internet, only what is in the app.",
        when: "Whenever Dibs is open.",
        switch: Switch::None,
        opened_from: &[],
    },
    NetworkCall {
        id: "other-copy",
        what: "A second copy of Dibs",
        connection: Connection::OnThisMac,
        hosts: &[],
        sends: "A socket in /tmp lets a second copy of Dibs hand over to the one already running. It never \
                leaves your Mac.",
        when: "When Dibs is opened while it is already running.",
        switch: Switch::None,
        opened_from: &[],
    },
];

/// Addresses that are in the code and never contacted, each with why it is there.
pub const NOT_DESTINATIONS: &[(&str, &str)] = &[
    ("example.com", "calc's list of things that are not sums (actions/calc.rs): a URL is not arithmetic"),
    ("hooks.slack.com", "a Slack webhook's shape, to take a secret out of a command's output (shell/secrets.rs)"),
];

/// The hosts of every `http://` and `https://` address in `source`'s code lines — not its comment
/// lines, and not a bare scheme. A `{part}` of a `format!` becomes `<part>`, and a host written as
/// a pattern (`hooks\.slack\.com`) is still that host. In order, each once.
pub fn hosts_in(source: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in source.lines() {
        let t = line.trim_start();
        if t.starts_with("//") || t.starts_with("/*") || t.starts_with('*') {
            continue;
        }
        for scheme in ["https://", "http://"] {
            let mut rest = line;
            while let Some(at) = rest.find(scheme) {
                // `https://` contains no `http://`, so the two passes never see one address twice.
                let after = &rest[at + scheme.len()..];
                let host = host_at(after);
                if !host.is_empty() && !out.contains(&host) {
                    out.push(host);
                }
                rest = after;
            }
        }
    }
    out
}

/// The host at the start of `s`: letters, digits, `.` and `-`, an escaped `\.`, and `{part}`.
fn host_at(s: &str) -> String {
    let mut host = String::new();
    let mut chars = s.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
            host.push(c);
            chars.next();
        } else if c == '\\' {
            chars.next();
            if chars.peek() == Some(&'.') {
                host.push('.');
                chars.next();
            } else {
                break;
            }
        } else if c == '{' {
            chars.next();
            let part: String = chars.by_ref().take_while(|&c| c != '}').collect();
            host.push('<');
            host.push_str(&part);
            host.push('>');
        } else {
            break;
        }
    }
    host.trim_end_matches('.').to_owned()
}
