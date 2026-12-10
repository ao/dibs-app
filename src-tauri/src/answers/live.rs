//! The answers that need the network, and the one switch that allows them: `answers.live`.
//!
//! ## The rule
//!
//! Off by default. While it is off nothing in this module opens a socket, and a currency or
//! weather query gets a row that offers to turn it on ([`super::currency::needs_live`]) — not
//! nothing, because a control the user cannot discover is one they cannot use (AGENTS.md §1.1),
//! and not a fetch, because nothing leaves the Mac without the user's say (the design's
//! non-goals). On, it fetches exactly two things, neither carrying anything typed: the day's
//! rate table ([`super::rates`]) and a city's forecast by rounded coordinates
//! ([`super::weather`]).
//!
//! ## Fast, and the row is reserved
//!
//! [`Service::answer`] never waits on the network. A query that needs a fetch starts it in the
//! background and answers at once with a `pending` row, so the list does not jump when the
//! answer lands; when the fetch ends — either way — `answers:ready` is emitted and the panel
//! asks again, which is then a cache hit. A failure is a row that says what failed, and the
//! fetch is not retried on every keystroke: the rates wait five minutes, a forecast two.
//!
//! ## One fetch at a time per thing
//!
//! Typing `100 usd to a`, `…ae`, `…aed` is three queries for one table. A fetch already in
//! flight is not started again, so the keystrokes cost one request.

use super::currency::{self, Conversion};
use super::rates::{self, RateTable};
use super::weather::{self, Forecast, Request};
use super::{route, Answer, Env, Intent};
use crate::ai::provider::{HeaderValue, HttpMethod, HttpRequestSpec, HttpTransport};
use crate::settings::Settings;
use jiff::Timestamp;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The setting: off by default (`settings/schema.rs`).
pub const LIVE_KEY: &str = "answers.live";

/// How long after a failed rates fetch the next one may start.
const RATES_RETRY_SECONDS: i64 = 5 * 60;
/// How long after a failed forecast fetch the next one for that city may start.
const WEATHER_RETRY_SECONDS: i64 = 2 * 60;
/// How long a fetch may take, end to end, before it is a failure.
const FETCH_DEADLINE: Duration = Duration::from_secs(20);

/// Whether an answer may start a fetch now — the panel says which keystroke this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fetch {
    /// A keystroke: nothing is fetched for a forecast while its city is being typed.
    Typing,
    /// The query has been still for a moment: a forecast is fetched unless its city may be the
    /// start of a longer name.
    Settled,
    /// ↵ on the row: fetch.
    Now,
}

impl Fetch {
    /// The panel's word for it; anything else is `Settled`, the mode an older caller meant.
    pub fn from_word(word: Option<&str>) -> Self {
        match word {
            Some("typing") => Self::Typing,
            Some("now") => Self::Now,
            _ => Self::Settled,
        }
    }
}

/// A background job: the app's runtime spawns it, a test runs it.
pub type Job = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

/// What the service does with a job: `tauri::async_runtime::spawn` in the app.
pub type Spawner = Arc<dyn Fn(Job) + Send + Sync>;

#[derive(Default)]
struct State {
    /// Read from disk in the background — at launch, or on the first currency question — then
    /// kept. Never read while this lock is held, and never by an answer itself.
    rates: Option<RateTable>,
    rates_read: bool,
    rates_reading: bool,
    rates_fetching: bool,
    /// When the last rates fetch failed, and why.
    rates_failed: Option<(Timestamp, String)>,
    forecasts: HashMap<(i32, i32), Forecast>,
    forecasts_fetching: HashSet<(i32, i32)>,
    forecasts_failed: HashMap<(i32, i32), (Timestamp, String)>,
}

pub struct Service {
    dir: PathBuf,
    settings: Arc<Settings>,
    transport: Arc<dyn HttpTransport>,
    spawn: Spawner,
    /// Called when a fetch ends, either way: `answers:ready` in the app.
    ready: Arc<dyn Fn() + Send + Sync>,
    state: Mutex<State>,
}

