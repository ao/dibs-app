//! The tools Dibs ships, and the slots the other `next` streams fill.
//!
//! | Tool | Policy | Backed by |
//! |---|---|---|
//! | `search_clips` | auto | [`ClipRetriever`] — FTS over the history, secrets dropped, with local dates and apps |
//! | `recent_clips` | auto | the same, newest first, no words |
//! | `search_notes` | auto | [`NoteRetriever`] |
//! | `semantic_search` | auto | `recall::ask::MeaningRetriever` ([`search_with`]) — clips and notes by meaning |
//! | `calculate` | auto | a [`Calculator`]: [`DibsCalc`] (`actions::calc`) here, replaced by the field's router (`answers::ask`) |
//! | `convert`, `time_in` | auto | the field's router (`answers::ask`) — offline; currency only with `answers.live` on |
//! | `create_note`, `append_note` | ask first | `store::notes` |
//! | `copy` | ask first | the clipboard, as Dibs's own write (`self_write`) |
//! | `open_app` | ask first | the launcher's catalogue — only an application it found |
//! | `append_to_obsidian` | ask first | `vault::ask::ObsidianWriter`, a [`VaultWriter`] |
//!
//! The other parts' tools are added by `ipc::commands::with_next_tools`, per question and only
//! while the part is running (a vault, `recall.semantic` on), so the model is never offered a
//! tool that cannot run.

use super::retrieval::{ClipRetriever, Hit, NoteRetriever, Query, Retriever};
use super::{one_line, CardItem, LocalTool, Policy, ToolOutput, ToolSpec, MAX_RESULTS};
use crate::ai::clock::{self, Clock};
use crate::links;
use crate::store::{notes, Store};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;

/// The longest note body or appended text a write tool accepts from the model. The approval
/// card shows all of it, scrolling, so a write the user approves is a write they could read.
const MAX_WRITE_CHARS: usize = 20_000;

/// The longest note title a write tool accepts — shown whole on the approval card.
const MAX_TITLE_CHARS: usize = 120;


fn string<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

fn required<'a>(input: &'a Value, key: &str) -> Result<&'a str, String> {
    string(input, key).ok_or_else(|| format!("'{key}' is required"))
}

fn quoted(text: &str, max: usize) -> String {
    format!("“{}”", one_line(text, max))
}

fn count(text: &str) -> String {
    let n = text.chars().count();
    if n == 1 { "1 character".to_owned() } else { format!("{n} characters") }
}

// ─── Search ──────────────────────────────────────────────────────────────────

/// What a search tool searches, for its spec and its cards.
#[derive(Debug, Clone, Copy)]
pub struct Searches {
    pub name: &'static str,
    pub description: &'static str,
    /// "clips", "notes", "vault notes" — what the card counts.
    pub noun: &'static str,
    /// The same, for one: "clip".
    pub one: &'static str,
    /// Whether `since`/`until`/`app` mean anything for this source.
    pub dated: bool,
    /// Whether `query` may be empty (list the most recent).
    pub listing: bool,
}

pub const SEARCH_CLIPS: Searches = Searches {
    name: "search_clips",
    description: "Search the user's clipboard history — text they copied — by words, optionally \
        within local dates and from one app. Returns each matching clip's id, when it was copied, \
        the app and its text. Use for questions about something the user copied. Hidden clips \
        are never included.",
    noun: "clips",
    one: "clip",
    dated: true,
    listing: false,
};

pub const RECENT_CLIPS: Searches = Searches {
    name: "recent_clips",
    description: "List what the user copied most recently, newest first, optionally within local \
        dates and from one app. Use for \"what did I just copy\" or a time with no words to \
        search for.",
    noun: "clips",
    one: "clip",
    dated: true,
    listing: true,
};

pub const SEARCH_NOTES: Searches = Searches {
    name: "search_notes",
    description: "Search the notes the user wrote in Dibs by words in their title or body. \
        Returns each note's id, title, when it was last edited and its text.",
    noun: "notes",
    one: "note",
    dated: false,
    listing: false,
};

pub const SEMANTIC_SEARCH: Searches = Searches {
    name: "semantic_search",
    description: "Find the user's clips and Dibs notes by meaning when the exact words are \
        unknown (\"that article about sleep\"). Slower and fuzzier than search_clips; use it \
        when a word search found nothing. Obsidian notes are read only when the user attaches one.",
    noun: "matches",
    one: "match",
    dated: true,
    listing: false,
};

/// A [`Retriever`] as a tool.
pub struct SearchTool {
    searches: Searches,
    retriever: Arc<dyn Retriever>,
    clock: Arc<dyn Clock>,
    /// The history, asked about every clip a hit cites before the hit goes anywhere.
    store: Arc<Store>,
}

/// Any retriever as a tool — the vault and recall streams' entry point.
///
/// Takes the store, and not as an option: every hit that cites a clip is checked against it
/// before it reaches the model ([`SearchTool::run`]), so a retriever another stream writes — a
/// by-meaning index over clips, their OCR text, their source URLs — cannot hand a hidden clip on.
pub fn search_with(
    searches: Searches,
    retriever: Arc<dyn Retriever>,
    clock: Arc<dyn Clock>,
    store: Arc<Store>,
) -> Arc<dyn LocalTool> {
    Arc::new(SearchTool { searches, retriever, clock, store })
}

