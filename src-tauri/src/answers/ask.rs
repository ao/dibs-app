//! The field's grammars, for Ask: `calculate`, `convert` and `time_in` as one [`Calculator`]
//! over [`route`], each tool taking only the kinds of answer its name promises.
//!
//! **Offline, unless the user turned live answers on.** The router itself is offline: calc,
//! words, time zones and dates are worked out on the Mac. Currency is the one grammar a tool
//! reaches that needs the network, and it goes through [`Service::answer_with`] exactly as the
//! field does — so with `answers.live` off it is refused in words, and nothing is fetched; on,
//! the day's table is used from cache, or fetched once (the whole table, no query text), as the
//! field would fetch it. A tool never asks for a forecast: weather is not a calculation, and
//! no tool takes it.

use super::live::{Fetch, Service, LIVE_KEY};
use super::{route, Answer, AnswerKind, Env, Intent};
use crate::ai::tools::builtin::{Calculation, Calculator};
use crate::settings::Settings;
use std::sync::Arc;

/// The router as a calculator, for the kinds one tool answers.
pub struct RouterCalculator {
    kinds: &'static [AnswerKind],
    /// What the tool reads, for its refusal: "a calculation", "a conversion", "a time".
    what: &'static str,
    live: Option<Arc<Service>>,
    settings: Arc<Settings>,
}

/// `calculate`: arithmetic, units, number words and date arithmetic.
pub const CALCULATE_KINDS: &[AnswerKind] = &[AnswerKind::Calculation, AnswerKind::Conversion, AnswerKind::Date];
/// `convert`: units and currencies.
pub const CONVERT_KINDS: &[AnswerKind] = &[AnswerKind::Conversion, AnswerKind::Currency, AnswerKind::Calculation];
/// `time_in`: times across zones, and the dates they fall on.
pub const TIME_KINDS: &[AnswerKind] = &[AnswerKind::Time, AnswerKind::Date];

impl RouterCalculator {
    pub fn new(kinds: &'static [AnswerKind], what: &'static str, live: Option<Arc<Service>>, settings: Arc<Settings>) -> Self {
        Self { kinds, what, live, settings }
    }

    fn calculation(answer: &Answer) -> Calculation {
        Calculation {
            value: answer.text.clone(),
            exact: (!answer.value_to_paste.is_empty() && answer.value_to_paste != answer.text).then(|| answer.value_to_paste.clone()),
            explanation: format!("{} — {}", answer.expression, answer.subtitle),
        }
    }

    fn not_this(&self) -> String {
        format!(
            "Dibs's {} grammar does not read that. Work it out yourself and say it is your own \
             calculation, or rephrase it the way it would be typed (\"100 USD to AED\", \"3pm PST in \
             Dubai\", \"days until christmas\", \"5 kg in lb\").",
            self.what
        )
    }

    fn currency(&self, query: &str, env: &Env) -> Result<Calculation, String> {
        const OFF: &str = "Live answers are off in Dibs (Settings › Search), so it has no exchange \
             rates and fetched none. Tell the user that, and do not guess a rate.";
        if !self.settings.get_bool(LIVE_KEY).unwrap_or(false) {
            return Err(OFF.to_owned());
        }
        let Some(live) = &self.live else {
            return Err(OFF.to_owned());
        };
        // `Typing`: a tool never asks for a forecast; a currency answer reads the day's table from
        // cache, or starts the one fetch of it the field would start.
        match live.answer_with(query, env, Fetch::Typing) {
            Some(answer) if answer.needs_live => Err(OFF.to_owned()),
            Some(answer) if answer.pending => Err(
                "Dibs is fetching today's exchange rates; they are not here yet. Tell the user to \
                 ask again in a moment, and do not guess a rate."
                    .to_owned(),
            ),
            Some(answer) if answer.value_to_paste.is_empty() => Err(answer.subtitle),
            Some(answer) => Ok(Self::calculation(&answer)),
            None => Err(self.not_this()),
        }
    }
}

impl Calculator for RouterCalculator {
    fn evaluate(&self, expression: &str) -> Result<Calculation, String> {
        let env = Env::current(None, None);
        match route(expression, &env) {
            Some(Intent::Ready(answer)) if self.kinds.contains(&answer.kind) => Ok(Self::calculation(&answer)),
            Some(Intent::Currency(_)) if self.kinds.contains(&AnswerKind::Currency) => self.currency(expression, &env),
            _ => Err(self.not_this()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::fake::FakeTransport;

    fn settings(dir: &std::path::Path, live: bool) -> Arc<Settings> {
        let settings = Arc::new(Settings::load(dir));
        settings.set(LIVE_KEY, serde_json::json!(live)).unwrap();
        settings
    }

    #[test]
    fn each_tool_answers_its_own_kinds_offline() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), false);
        let calculate = RouterCalculator::new(CALCULATE_KINDS, "calculation", None, s.clone());
        assert_eq!(calculate.evaluate("100 divided by 12").unwrap().value, "8.333333333");
        assert!(calculate.evaluate("days until christmas").is_ok());
        assert!(calculate.evaluate("time in tokyo").is_err(), "a time is time_in's");
        let time = RouterCalculator::new(TIME_KINDS, "time", None, s.clone());
        let tokyo = time.evaluate("3pm PST in Dubai").unwrap();
        assert!(tokyo.explanation.contains("Dubai"), "{tokyo:?}");
        assert!(time.evaluate("5 kg in lb").is_err());
        let convert = RouterCalculator::new(CONVERT_KINDS, "conversion", None, s);
        assert!(convert.evaluate("5 kg in lb").unwrap().value.contains("lb"));
        assert!(convert.evaluate("weather in new york").is_err(), "no tool asks for a forecast");
        assert!(convert.evaluate("PST file").is_err(), "the field's NEVER corpus holds for tools too");
    }

    #[test]
    fn currency_with_live_answers_off_is_refused_and_fetches_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), false);
        let transport = Arc::new(FakeTransport::new());
        let spawned = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = spawned.clone();
        let live = Service::new(
            dir.path().to_path_buf(),
            s.clone(),
            transport.clone(),
            Arc::new(move |_job| {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }),
            Arc::new(|| {}),
        );
        let convert = RouterCalculator::new(CONVERT_KINDS, "conversion", Some(live), s.clone());
        let refused = convert.evaluate("100 USD to AED").unwrap_err();
        assert!(refused.contains("Live answers are off"), "{refused}");
        assert_eq!(spawned.load(std::sync::atomic::Ordering::SeqCst), 0, "nothing was started");
        assert!(transport.sent().is_empty());
        // Without the service at all, the same.
        let bare = RouterCalculator::new(CONVERT_KINDS, "conversion", None, s);
        assert!(bare.evaluate("100 USD to AED").unwrap_err().contains("Live answers are off"));
    }

    #[test]
    fn currency_with_live_answers_on_waits_for_the_table_rather_than_guessing() {
        let dir = tempfile::tempdir().unwrap();
        let s = settings(dir.path(), true);
        let live = Service::new(dir.path().to_path_buf(), s.clone(), Arc::new(FakeTransport::new()), Arc::new(|_job| {}), Arc::new(|| {}));
        let convert = RouterCalculator::new(CONVERT_KINDS, "conversion", Some(live), s);
        let pending = convert.evaluate("100 USD to AED").unwrap_err();
        assert!(pending.contains("not here yet"), "{pending}");
    }
}