impl Service {
    pub fn new(
        dir: PathBuf,
        settings: Arc<Settings>,
        transport: Arc<dyn HttpTransport>,
        spawn: Spawner,
        ready: Arc<dyn Fn() + Send + Sync>,
    ) -> Arc<Self> {
        Arc::new(Self { dir, settings, transport, spawn, ready, state: Mutex::new(State::default()) })
    }

    /// The service as the app runs it: the one HTTP adapter (`ai::transport`), Tauri's runtime,
    /// and `answers:ready` to the webview. The city table is indexed on a thread of its own now,
    /// so the first `weather in …` typed does not pay for it.
    pub fn for_app(
        app: &tauri::AppHandle,
        dir: PathBuf,
        settings: Arc<Settings>,
    ) -> Result<Arc<Self>, String> {
        let transport: Arc<dyn HttpTransport> = Arc::new(crate::ai::transport::ReqwestTransport::new()?);
        let ready = app.clone();
        std::thread::spawn(super::geo::warm);
        let service = Self::new(
            dir,
            settings,
            transport,
            Arc::new(|job| {
                tauri::async_runtime::spawn(job);
            }),
            Arc::new(move || crate::ipc::events::emit_answers_ready(&ready)),
        );
        service.read_kept_rates_soon();
        Ok(service)
    }

    /// Start reading the kept table in the background, unless it is read or being read.
    fn read_kept_rates_soon(self: &Arc<Self>) {
        {
            let mut state = self.state.lock().unwrap();
            if state.rates_read || state.rates_reading {
                return;
            }
            state.rates_reading = true;
        }
        let service = Arc::clone(self);
        (self.spawn)(Box::pin(async move { service.read_kept_rates().await }));
    }

    /// Read the kept table — off the lock, and off any keystroke — and say so.
    pub async fn read_kept_rates(self: Arc<Self>) {
        let kept = RateTable::load(&self.dir);
        {
            let mut state = self.state.lock().unwrap();
            state.rates_reading = false;
            if !state.rates_read {
                state.rates_read = true;
                // A fetch that landed first is newer than anything on disk.
                if state.rates.is_none() {
                    state.rates = kept;
                }
            }
        }
        (self.ready)();
    }

    /// The answer to `query`, now. Network answers come from cache, or as a reserved row while
    /// a fetch runs.
    pub fn answer(self: &Arc<Self>, query: &str, env: &Env) -> Option<Answer> {
        self.answer_with(query, env, Fetch::Settled)
    }

    /// [`Service::answer`], told whether this ask may start a forecast fetch (`Fetch`).
    pub fn answer_with(self: &Arc<Self>, query: &str, env: &Env, fetch: Fetch) -> Option<Answer> {
        let answer = match route(query, env)? {
            Intent::Ready(answer) => answer,
            Intent::Currency(conversion) => self.currency(&conversion, env),
            Intent::Weather(request) => self.weather(&request, env, fetch),
        };
        Some(Answer { query: query.trim().to_owned(), ..answer })
    }

    /// What ↵ on the answer row pastes: Rust's answer to `query`, worked out now — never text
    /// the webview sends, which could be a stale row's or anything at all (the re-check). Only
    /// an answer with something to paste: an offer or a reserved row is refused.
    pub fn paste_value(self: &Arc<Self>, query: &str, env: &Env) -> Result<String, String> {
        match self.answer(query, env) {
            Some(answer) if !answer.pending && !answer.needs_live && !answer.value_to_paste.is_empty() => {
                Ok(answer.value_to_paste)
            }
            Some(_) => Err("that answer is not ready to paste yet".to_owned()),
            None => Err("there is no answer to paste for that".to_owned()),
        }
    }

    fn live(&self) -> bool {
        self.settings.get_bool(LIVE_KEY).unwrap_or(false)
    }