impl SearchTool {
    fn query(&self, input: &Value) -> Query {
        let limit = input
            .get("limit")
            .and_then(Value::as_u64)
            .map_or(if self.searches.listing { 10 } else { 8 }, |n| usize::try_from(n).unwrap_or(MAX_RESULTS));
        Query {
            text: if self.searches.listing { String::new() } else { string(input, "query").unwrap_or_default().to_owned() },
            since: self.searches.dated.then(|| string(input, "since").map(str::to_owned)).flatten(),
            until: self.searches.dated.then(|| string(input, "until").map(str::to_owned)).flatten(),
            app: self.searches.dated.then(|| string(input, "app").map(str::to_owned)).flatten(),
            limit: limit.clamp(1, MAX_RESULTS),
        }
    }

    fn when(&self, at: Option<&str>) -> Option<clock::LocalTime> {
        at.and_then(clock::parse_utc).map(|epoch| self.clock.local(epoch))
    }

    fn row(&self, hit: &Hit) -> Value {
        let mut row = json!({
            "id": hit.cite,
            "title": hit.title,
            "text": hit.text,
        });
        if hit.truncated {
            row["truncated"] = json!(true);
        }
        if let Some(when) = self.when(hit.at.as_deref()) {
            row["when"] = json!(when.stamp());
        }
        if let Some(app) = &hit.app {
            row["app"] = json!(app);
        }
        if let Some(kind) = &hit.kind {
            row["kind"] = json!(kind);
        }
        row
    }

    fn item(&self, hit: &Hit) -> CardItem {
        let detail: Vec<String> = [self.when(hit.at.as_deref()).map(|w| w.short()), hit.app.clone()]
            .into_iter()
            .flatten()
            .collect();
        CardItem {
            cite: Some(hit.cite.clone()),
            label: one_line(&hit.title, 80),
            detail: (!detail.is_empty()).then(|| detail.join(" · ")),
        }
    }
}

#[async_trait]
impl LocalTool for SearchTool {
    fn spec(&self) -> ToolSpec {
        let mut properties = serde_json::Map::new();
        if !self.searches.listing {
            properties.insert(
                "query".into(),
                json!({"type": "string", "description": "Words to look for. Short and specific: a name, a number, a distinctive word."}),
            );
        }
        if self.searches.dated {
            properties.insert("since".into(), json!({"type": "string", "description": "The first local day to include, YYYY-MM-DD."}));
            properties.insert("until".into(), json!({"type": "string", "description": "The last local day to include, YYYY-MM-DD."}));
            properties.insert("app".into(), json!({"type": "string", "description": "Only what came from this app, e.g. Safari or Mail."}));
        }
        properties.insert(
            "limit".into(),
            json!({"type": "integer", "minimum": 1, "maximum": MAX_RESULTS, "description": "At most this many results."}),
        );
        let mut schema = json!({"type": "object", "properties": properties});
        if !self.searches.listing {
            schema["required"] = json!(["query"]);
        }
        ToolSpec {
            name: self.searches.name.into(),
            description: self.searches.description.into(),
            input_schema: schema,
            policy: Policy::Auto,
        }
    }

    fn describe(&self, input: &Value) -> String {
        let query = self.query(input);
        let mut out = if self.searches.listing || query.text.is_empty() {
            format!("Recent {}", self.searches.noun)
        } else {
            format!("Searched {} for {}", self.searches.noun, quoted(&query.text, 60))
        };
        match (&query.since, &query.until) {
            (Some(s), Some(u)) if s == u => out.push_str(&format!(" on {s}")),
            (Some(s), Some(u)) => out.push_str(&format!(" from {s} to {u}")),
            (Some(s), None) => out.push_str(&format!(" since {s}")),
            (None, Some(u)) => out.push_str(&format!(" until {u}")),
            (None, None) => {}
        }
        if let Some(app) = &query.app {
            out.push_str(&format!(" from {app}"));
        }
        out
    }

    async fn run(&self, input: &Value) -> Result<ToolOutput, String> {
        let query = self.query(input);
        if !self.searches.listing && query.text.trim().is_empty() {
            return Err("'query' is required; to list the most recent clips use recent_clips".into());
        }
        let found = self.retriever.retrieve(&query).await?;
        let hits = visible(&self.store, found).await?;
        let summary = match hits.len() {
            0 => format!("No {} found", self.searches.noun),
            1 => format!("1 {}", self.searches.one),
            n => format!("{n} {}", self.searches.noun),
        };
        let data = json!({
            "query": query.text,
            "count": hits.len(),
            "results": hits.iter().map(|h| self.row(h)).collect::<Vec<_>>(),
        });
        Ok(ToolOutput::new(data, summary)
            .with_items(hits.iter().map(|h| self.item(h)).collect()))
    }
}

/// `hits` without any that cite a clip the history hides — or no longer has.
///
/// The one gate every retriever's hits pass, whoever wrote the retriever (censused in
/// `tests/privacy.rs`): the clip retriever already drops hidden clips, but a by-meaning index,
/// an OCR index or a source-URL index belongs to another stream and is built from its own
/// copy, which can be older than the user's last "hide". A clip that is gone is dropped too:
/// an index entry outliving its clip is text the user deleted.
async fn visible(store: &Arc<Store>, hits: Vec<Hit>) -> Result<Vec<Hit>, String> {
    if !hits.iter().any(|hit| hit.cite.starts_with(links::CLIP)) {
        return Ok(hits);
    }
    let store = store.clone();
    tokio::task::spawn_blocking(move || {
        let mut kept = Vec::with_capacity(hits.len());
        for hit in hits {
            let Some(id) = hit.cite.strip_prefix(links::CLIP) else {
                kept.push(hit);
                continue;
            };
            let clip = crate::store::clips::get(&store, id).map_err(|e| format!("the history could not be read: {e}"))?;
            // Nor one whose secrecy is uncertain, whichever index found it (review I4).
            let clip = clip.filter(|clip| !crate::capture::secrecy::clip_is_uncertain(clip));
            if clip.is_some_and(|clip| !crate::store::clips::is_secret(&clip)) {
                kept.push(hit);
            }
        }
        Ok(kept)
    })
    .await
    .map_err(|e| format!("the search stopped: {e}"))?
}