    fn currency(self: &Arc<Self>, conversion: &Conversion, env: &Env) -> Answer {
        if !self.live() {
            return currency::needs_live(conversion);
        }
        let now = env.now.timestamp();
        if !self.state.lock().unwrap().rates_read {
            self.read_kept_rates_soon();
            return currency::pending(conversion);
        }
        let mut state = self.state.lock().unwrap();
        let stale = state.rates.as_ref().is_none_or(|table| table.is_stale(now));
        let resting = state
            .rates_failed
            .as_ref()
            .is_some_and(|(at, _)| now.as_second() - at.as_second() < RATES_RETRY_SECONDS);
        if stale && !resting && !state.rates_fetching {
            state.rates_fetching = true;
            let service = Arc::clone(self);
            (self.spawn)(Box::pin(async move { service.fetch_rates().await }));
        }
        match (&state.rates, state.rates_fetching, &state.rates_failed) {
            (Some(table), _, failed) => {
                let note = failed.as_ref().filter(|_| stale).map(|_| "could not refresh");
                currency::resolve(conversion, table, note)
            }
            (None, true, _) => currency::pending(conversion),
            (None, false, Some((_, why))) => currency::unavailable(conversion, why),
            (None, false, None) => currency::pending(conversion),
        }
    }

    fn weather(self: &Arc<Self>, request: &Request, env: &Env, fetch: Fetch) -> Answer {
        if !self.live() {
            return weather::needs_live(request);
        }
        let now = env.now.timestamp();
        let key = request.key();
        // While typing nothing is fetched; settled, not for a city that may still be growing
        // (`weather san…`); ↵ always — and past a recent failure's rest, because it is asked.
        let may_fetch = match fetch {
            Fetch::Typing => false,
            Fetch::Settled => !super::geo::may_be_the_start_of_a_greater_city(&request.typed, request.city),
            Fetch::Now => true,
        };
        let mut state = self.state.lock().unwrap();
        let fresh = state.forecasts.get(&key).is_some_and(|f| f.is_fresh(now));
        let resting = fetch != Fetch::Now
            && state
                .forecasts_failed
                .get(&key)
                .is_some_and(|(at, _)| now.as_second() - at.as_second() < WEATHER_RETRY_SECONDS);
        let fetching = state.forecasts_fetching.contains(&key);
        if may_fetch && !fresh && !resting && !fetching {
            state.forecasts_fetching.insert(key);
            let (service, request) = (Arc::clone(self), request.clone());
            (self.spawn)(Box::pin(async move { service.fetch_forecast(request).await }));
        }
        let fetching = state.forecasts_fetching.contains(&key);
        if let Some(forecast) = state.forecasts.get(&key) {
            return weather::resolve(request, forecast, env);
        }
        if fetching {
            return weather::pending(request);
        }
        match (state.forecasts_failed.get(&key), fetch) {
            (Some((_, why)), _) => Answer { fetch_on_enter: true, ..weather::unavailable(request, why) },
            (None, Fetch::Typing) => weather::reserved(request),
            (None, _) => weather::awaits_enter(request),
        }
    }

    /// Forget every forecast, and every failed one — which cities the user asked the weather
    /// for — for "Erase everything now". The day's rate table stays: it is the same table for
    /// everyone and holds nothing the user typed.
    pub fn forget_forecasts(&self) {
        let mut state = self.state.lock().unwrap();
        state.forecasts.clear();
        state.forecasts_failed.clear();
    }

    /// Fetch the day's table, keep it on disk, and say so.
    pub async fn fetch_rates(self: Arc<Self>) {
        let previous = self.state.lock().unwrap().rates.clone();
        let result = self.get(rates::RATES_URL, rates::MAX_BODY_BYTES).await.and_then(|body| {
            RateTable::parse_after(&body, Timestamp::now(), previous.as_ref())
        });
        // Kept before the lock is taken: a slow disk must hold up this fetch, never a query.
        if let Ok(table) = &result {
            if let Err(e) = table.save(&self.dir) {
                // Still used this session; the next launch fetches again.
                tracing::warn!("could not keep the rate table in {}: {e}", rates::CACHE_FILE);
            }
        }
        {
            let mut state = self.state.lock().unwrap();
            state.rates_fetching = false;
            match result {
                Ok(table) => {
                    state.rates = Some(table);
                    state.rates_read = true;
                    state.rates_failed = None;
                }
                Err(why) => {
                    tracing::warn!("the rate table did not arrive: {why}");
                    state.rates_failed = Some((Timestamp::now(), why));
                }
            }
        }
        (self.ready)();
    }

    /// Fetch one city's forecast, and say so.
    pub async fn fetch_forecast(self: Arc<Self>, request: Request) {
        let key = request.key();
        let result = self
            .get(&weather::request_url(request.city), weather::MAX_BODY_BYTES)
            .await
            .and_then(|body| Forecast::parse(&body, Timestamp::now()));
        {
            let mut state = self.state.lock().unwrap();
            state.forecasts_fetching.remove(&key);
            match result {
                Ok(forecast) => {
                    state.forecasts.insert(key, forecast);
                    state.forecasts_failed.remove(&key);
                }
                Err(why) => {
                    tracing::warn!("a forecast did not arrive: {why}");
                    state.forecasts_failed.insert(key, (Timestamp::now(), why));
                }
            }
        }
        (self.ready)();
    }

    /// One GET through the app's one HTTP adapter, with a deadline on the whole of it.
    async fn get(&self, url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        let request = HttpRequestSpec {
            method: HttpMethod::Get,
            url: url.to_owned(),
            headers: vec![("Accept".into(), HeaderValue::Plain("application/json".into()))],
            body: None,
        };
        let mut response = tokio::time::timeout(FETCH_DEADLINE, self.transport.send_http_request(request))
            .await
            .map_err(|_| "no answer in 20 seconds".to_owned())??;
        if response.status != 200 {
            return Err(format!("it answered {}", response.status));
        }
        Ok(crate::ai::provider::collect_body(&mut response.body, max_bytes, FETCH_DEADLINE).await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::fake::{FakeHttpResponse, FakeTransport};
    use crate::answers::rates::tests::sample_body;
    use crate::answers::weather::tests::NEW_YORK;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Harness {
        _dir: tempfile::TempDir,
        service: Arc<Service>,
        transport: Arc<FakeTransport>,
        jobs: Arc<Mutex<Vec<Job>>>,
        ready: Arc<AtomicUsize>,
        settings: Arc<Settings>,
    }

    impl Harness {
        fn new(live: bool) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let settings = Arc::new(Settings::load(dir.path()));
            settings.set(LIVE_KEY, serde_json::json!(live)).unwrap();
            let transport = Arc::new(FakeTransport::new());
            let jobs: Arc<Mutex<Vec<Job>>> = Arc::default();
            let ready = Arc::new(AtomicUsize::new(0));
            let (queued, heard) = (Arc::clone(&jobs), Arc::clone(&ready));
            let service = Service::new(
                dir.path().to_owned(),
                Arc::clone(&settings),
                transport.clone(),
                Arc::new(move |job| queued.lock().unwrap().push(job)),
                Arc::new(move || {
                    heard.fetch_add(1, Ordering::SeqCst);
                }),
            );
            Self { _dir: dir, service, transport, jobs, ready, settings }
        }

        /// Run every job the service started, as the app's runtime would.
        async fn run_jobs(&self) {
            let jobs: Vec<Job> = std::mem::take(&mut *self.jobs.lock().unwrap());
            for job in jobs {
                job.await;
            }
        }

        /// Ask, run whatever the asking started (the kept table's read, then a fetch), and ask
        /// again, until an ask starts nothing — what the panel does on each `answers:ready`.
        async fn settle(&self, query: &str, env: &Env) -> Option<Answer> {
            for _ in 0..4 {
                let answer = self.service.answer(query, env);
                if self.jobs.lock().unwrap().is_empty() {
                    return answer;
                }
                self.run_jobs().await;
            }
            self.service.answer(query, env)
        }
    }

    #[test]
    fn every_offer_names_both_hosts_and_what_each_is_sent() {
        // Turning live answers on turns both on, so each offer says what both fetch — and the
        // weather offer no longer claims "nothing you type is sent", when the city it sends the
        // coordinates of is what was typed (the re-check, 2026-10-27).
        let h = Harness::new(false);
        let env = now_env();
        for query in ["100 usd to aed", "weather in new york"] {
            let offer = h.service.answer(query, &env).unwrap();
            assert!(offer.needs_live, "{query:?}");
            for words in ["Frankfurter", "rate table", "once a day", "nothing you type", "Open-Meteo", "rounded coordinates"] {
                assert!(offer.subtitle.contains(words), "{query:?}: {:?} lacks {words:?}", offer.subtitle);
            }
            assert!(!offer.subtitle.contains("Nothing you type is sent"), "{query:?}");
        }
    }

    #[tokio::test]
    async fn with_live_answers_off_nothing_is_fetched_and_the_row_offers_to_turn_them_on() {
        let h = Harness::new(false);
        let env = now_env();
        let money = h.service.answer("100 usd to aed", &env).unwrap();
        let sky = h.service.answer("weather in new york", &env).unwrap();
        assert!(money.needs_live && sky.needs_live);
        assert!(h.jobs.lock().unwrap().is_empty(), "a fetch was started with live answers off");
        assert!(h.transport.sent().is_empty());
        // Offline grammars are unaffected by the switch.
        assert_eq!(h.service.answer("100 divided by 12", &env).unwrap().text, "8.333333333");
    }

    #[tokio::test]
    async fn what_is_pasted_is_what_rust_answers_for_the_query_now_and_nothing_else() {
        // `paste_answer` used to paste whatever text the webview sent — a stale row's, or
        // anything at all (the re-check). It takes the query now and pastes only Rust's answer
        // to it, and only an answer that has something to paste.
        let h = Harness::new(false);
        let env = now_env();
        assert_eq!(h.service.paste_value("2+20", &env).as_deref(), Ok("22"));
        assert_eq!(h.service.paste_value("  100 divided by 12 ", &env).as_deref(), Ok("8.33333333333"));
        assert!(h.service.paste_value("safari", &env).is_err(), "no answer, nothing to paste");
        assert!(h.service.paste_value("100 usd to aed", &env).is_err(), "an offer is not an answer");
        let live = Harness::new(true);
        assert!(live.service.paste_value("100 usd to aed", &env).is_err(), "a reserved row is not an answer");
    }

    #[test]
    fn every_answer_says_which_query_it_answers() {
        let h = Harness::new(true);
        let env = now_env();
        for query in ["2+2", " 100 divided by 12 ", "100 usd to aed", "weather in new york", "time in tokyo"] {
            assert_eq!(h.service.answer(query, &env).unwrap().query, query.trim(), "{query:?}");
        }
    }

    #[test]
    fn a_forecast_is_not_fetched_while_the_city_is_being_typed() {
        // Typing `weather in san francisco` passed through `san`, `san f`, … and a city named
        // San (Mali) — each keystroke a request (the re-check). While typing, nothing is
        // fetched; the panel asks again once the query has been still for a moment, and a fetch
        // starts then unless the city could be the start of a bigger one.
        let h = Harness::new(true);
        let env = now_env();
        let typing = h.service.answer_with("weather in new york", &env, Fetch::Typing).unwrap();
        assert!(typing.pending && typing.fetch_on_enter, "{typing:?}");
        assert!(h.jobs.lock().unwrap().is_empty(), "a keystroke fetched");
        let settled = h.service.answer_with("weather in new york", &env, Fetch::Settled).unwrap();
        assert!(settled.pending && !settled.fetch_on_enter, "{settled:?}");
        assert_eq!(h.jobs.lock().unwrap().len(), 1, "settled, the forecast is asked for");
        // Great cities are complete names however short a longer one starts with them.
        for query in ["weather london", "weather in paris"] {
            let _ = h.service.answer_with(query, &env, Fetch::Settled);
        }
        assert_eq!(h.jobs.lock().unwrap().len(), 3);
    }

    #[test]
    fn a_city_that_may_be_the_start_of_a_bigger_one_waits_for_enter() {
        let h = Harness::new(true);
        let env = now_env();
        for query in ["weather san", "weather la", "weather man", "weather ho", "weather bo"] {
            if let Some(answer) = h.service.answer_with(query, &env, Fetch::Settled) {
                assert!(answer.fetch_on_enter && !answer.pending, "{query:?}: {answer:?}");
                assert!(answer.value_to_paste.is_empty(), "{query:?}");
            }
            assert!(h.jobs.lock().unwrap().is_empty(), "{query:?} fetched before ↵");
        }
        // ↵ asks for it.
        let now = h.service.answer_with("weather la", &env, Fetch::Now).unwrap();
        assert!(now.pending && !now.fetch_on_enter, "{now:?}");
        assert_eq!(h.jobs.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn the_first_currency_question_reserves_the_row_fetches_once_and_then_answers() {
        let h = Harness::new(true);
        let env = now_env();
        h.transport.push(FakeHttpResponse::ok([sample_body()]));
        let first = h.service.answer("100 usd to a", &env);
        assert!(first.is_none(), "`a` is no currency");
        // The first question reads the kept table in the background — there is none here.
        assert!(h.service.answer("100 usd to aed", &env).unwrap().pending);
        h.run_jobs().await;
        let waiting = h.service.answer("100 usd to aed", &env).unwrap();
        assert!(waiting.pending, "{waiting:?}");
        // Another keystroke while the fetch is in flight starts nothing new.
        let _ = h.service.answer("100 usd to aed ", &env);
        assert_eq!(h.jobs.lock().unwrap().len(), 1);
        h.run_jobs().await;
        assert_eq!(h.ready.load(Ordering::SeqCst), 2, "answers:ready after the read and after the fetch");
        let answer = h.service.answer("100 usd to aed", &env).unwrap();
        assert_eq!(answer.text, "367.25 AED");
        assert!(!answer.pending);
        assert!(h.jobs.lock().unwrap().is_empty(), "a fresh table was fetched again");
    }

    #[tokio::test]
    async fn a_rates_request_carries_nothing_the_user_typed() {
        let h = Harness::new(true);
        h.transport.push(FakeHttpResponse::ok([sample_body()]));
        let _ = h.settle("1234.56 usd to aed", &now_env()).await;
        let sent = h.transport.only_request();
        assert_eq!(sent.url, rates::RATES_URL);
        assert!(sent.body.is_none());
        assert!(!sent.url.contains("1234") && !sent.url.to_lowercase().contains("aed"));
    }

    #[tokio::test]
    async fn a_weather_request_carries_only_the_city_s_rounded_coordinates() {
        let h = Harness::new(true);
        h.transport.push(FakeHttpResponse::ok([NEW_YORK]));
        let env = now_env();
        assert!(h.service.answer("weather in new york", &env).unwrap().pending);
        h.run_jobs().await;
        let sent = h.transport.only_request();
        assert!(sent.url.contains("latitude=40.71&longitude=-74.01"), "{}", sent.url);
        assert!(!sent.url.to_lowercase().contains("york"));
        let answer = h.service.answer("weather in new york", &env).unwrap();
        assert_eq!(answer.text, "53°F Clear");
    }

    #[tokio::test]
    async fn an_erase_forgets_which_cities_were_asked_about() {
        let h = Harness::new(true);
        h.transport.push(FakeHttpResponse::ok([NEW_YORK]));
        let env = now_env();
        let _ = h.service.answer("weather in new york", &env);
        h.run_jobs().await;
        assert_eq!(h.service.answer("weather in new york", &env).unwrap().text, "53°F Clear");
        h.service.forget_forecasts();
        assert!(h.service.state.lock().unwrap().forecasts.is_empty());
        // Asked again, it is fetched again rather than answered from what was forgotten.
        assert!(h.service.answer("weather in new york", &env).unwrap().pending);
    }

    #[tokio::test]
    async fn the_table_is_kept_on_disk_and_answers_after_a_restart_without_a_fetch() {
        let h = Harness::new(true);
        h.transport.push(FakeHttpResponse::ok([sample_body()]));
        let _ = h.settle("100 usd to aed", &now_env()).await;
        // A second service over the same directory: a relaunch. It reads the kept table in the
        // background, and asks the network for nothing — `FakeTransport` would refuse it anyway.
        let jobs: Arc<Mutex<Vec<Job>>> = Arc::default();
        let queued = Arc::clone(&jobs);
        let again = Service::new(
            h._dir.path().to_owned(),
            Arc::clone(&h.settings),
            h.transport.clone(),
            Arc::new(move |job| queued.lock().unwrap().push(job)),
            Arc::new(|| {}),
        );
        let now = now_env();
        assert!(again.answer("100 usd to aed", &now).unwrap().pending, "the kept table is read in the background");
        let pending: Vec<Job> = std::mem::take(&mut *jobs.lock().unwrap());
        for job in pending {
            job.await;
        }
        assert_eq!(again.answer("100 usd to aed", &now).unwrap().text, "367.25 AED");
        assert!(jobs.lock().unwrap().is_empty(), "a kept table was fetched again");
        assert_eq!(h.transport.sent().len(), 1, "only the first launch reached the network");
    }

    /// The test environment at the real clock. The live tests fetch at the real clock, so they
    /// ask at it too: a table fetched after the fixed test moment is "from the future", and stale.
    fn now_env() -> Env {
        let mut env = crate::answers::tests::env();
        env.now = jiff::Zoned::now().with_time_zone(jiff::tz::TimeZone::get("Asia/Dubai").unwrap());
        env
    }

    #[tokio::test]
    async fn a_failed_fetch_says_why_and_is_not_retried_on_every_keystroke() {
        let h = Harness::new(true);
        h.transport.push(FakeHttpResponse::error(503, "unavailable"));
        let env = now_env();
        let failed = h.settle("100 usd to aed", &env).await.unwrap();
        assert_eq!(failed.text, "No rates yet");
        assert!(failed.subtitle.contains("it answered 503"), "{}", failed.subtitle);
        assert!(h.jobs.lock().unwrap().is_empty(), "retried at once");
    }

    /// **The owner's demo script, against the real Frankfurter and Open-Meteo.** It reaches the
    /// network, so it is ignored and run on purpose (the `reveal_activates_finder` pattern):
    ///
    /// `cargo test --lib -- --ignored answers::live::tests::the_demo_script_against_the_real_services --nocapture`
    #[tokio::test]
    #[ignore = "reaches api.frankfurter.dev and api.open-meteo.com"]
    async fn the_demo_script_against_the_real_services() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Arc::new(Settings::load(dir.path()));
        settings.set(LIVE_KEY, serde_json::json!(true)).unwrap();
        let jobs: Arc<Mutex<Vec<Job>>> = Arc::default();
        let queued = Arc::clone(&jobs);
        let service = Service::new(
            dir.path().to_owned(),
            settings,
            Arc::new(crate::ai::transport::ReqwestTransport::new().unwrap()),
            Arc::new(move |job| queued.lock().unwrap().push(job)),
            Arc::new(|| {}),
        );
        let env = Env::current(Some("en-US"), None);
        println!("now: {}", env.now);
        for query in ["100 USD to AED", "100 divided by 12", "3pm PST in Dubai", "days until christmas", "weather in new york"] {
            let first = service.answer(query, &env).expect("an answer");
            let mut answer = first.clone();
            for _ in 0..4 {
                let pending: Vec<Job> = std::mem::take(&mut *jobs.lock().unwrap());
                if pending.is_empty() {
                    break;
                }
                for job in pending {
                    job.await;
                }
                answer = service.answer(query, &env).expect("an answer");
            }
            println!(
                "{query:?}\n  first: {}\n  row:   {}  |  {}\n         {}\n  paste: {:?}",
                if first.pending { "pending (row reserved)" } else { "answered at once" },
                answer.expression,
                answer.text,
                answer.subtitle,
                answer.value_to_paste
            );
            assert!(!answer.pending && !answer.needs_live && !answer.value_to_paste.is_empty(), "{answer:?}");
        }
    }

    /// A named pipe where a file is expected: opening it to write (or read) blocks until the
    /// other end opens, which is a disk that does not answer, on demand.
    fn fifo(path: &std::path::Path) {
        let path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: `path` is a valid NUL-terminated string that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0, "mkfifo");
    }

    /// Ask `service` on a thread of its own and say whether it answered within a second.
    fn answers_promptly(service: &Arc<Service>, query: &'static str) -> bool {
        let (service, (tx, rx)) = (Arc::clone(service), std::sync::mpsc::channel());
        std::thread::spawn(move || {
            let _ = tx.send(service.answer(query, &now_env()));
        });
        rx.recv_timeout(Duration::from_secs(1)).is_ok()
    }

    /// Open `path`'s read end without waiting for a writer, then read it to the end — which
    /// lets a writer blocked in `open` through, and returns once it closes.
    fn drain(path: &std::path::Path) {
        use std::os::unix::fs::OpenOptionsExt;
        use std::os::unix::io::AsRawFd;
        let mut pipe = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path).unwrap();
        // SAFETY: a valid descriptor owned by `pipe`; clearing O_NONBLOCK so the read below waits.
        unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, 0) };
        let _ = std::io::Read::read_to_end(&mut pipe, &mut Vec::new());
    }

    #[test]
    fn a_disk_that_does_not_answer_never_holds_up_an_answer_while_the_table_is_written() {
        // The state lock was held across the cache write (the re-check): a slow disk under the
        // table's `.tmp` held every query behind it. The fetch here blocks in that write.
        let h = Harness::new(true);
        let tmp = h._dir.path().join(format!("{}.tmp", rates::CACHE_FILE));
        fifo(&tmp);
        h.transport.push(FakeHttpResponse::ok([sample_body()]));
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        // The first ask reads the kept table in the background (there is none); the next one
        // asks for the day's table.
        let _ = h.service.answer("100 usd to aed", &now_env());
        runtime.block_on(h.run_jobs());
        let _ = h.service.answer("100 usd to aed", &now_env());
        let jobs: Vec<Job> = std::mem::take(&mut *h.jobs.lock().unwrap());
        assert_eq!(jobs.len(), 1, "one fetch");
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for job in jobs {
                runtime.block_on(job);
            }
            let _ = tx.send(());
        });
        // Time for the fetch to reach the write and block there.
        std::thread::sleep(Duration::from_millis(300));
        let prompt = answers_promptly(&h.service, "100 usd to aed");
        drain(&tmp);
        rx.recv_timeout(Duration::from_secs(5)).expect("the write finished");
        assert!(prompt, "an answer waited on the disk write");
    }

    #[test]
    fn a_disk_that_does_not_answer_never_holds_up_the_first_currency_question() {
        // The kept table is read on the first currency question; read in the answer itself, a
        // slow disk was a slow keystroke (and, while `answer_query` was synchronous, a stalled
        // main thread). It is read in the background now, and the row is reserved meanwhile.
        let h = Harness::new(true);
        fifo(&h._dir.path().join(rates::CACHE_FILE));
        assert!(answers_promptly(&h.service, "100 usd to aed"), "the answer read the disk");
        // Unblock a reader if one is waiting, so no thread is left on the pipe. Non-blocking: with
        // no reader (the fixed behaviour) this open fails at once instead of waiting for one.
        let _ = std::os::unix::fs::OpenOptionsExt::custom_flags(&mut std::fs::OpenOptions::new(), libc::O_NONBLOCK)
            .write(true)
            .open(h._dir.path().join(rates::CACHE_FILE));
    }

    #[tokio::test]
    async fn a_day_old_table_still_answers_while_a_new_one_is_fetched() {
        let h = Harness::new(true);
        h.transport.push(FakeHttpResponse::ok([sample_body()]));
        let _ = h.settle("100 usd to aed", &now_env()).await;
        let mut tomorrow = now_env();
        tomorrow.now = tomorrow.now.checked_add(jiff::Span::new().hours(25)).unwrap();
        let answer = h.service.answer("100 usd to aed", &tomorrow).unwrap();
        assert_eq!(answer.text, "367.25 AED", "the old table answered");
        assert_eq!(h.jobs.lock().unwrap().len(), 1, "and a new one was asked for");
    }
}