// ─── Calculation ─────────────────────────────────────────────────────────────

/// An answer from a calculator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Calculation {
    /// What to say: `4`, `2.2046 lb`.
    pub value: String,
    /// The full-precision form, when it differs.
    pub exact: Option<String>,
    /// How it was read: `kg → lb`.
    pub explanation: String,
}

/// Something that answers a short expression: [`DibsCalc`] (arithmetic and units), or the
/// field's grammar router (`answers::ask::RouterCalculator` — currency, time zones, dates).
pub trait Calculator: Send + Sync {
    fn evaluate(&self, expression: &str) -> Result<Calculation, String>;
}

/// `actions::calc` — arithmetic, percentages, bases and units, offline and exact.
pub struct DibsCalc;

impl Calculator for DibsCalc {
    fn evaluate(&self, expression: &str) -> Result<Calculation, String> {
        let result = crate::actions::calc::evaluate(expression).ok_or_else(|| {
            "Dibs's calculator does not read that (it does arithmetic, %, bases and units; \
             not currency, dates or time zones). Work it out yourself and say it is your own \
             calculation."
                .to_owned()
        })?;
        Ok(Calculation {
            exact: (result.copy != result.display).then_some(result.copy),
            value: result.display,
            explanation: result.explanation,
        })
    }
}

/// The tools that reveal nothing beyond the question itself — worked out on the Mac, currency
/// only from the day's rate table — and so are offered whenever Ask AI is on, without
/// `ai.tools` (`ipc::commands::question_tools`). The system prompt reads it too: with only these,
/// the model is told it cannot see the user's history.
pub const OFFLINE_TOOLS: [&str; 3] = ["calculate", "convert", "time_in"];

/// What a calculator tool is called and told.
#[derive(Debug, Clone, Copy)]
pub struct Calculates {
    pub name: &'static str,
    pub description: &'static str,
    pub argument: &'static str,
    pub argument_description: &'static str,
}

pub const CALCULATE: Calculates = Calculates {
    name: "calculate",
    description: "Evaluate arithmetic, percentages, number bases, unit conversions and date \
        arithmetic exactly, offline: \"100/12\", \"100 divided by 12\", \"15% of 340\", \
        \"5 kg in lb\", \"70 F in C\", \"0xff in decimal\", \"days until christmas\". Use it rather \
        than doing arithmetic yourself.",
    argument: "expression",
    argument_description: "The expression, in plain notation.",
};

/// Currency and unit conversions, through the field's router (`answers::ask`).
pub const CONVERT: Calculates = Calculates {
    name: "convert",
    description: "Convert between units, and between currencies with the day's rates when the \
        user has turned on live answers: \"100 USD to AED\", \"3 miles in km\". If it says live \
        answers are off, tell the user and do not guess a rate.",
    argument: "query",
    argument_description: "What to convert, e.g. 100 USD to AED.",
};

/// Times across zones, and dates, through the field's router (`answers::ask`).
pub const TIME_IN: Calculates = Calculates {
    name: "time_in",
    description: "The time in a city or zone, a time converted between zones, or a date: \"time \
        in Tokyo\", \"3pm PST in Dubai\", \"friday in 3 weeks\".",
    argument: "query",
    argument_description: "The city, zone or conversion.",
};

pub struct CalculatorTool {
    calculates: Calculates,
    calculator: Arc<dyn Calculator>,
}

/// A calculator as a tool — `calculator_tool(CALCULATE, Arc::new(DibsCalc))`.
pub fn calculator_tool(calculates: Calculates, calculator: Arc<dyn Calculator>) -> Arc<dyn LocalTool> {
    Arc::new(CalculatorTool { calculates, calculator })
}

#[async_trait]
impl LocalTool for CalculatorTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.calculates.name.into(),
            description: self.calculates.description.into(),
            input_schema: json!({
                "type": "object",
                "properties": { self.calculates.argument: {"type": "string", "description": self.calculates.argument_description} },
                "required": [self.calculates.argument],
            }),
            policy: Policy::Auto,
        }
    }

    fn describe(&self, input: &Value) -> String {
        format!("Calculated {}", quoted(string(input, self.calculates.argument).unwrap_or_default(), 80))
    }

    async fn run(&self, input: &Value) -> Result<ToolOutput, String> {
        let expression = required(input, self.calculates.argument)?;
        let answer = self.calculator.evaluate(expression)?;
        let mut data = json!({"expression": expression, "value": answer.value, "how": answer.explanation});
        if let Some(exact) = &answer.exact {
            data["exact"] = json!(exact);
        }
        Ok(ToolOutput::new(data, format!("= {}", answer.value)))
    }
}

// ─── Notes ───────────────────────────────────────────────────────────────────

pub struct CreateNote {
    store: Arc<Store>,
    changed: Option<NoteWritten>,
}

pub struct AppendNote {
    store: Arc<Store>,
    changed: Option<NoteWritten>,
}

/// Told of a note a tool wrote: sync hears of it, and an open sticky reads it again
/// (`ipc::commands::ask_tools`; the re-check of st040 #12).
pub type NoteWritten = Arc<dyn Fn(&notes::Note) + Send + Sync>;

#[async_trait]
impl LocalTool for CreateNote {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "create_note".into(),
            description: "Create a new note in Dibs. Only when the user asked to save or note \
                something down; the user approves it first."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "title": {"type": "string", "description": "A short title, at most 120 characters."},
                    "body": {"type": "string", "description": "The note's text, in Markdown."},
                },
                "required": ["title", "body"],
            }),
            policy: Policy::AskFirst,
        }
    }

    fn check(&self, input: &Value) -> Option<String> {
        too_long("title", string(input, "title").unwrap_or_default(), MAX_TITLE_CHARS)
            .or_else(|| too_long("body", input.get("body").and_then(Value::as_str).unwrap_or_default(), MAX_WRITE_CHARS))
    }

    /// The whole title — the card is where the user reads it — and the body follows in the
    /// card's preview.
    fn describe(&self, input: &Value) -> String {
        let body = input.get("body").and_then(Value::as_str).unwrap_or_default();
        // As written: only a control character, which would break the line, becomes a space.
        let title: String = string(input, "title")
            .unwrap_or("Untitled")
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        format!("Create a Dibs note “{title}” ({})", count(body))
    }

    async fn run(&self, input: &Value) -> Result<ToolOutput, String> {
        if let Some(why) = self.check(input) {
            return Err(why);
        }
        let title = string(input, "title").unwrap_or("Untitled").to_owned();
        let body = input.get("body").and_then(Value::as_str).unwrap_or_default().to_owned();
        let store = self.store.clone();
        let note = tokio::task::spawn_blocking(move || -> Result<notes::Note, String> {
            let fresh = notes::create(&store).map_err(|e| e.to_string())?;
            notes::update(&store, &fresh.id, &title, &body)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "the note vanished as it was written".to_owned())
        })
        .await
        .map_err(|e| e.to_string())??;
        if let Some(changed) = &self.changed {
            changed(&note);
        }
        let cite = links::note(&note.id);
        Ok(ToolOutput::new(json!({"created": cite, "title": note.title}), format!("Created {}", quoted(&note.title, 60)))
            .with_items(vec![CardItem { cite: Some(cite), label: note.title, detail: None }]))
    }
}

/// The note `input` names, read now — for the approval's sentence and for the write.
fn named_note(store: &Store, input: &Value) -> Result<notes::Note, String> {
    let id = required(input, "note_id")?;
    let id = id.strip_prefix(links::NOTE).unwrap_or(id);
    notes::get(store, id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("there is no Dibs note with id {id}; find it with search_notes"))
}

#[async_trait]
impl LocalTool for AppendNote {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "append_note".into(),
            description: "Append text to the end of an existing Dibs note, by the id \
                search_notes returned. Only when the user asked; the user approves it first."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "note_id": {"type": "string", "description": "The note's id, as search_notes gave it."},
                    "text": {"type": "string", "description": "What to append, in Markdown."},
                },
                "required": ["note_id", "text"],
            }),
            policy: Policy::AskFirst,
        }
    }

    fn check(&self, input: &Value) -> Option<String> {
        too_long("text", input.get("text").and_then(Value::as_str).unwrap_or_default(), MAX_WRITE_CHARS)
            .or_else(|| named_note(&self.store, input).err())
    }

    fn describe(&self, input: &Value) -> String {
        let text = string(input, "text").unwrap_or_default();
        match named_note(&self.store, input) {
            Ok(note) => format!(
                "Append {} to the Dibs note {}",
                count(text),
                quoted(if note.title.is_empty() { &note.body } else { &note.title }, MAX_TITLE_CHARS)
            ),
            Err(why) => format!("Append {} to a note: {why}", count(text)),
        }
    }

    async fn run(&self, input: &Value) -> Result<ToolOutput, String> {
        if let Some(why) = self.check(input) {
            return Err(why);
        }
        let text = required(input, "text")?.to_owned();
        let store = self.store.clone();
        let input = input.clone();
        let note = tokio::task::spawn_blocking(move || -> Result<notes::Note, String> {
            let note = named_note(&store, &input)?;
            // One statement: the join and the write together, over the body as it is then.
            notes::append(&store, &note.id, &text)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "the note was deleted as it was written".to_owned())
        })
        .await
        .map_err(|e| e.to_string())??;
        if let Some(changed) = &self.changed {
            changed(&note);
        }
        let cite = links::note(&note.id);
        Ok(ToolOutput::new(json!({"appended_to": cite}), format!("Appended to {}", quoted(&note.title, 60)))
            .with_items(vec![CardItem { cite: Some(cite), label: note.title, detail: None }]))
    }
}

// ─── The clipboard ───────────────────────────────────────────────────────────

pub struct Copy {
    store: Arc<Store>,
    clipboard: Arc<dyn crate::platform::Clipboard>,
    provenance: Arc<dyn Fn() -> crate::self_write::WriteProvenance + Send + Sync>,
}

#[async_trait]
impl LocalTool for Copy {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "copy".into(),
            description: "Put text on the user's clipboard, ready to paste. Only when the user \
                asked you to copy something; the user approves it first."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {"text": {"type": "string", "description": "Exactly the text to copy."}},
                "required": ["text"],
            }),
            policy: Policy::AskFirst,
        }
    }

    fn check(&self, input: &Value) -> Option<String> {
        let text = input.get("text").and_then(Value::as_str).unwrap_or_default();
        if text.is_empty() {
            return Some("'text' is required".into());
        }
        too_long("text", text, MAX_WRITE_CHARS)
    }

    fn describe(&self, input: &Value) -> String {
        let text = input.get("text").and_then(Value::as_str).unwrap_or_default();
        format!("Copy {} to the clipboard", count(text))
    }

    async fn run(&self, input: &Value) -> Result<ToolOutput, String> {
        if let Some(why) = self.check(input) {
            return Err(why);
        }
        let text = input.get("text").and_then(Value::as_str).unwrap_or_default();
        crate::self_write::write(
            &self.store,
            self.clipboard.as_ref(),
            &[(crate::capture::classify::UTI_TEXT.to_owned(), text.as_bytes().to_vec())],
            (self.provenance)(),
        )
        .map_err(|e| format!("the clipboard refused the text: {e}"))?;
        Ok(ToolOutput::new(json!({"copied_characters": text.chars().count()}), format!("Copied {}", count(text))))
    }
}

// ─── Applications ────────────────────────────────────────────────────────────

pub struct OpenApp {
    catalog: Arc<crate::actions::apps::AppCatalog>,
    launcher: Arc<dyn crate::actions::apps::AppLauncher>,
}

impl OpenApp {
    /// The application the catalogue found by this name — never a path the model wrote.
    fn find(&self, name: &str) -> Option<crate::actions::AppNoun> {
        let by_slug = format!("app.{}", crate::actions::apps::slug(name));
        self.catalog.noun(&by_slug).or_else(|| {
            let wanted = name.trim().trim_end_matches(".app").to_lowercase();
            self.catalog
                .browse()
                .iter()
                .find(|action| action.title().to_lowercase() == wanted)
                .and_then(|action| self.catalog.noun(action.id()))
        })
    }
}

#[async_trait]
impl LocalTool for OpenApp {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "open_app".into(),
            description: "Open an application installed on the user's Mac, by its name as Finder \
                shows it. Only when the user asked; the user approves it first."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {"name": {"type": "string", "description": "The application's name, e.g. Safari."}},
                "required": ["name"],
            }),
            policy: Policy::AskFirst,
        }
    }

    fn check(&self, input: &Value) -> Option<String> {
        let name = string(input, "name").unwrap_or_default();
        self.find(name)
            .is_none()
            .then(|| format!("no installed application is called {}; nothing was asked of the user", quoted(name, 40)))
    }

    fn describe(&self, input: &Value) -> String {
        let name = string(input, "name").unwrap_or_default();
        match self.find(name) {
            Some(app) => format!("Open {}", app.name),
            None => format!("Open {} (no installed application has that name)", quoted(name, 40)),
        }
    }

    async fn run(&self, input: &Value) -> Result<ToolOutput, String> {
        let name = required(input, "name")?;
        let app = self
            .find(name)
            .ok_or_else(|| format!("no installed application is called {}", quoted(name, 40)))?;
        self.launcher.launch(&app.path)?;
        Ok(ToolOutput::new(json!({"opened": app.name}), format!("Opened {}", app.name)))
    }
}

// ─── Obsidian ────────────────────────────────────────────────────────────────

/// Appending to the user's vault: `vault::ask::ObsidianWriter`, over the vault's safe writers
/// (`O_APPEND` at the end of a note), registered as [`append_to_obsidian`].
pub trait VaultWriter: Send + Sync {
    /// Why this append could only fail — no vault, no note by that name — before anyone is
    /// asked to approve it ([`LocalTool::check`]). `None` by default.
    fn check_append(&self, _note: Option<&str>) -> Option<String> {
        None
    }
    /// The sentence for the approval card: "Append 54 characters to today's daily note
    /// (Daily/2026-10-27.md) in “Notes”".
    fn describe_append(&self, note: Option<&str>, text: &str) -> String;
    /// Do it; `Ok` is the `[[Note]]` it went to. Blocks — file I/O, and for today's note
    /// a Templater hand-off — so [`AppendToObsidian`] calls it off the async runtime.
    fn append(&self, note: Option<&str>, text: &str) -> Result<String, String>;
}

pub struct AppendToObsidian {
    writer: Arc<dyn VaultWriter>,
}

/// For the vault stream.
pub fn append_to_obsidian(writer: Arc<dyn VaultWriter>) -> Arc<dyn LocalTool> {
    Arc::new(AppendToObsidian { writer })
}

#[async_trait]
impl LocalTool for AppendToObsidian {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "append_to_obsidian".into(),
            description: "Append text to the end of a note in the user's Obsidian vault — today's daily note \
                when no note is named. Only when the user asked; the user approves it first."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "note": {"type": "string", "description": "The note's name or [[link]]; omit for today's daily note."},
                    "text": {"type": "string", "description": "What to append, in Markdown."},
                },
                "required": ["text"],
            }),
            policy: Policy::AskFirst,
        }
    }

    fn check(&self, input: &Value) -> Option<String> {
        too_long("text", input.get("text").and_then(Value::as_str).unwrap_or_default(), MAX_WRITE_CHARS)
            .or_else(|| self.writer.check_append(string(input, "note")))
    }

    fn describe(&self, input: &Value) -> String {
        self.writer.describe_append(string(input, "note"), string(input, "text").unwrap_or_default())
    }

    async fn run(&self, input: &Value) -> Result<ToolOutput, String> {
        if let Some(why) = self.check(input) {
            return Err(why);
        }
        let text = required(input, "text")?.to_owned();
        let note = string(input, "note").map(str::to_owned);
        let writer = self.writer.clone();
        let link = tokio::task::spawn_blocking(move || writer.append(note.as_deref(), &text))
            .await
            .map_err(|e| format!("the write stopped: {e}"))??;
        Ok(ToolOutput::new(json!({"appended_to": link}), format!("Appended to {link}"))
            .with_items(vec![CardItem { cite: Some(link.clone()), label: link, detail: None }]))
    }
}

/// The exact text a write will put somewhere, every character of it, for the approval card —
/// which scrolls. A write longer than [`MAX_WRITE_CHARS`] never reaches the card: its tool's
/// `check` refuses it first. `None` for a tool that writes no text.
pub fn write_preview(tool: &str, input: &Value) -> Option<String> {
    let key = match tool {
        "create_note" => "body",
        "append_note" | "copy" | "append_to_obsidian" => "text",
        _ => return None,
    };
    input.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// Why `text` is too long to write, if it is.
fn too_long(what: &str, text: &str, max: usize) -> Option<String> {
    let n = text.chars().count();
    (n > max).then(|| format!("the {what} is {n} characters; at most {max} can be written, so shorten it"))
}

// ─── The standard set ────────────────────────────────────────────────────────

/// What Dibs's own tools need.
pub struct Parts {
    pub store: Arc<Store>,
    pub clock: Arc<dyn Clock>,
    pub clipboard: Arc<dyn crate::platform::Clipboard>,
    /// Resolved when the `copy` tool writes, after any earlier look-ups have added sources.
    pub copy_provenance:
        Arc<dyn Fn() -> crate::self_write::WriteProvenance + Send + Sync>,
    pub apps: Arc<crate::actions::apps::AppCatalog>,
    pub launcher: Arc<dyn crate::actions::apps::AppLauncher>,
    /// Told of every note a tool writes ([`NoteWritten`]).
    pub notes_changed: Option<NoteWritten>,
}

/// Every tool Dibs ships. `open_app` only while the launcher is on: a user who turned it off
/// has not asked for applications to be opened from anywhere.
pub fn standard(parts: Parts) -> super::Registry {
    let clips: Arc<dyn Retriever> = Arc::new(ClipRetriever::new(parts.store.clone(), parts.clock.clone()));
    let notes_retriever: Arc<dyn Retriever> = Arc::new(NoteRetriever::new(parts.store.clone()));
    let mut registry = super::Registry::new()
        .with(search_with(SEARCH_CLIPS, clips.clone(), parts.clock.clone(), parts.store.clone()))
        .with(search_with(RECENT_CLIPS, clips, parts.clock.clone(), parts.store.clone()))
        .with(search_with(SEARCH_NOTES, notes_retriever, parts.clock.clone(), parts.store.clone()))
        .with(calculator_tool(CALCULATE, Arc::new(DibsCalc)))
        .with(Arc::new(CreateNote { store: parts.store.clone(), changed: parts.notes_changed.clone() }))
        .with(Arc::new(AppendNote { store: parts.store.clone(), changed: parts.notes_changed }))
        .with(Arc::new(Copy {
            store: parts.store.clone(),
            clipboard: parts.clipboard,
            provenance: parts.copy_provenance,
        }));
    if parts.apps.is_enabled() {
        registry = registry.with(Arc::new(OpenApp { catalog: parts.apps, launcher: parts.launcher }));
    }
    registry
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::clock::FixedClock;
    use crate::ai::tools::fake::FakeRetriever;

    fn clock() -> Arc<dyn Clock> {
        Arc::new(FixedClock { now: clock::days_from_civil(2026, 10, 27) * 86_400, offset_seconds: 3600 })
    }

    #[tokio::test]
    async fn a_search_returns_ids_local_times_and_apps_and_a_card_that_says_what_came_back() {
        let store = memory_store();
        let clip = crate::ai::tools::retrieval::tests::add_clip(&store, "UPS 1Z999AA10123456784", "Mail", "2026-10-20T13:03:00.000Z");
        let cite = links::clip(&clip.id);
        let retriever = FakeRetriever::new(vec![Hit {
            cite: cite.clone(),
            title: "1Z999AA10123456784".into(),
            text: "UPS 1Z999AA10123456784".into(),
            truncated: false,
            at: Some("2026-10-20T13:03:00.000Z".into()),
            app: Some("Mail".into()),
            kind: Some("text".into()),
        }]);
        let tool = search_with(SEARCH_CLIPS, Arc::new(retriever.clone()), clock(), store);
        let input = json!({"query": "tracking", "since": "2026-10-20", "until": "2026-10-20"});
        assert_eq!(tool.describe(&input), "Searched clips for “tracking” on 2026-10-20");

        let out = tool.run(&input).await.unwrap();
        assert_eq!(out.data["results"][0]["id"], cite.as_str());
        assert_eq!(out.data["results"][0]["when"], "Tue 2026-10-20 14:03", "in the user's zone");
        assert_eq!(out.data["results"][0]["app"], "Mail");
        assert_eq!(out.summary, "1 clip");
        assert_eq!(out.items[0].detail.as_deref(), Some("Tue 20 Oct · Mail"));
        let asked = retriever.queries();
        assert_eq!(asked[0].since.as_deref(), Some("2026-10-20"));
        assert_eq!(asked[0].text, "tracking");
    }

    #[test]
    fn the_listing_tool_takes_no_words_and_every_schema_is_one_all_providers_accept() {
        let recent = search_with(RECENT_CLIPS, Arc::new(FakeRetriever::new(vec![])), clock(), memory_store()).spec();
        assert!(recent.input_schema["properties"].get("query").is_none());
        assert!(recent.input_schema.get("required").is_none());
        for spec in [
            recent,
            search_with(SEARCH_CLIPS, Arc::new(FakeRetriever::new(vec![])), clock(), memory_store()).spec(),
            calculator_tool(CALCULATE, Arc::new(DibsCalc)).spec(),
        ] {
            let text = spec.input_schema.to_string();
            assert!(!text.contains("additionalProperties") && !text.contains("$ref"), "{text}");
            assert!(spec.name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
        }
    }

    fn memory_store() -> Arc<Store> {
        Arc::new(Store::open_in_memory().unwrap())
    }

    #[tokio::test]
    async fn no_retriever_can_hand_the_model_a_clip_whose_secrecy_is_uncertain() {
        // Review I4: whatever another stream's index holds, a password manager's clip or a
        // marked one does not come out of a search tool.
        let store = memory_store();
        let open = crate::ai::tools::retrieval::tests::add_clip(&store, "UPS 1Z999", "Mail", "2026-10-20T10:00:00.000Z");
        let marked = crate::ai::tools::retrieval::tests::add_clip(&store, "private 4242", "Firefox", "2026-10-20T11:00:00.000Z");
        crate::store::clips::mark_concealed(&store, &marked.id).unwrap();
        let hit = |cite: String, text: &str| Hit { cite, title: text.into(), text: text.into(), truncated: false, at: None, app: None, kind: None };
        let retriever = FakeRetriever::new(vec![
            hit(links::clip(&marked.id), "private 4242"),
            hit(links::clip(&open.id), "UPS 1Z999"),
        ]);
        let tool = search_with(SEMANTIC_SEARCH, Arc::new(retriever), clock(), store);

        let out = tool.run(&json!({"query": "pin"})).await.unwrap();

        let ids: Vec<&str> = out.data["results"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap()).collect();
        assert_eq!(ids, vec![links::clip(&open.id).as_str()]);
        // The marked clip's own text, not "4242" alone: the visible clip's random id in the same JSON
        // can hold those four digits (a false failure seen in a sibling test, 2026-12-08).
        assert!(!out.data.to_string().contains("private 4242"));
    }

    #[tokio::test]
    async fn no_retriever_can_hand_the_model_a_hidden_clip_or_one_that_is_gone() {
        // The recall stream's `semantic_search` searches clips by meaning, their OCR text and
        // their source URLs from an index of its own; whatever that index holds, a hidden clip
        // must not come out of the tool.
        let store = memory_store();
        let open = crate::ai::tools::retrieval::tests::add_clip(&store, "UPS 1Z999", "Mail", "2026-10-20T10:00:00.000Z");
        let hidden = crate::ai::tools::retrieval::tests::add_clip(&store, "PIN 4242", "Notes", "2026-10-20T11:00:00.000Z");
        crate::store::clips::set_secret(&store, &hidden.id, true).unwrap();
        let hit = |cite: String, text: &str| Hit {
            cite,
            title: text.into(),
            text: text.into(),
            truncated: false,
            at: None,
            app: None,
            kind: None,
        };
        let retriever = FakeRetriever::new(vec![
            hit(links::clip(&hidden.id), "PIN 4242"),
            hit(links::clip("0192-gone"), "a clip deleted since it was indexed"),
            hit(links::clip(&open.id), "UPS 1Z999"),
            hit(links::note("n1"), "a note"),
            hit("[[Lease#Break]]".into(), "a vault note"),
        ]);
        let tool = search_with(SEMANTIC_SEARCH, Arc::new(retriever), clock(), store);

        let out = tool.run(&json!({"query": "pin"})).await.unwrap();

        let ids: Vec<&str> = out.data["results"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap()).collect();
        assert_eq!(ids, vec![links::clip(&open.id).as_str(), links::note("n1").as_str(), "[[Lease#Break]]"]);
        // The hidden clip's own text, not "4242" alone: the visible clip's random id can hold those digits.
        assert!(!out.data.to_string().contains("PIN 4242"));
        assert_eq!(out.items.len(), 3, "the card shows what the model saw, and no more");
    }

    #[tokio::test]
    async fn calculate_answers_from_dibs_own_engine_and_says_when_it_cannot() {
        let tool = calculator_tool(CALCULATE, Arc::new(DibsCalc));
        let out = tool.run(&json!({"expression": "100/12"})).await.unwrap();
        assert!(out.data["value"].as_str().unwrap().starts_with("8.333"), "{:?}", out.data);
        let err = tool.run(&json!({"expression": "100 USD to AED"})).await.unwrap_err();
        assert!(err.contains("not currency"), "{err}");
    }

    #[test]
    fn append_to_obsidian_offers_only_end_append_inputs() {
        struct Writer;
        impl VaultWriter for Writer {
            fn describe_append(&self, _note: Option<&str>, _text: &str) -> String {
                "append".into()
            }

            fn append(&self, _note: Option<&str>, _text: &str) -> Result<String, String> {
                Ok("[[Note]]".into())
            }
        }

        let spec = append_to_obsidian(Arc::new(Writer)).spec();
        assert_eq!(
            spec.input_schema["properties"].as_object().unwrap().keys().cloned().collect::<Vec<_>>(),
            vec!["note", "text"],
            "the model was offered a middle-note heading input that every write refuses"
        );
        assert!(!spec.description.to_ascii_lowercase().contains("heading"));
    }

    #[tokio::test]
    async fn writing_tools_ask_first_and_say_exactly_what_they_will_do() {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let create = CreateNote { store: store.clone(), changed: None };
        assert_eq!(create.spec().policy, Policy::AskFirst);
        let input = json!({"title": "Groceries", "body": "eggs, milk"});
        assert_eq!(create.describe(&input), "Create a Dibs note “Groceries” (10 characters)");
        assert_eq!(write_preview("create_note", &input).as_deref(), Some("eggs, milk"));

        let out = create.run(&input).await.unwrap();
        let id = out.items[0].cite.clone().unwrap();
        let append = AppendNote { store: store.clone(), changed: None };
        let more = json!({"note_id": id, "text": "bread"});
        assert_eq!(append.describe(&more), "Append 5 characters to the Dibs note “Groceries”");
        append.run(&more).await.unwrap();
        let note = notes::get(&store, id.strip_prefix(links::NOTE).unwrap()).unwrap().unwrap();
        assert_eq!(note.body, "eggs, milk\n\nbread");

        let missing = append.run(&json!({"note_id": "nope", "text": "x"})).await.unwrap_err();
        assert!(missing.contains("search_notes"), "{missing}");
    }

    #[tokio::test]
    // The write turn is held across the awaits on purpose: it is a std mutex taken only by tests,
    // and a `tokio::test` runtime is single-threaded, so nothing else waits on it from here.
    #[allow(clippy::await_holding_lock)]
    async fn the_ai_copy_tool_writes_ordinary_clipboard_content() {
        let _writes = crate::self_write::serialise_tests();
        use crate::platform::Clipboard as _;
        let clipboard = Arc::new(crate::platform::fake::FakeClipboard::new());
        let copy = Copy {
            store: memory_store(),
            clipboard: clipboard.clone(),
            provenance: Arc::new(crate::self_write::WriteProvenance::default),
        };

        copy.run(&json!({"text": "ordinary generated answer"})).await.unwrap();

        assert!(
            !clipboard.types().iter().any(|uti| uti == crate::platform::CONCEALED_UTIS[0]),
            "the copy tool presented ordinary model output as a password"
        );
    }

    #[tokio::test]
    // The write turn is held across the awaits on purpose: it is a std mutex taken only by tests,
    // and a `tokio::test` runtime is single-threaded, so nothing else waits on it from here.
    #[allow(clippy::await_holding_lock)]
    async fn the_ai_copy_tool_uses_the_turns_current_clip_sources() {
        let _writes = crate::self_write::serialise_tests();
        use crate::platform::Clipboard as _;
        let store = memory_store();
        let hidden = crate::ai::tools::retrieval::tests::add_clip(
            &store,
            "Account PIN 4242",
            "Notes",
            "2026-11-18T10:00:00.000Z",
        );
        crate::store::clips::set_secret(&store, &hidden.id, true).unwrap();
        let turn = format!("copy-tool-turn-{}", hidden.id);
        crate::sync::derived::shared().note_ask(
            "copy-tool-conversation",
            &turn,
            std::slice::from_ref(&hidden.id),
            false,
        );
        let clipboard = Arc::new(crate::platform::fake::FakeClipboard::new());
        let copy = Copy {
            store,
            clipboard: clipboard.clone(),
            provenance: crate::ipc::commands::copy_provenance_for_turn(Some(turn)),
        };

        copy.run(&json!({"text": "4242"})).await.unwrap();

        assert!(
            clipboard
                .types()
                .iter()
                .any(|uti| uti == crate::platform::CONCEALED_UTIS[0]),
            "ask_tools did not wire the current turn's real provenance into the copy tool"
        );
    }

    #[test]
    fn an_approval_shows_every_character_it_will_write_and_the_whole_title() {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let create = CreateNote { store, changed: None };
        let body = "x".repeat(5_000);
        let title = format!("Minutes of the {} meeting", "very long ".repeat(9));
        let input = json!({"title": title, "body": body});
        assert_eq!(write_preview("create_note", &input).map(|p| p.chars().count()), Some(5_000), "the card shows all of it");
        assert!(create.describe(&input).contains(&title), "the whole title: {}", create.describe(&input));
        assert_eq!(create.check(&input), None);

        let too_long_title = json!({"title": "t".repeat(MAX_TITLE_CHARS + 1), "body": "b"});
        assert!(create.check(&too_long_title).is_some_and(|why| why.contains("title")), "refused before anyone is asked");
        let too_long_body = json!({"title": "t", "body": "b".repeat(MAX_WRITE_CHARS + 1)});
        assert!(create.check(&too_long_body).is_some());
        let copy = Copy {
            store: memory_store(),
            clipboard: Arc::new(crate::platform::fake::FakeClipboard::new()),
            provenance: Arc::new(crate::self_write::WriteProvenance::default),
        };
        assert!(copy.check(&json!({"text": "c".repeat(MAX_WRITE_CHARS + 1)})).is_some());
        assert!(copy.check(&json!({"text": ""})).is_some(), "nothing to copy is not put to the user");
    }

    #[tokio::test]
    async fn open_app_opens_only_an_application_the_launcher_found() {
        let dir = tempfile::tempdir().unwrap();
        crate::actions::apps::test_support::bundle(dir.path(), "Safari", None);
        let (catalog, launcher) = crate::actions::apps::test_support::catalog(&[dir.path()]);
        let tool = OpenApp { catalog, launcher: launcher.clone() };
        assert_eq!(tool.describe(&json!({"name": "safari"})), "Open Safari");
        tool.run(&json!({"name": "Safari"})).await.unwrap();
        assert_eq!(launcher.launched().len(), 1);
        assert!(tool.check(&json!({"name": "Safari"})).is_none());
        assert!(tool.check(&json!({"name": "Nonexistent"})).is_some(), "not offered for approval at all");
        let refused = tool.run(&json!({"name": "/bin/sh"})).await.unwrap_err();
        assert!(refused.contains("no installed application"), "{refused}");
        assert_eq!(launcher.launched().len(), 1);
    }
}
