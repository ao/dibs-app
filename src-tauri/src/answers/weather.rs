//! Weather: `weather in new york`, `weather london`, `forecast for tokyo`.
//!
//! ## What leaves the Mac
//!
//! The coordinates of a city from the bundled table ([`super::geo`]), rounded to two decimals,
//! in one GET to Open-Meteo's forecast API — no geocoding call, so the city's *name* (let alone
//! the query) is never sent. At most once every fifteen minutes per city, and only while
//! `answers.live` is on. [`request_url`] is the only place a request is built, and
//! `live::tests::a_weather_request_carries_only_the_city_s_rounded_coordinates` holds it.
//!
//! ## Open-Meteo's terms — for the owner to decide
//!
//! Open-Meteo is free and keyless **for non-commercial use**; commercial use needs a paid plan
//! (<https://open-meteo.com/en/terms>, read 2026-10-27). Dibs has no paywall today, but the
//! design names a possible paid "Pro" tier. If that happens, this needs a subscription, a
//! different provider, or Open-Meteo's written agreement — the research note suggests emailing
//! them. Until the owner decides, this is the one network dependency whose terms could change
//! what the product may do.
//!
//! ## The grammar
//!
//! `weather [in|for|at] <city>`, `forecast [for|in] <city>`, `temperature in <city>`, and
//! `what's the weather in <city>`. The word comes first, always: `nice weather`, `london
//! weather` and `weather app` are searches. A city is a bundled city — not a country, and not
//! a guess: `weather in narnia` has no answer.

use super::geo::{self, City};
use super::{normalise, Answer, AnswerKind, Env};
use jiff::Timestamp;

/// How long a forecast answers before it is fetched again.
pub const FRESH_FOR_SECONDS: i64 = 15 * 60;

/// The largest body read: the real one is under 1 KB.
pub const MAX_BODY_BYTES: usize = 64 * 1024;

const PREFIXES: &[&str] = &[
    "what's the weather in ",
    "whats the weather in ",
    "what is the weather in ",
    "how's the weather in ",
    "hows the weather in ",
    "weather in ",
    "weather for ",
    "weather at ",
    "forecast for ",
    "forecast in ",
    "temperature in ",
    "weather ",
    "forecast ",
];

/// A forecast the grammar wants.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub city: &'static City,
    /// The city as typed, so a name that may still be growing (`san`) waits for ↵.
    pub typed: String,
}

impl Request {
    /// The cache key: the coordinates the request carries, in hundredths of a degree.
    pub fn key(&self) -> (i32, i32) {
        ((self.city.lat * 100.0).round() as i32, (self.city.lon * 100.0).round() as i32)
    }
}

/// The forecast `query` asks for, or `None`.
pub fn parse(query: &str, env: &Env) -> Option<Request> {
    let q = normalise(query);
    if q.len() > super::MAX_QUERY_BYTES {
        return None;
    }
    let rest = PREFIXES.iter().find_map(|prefix| q.strip_prefix(prefix))?;
    // A shared name is read where the Mac is (`geo::city_in`); the row's label says which.
    Some(Request { city: geo::city_in(rest, env.region())?, typed: rest.to_owned() })
}

/// The one request this grammar makes: rounded coordinates and the fields the row shows.
pub fn request_url(city: &City) -> String {
    format!(
        "https://api.open-meteo.com/v1/forecast?latitude={:.2}&longitude={:.2}\
         &current=temperature_2m,apparent_temperature,weather_code,is_day\
         &daily=temperature_2m_max,temperature_2m_min&timezone=auto&forecast_days=1",
        city.lat, city.lon
    )
}

/// What Open-Meteo said, in °C.
#[derive(Debug, Clone, PartialEq)]
pub struct Forecast {
    pub temperature: f64,
    pub feels_like: f64,
    pub high: f64,
    pub low: f64,
    pub code: u16,
    pub fetched_at: Timestamp,
}

impl Forecast {
    /// Open-Meteo's answer, checked: every number finite and on Earth.
    pub fn parse(body: &[u8], fetched_at: Timestamp) -> Result<Self, String> {
        let json: serde_json::Value =
            serde_json::from_slice(body).map_err(|e| format!("Open-Meteo's answer was not a forecast ({e})"))?;
        let number = |path: &[&str]| -> Result<f64, String> {
            let mut at = &json;
            for key in path {
                at = at.get(key).ok_or_else(|| format!("Open-Meteo's answer has no {}", path.join(".")))?;
            }
            let value = at
                .as_f64()
                .or_else(|| at.get(0).and_then(serde_json::Value::as_f64))
                .ok_or_else(|| format!("{} is not a number", path.join(".")))?;
            (value.is_finite() && (-100.0..=100.0).contains(&value))
                .then_some(value)
                .ok_or_else(|| format!("{} is {value}", path.join(".")))
        };
        let code = json
            .pointer("/current/weather_code")
            .and_then(serde_json::Value::as_u64)
            .and_then(|c| u16::try_from(c).ok())
            .ok_or("Open-Meteo's answer has no weather code")?;
        Ok(Self {
            temperature: number(&["current", "temperature_2m"])?,
            feels_like: number(&["current", "apparent_temperature"])?,
            high: number(&["daily", "temperature_2m_max"])?,
            low: number(&["daily", "temperature_2m_min"])?,
            code,
            fetched_at,
        })
    }

    /// Fifteen minutes old at most — and not from the future, which a clock that ran ahead and
    /// came back would leave looking fresh.
    pub fn is_fresh(&self, now: Timestamp) -> bool {
        (0..FRESH_FOR_SECONDS).contains(&(now.as_second() - self.fetched_at.as_second()))
    }
}

/// The WMO weather interpretation codes Open-Meteo uses, in words.
fn condition(code: u16) -> &'static str {
    match code {
        0 => "Clear",
        1 => "Mainly clear",
        2 => "Partly cloudy",
        3 => "Overcast",
        45 | 48 => "Fog",
        51 | 53 | 55 => "Drizzle",
        56 | 57 => "Freezing drizzle",
        61 => "Light rain",
        63 => "Rain",
        65 => "Heavy rain",
        66 | 67 => "Freezing rain",
        71 => "Light snow",
        73 => "Snow",
        75 => "Heavy snow",
        77 => "Snow grains",
        80..=82 => "Showers",
        85 | 86 => "Snow showers",
        95 => "Thunderstorm",
        96 | 99 => "Thunderstorm with hail",
        _ => "Weather",
    }
}

fn degrees(celsius: f64, fahrenheit: bool) -> String {
    let value = if fahrenheit { celsius * 9.0 / 5.0 + 32.0 } else { celsius };
    let rounded = value.round();
    // `-0°` is what rounding −0.4 gives, and reads as a bug.
    format!("{}", if rounded == 0.0 { 0.0 } else { rounded })
}

/// The row, from a forecast.
pub fn resolve(request: &Request, forecast: &Forecast, env: &Env) -> Answer {
    let f = env.fahrenheit();
    let unit = if f { "°F" } else { "°C" };
    let other = if f { "°C" } else { "°F" };
    let now = degrees(forecast.temperature, f);
    let text = format!("{now}{unit} {}", condition(forecast.code));
    let age = (env.now.timestamp().as_second() - forecast.fetched_at.as_second()).max(0) / 60;
    let subtitle = [
        geo::label(request.city),
        format!("H {}° L {}°", degrees(forecast.high, f), degrees(forecast.low, f)),
        format!("feels like {}°", degrees(forecast.feels_like, f)),
        format!("{}{other}", degrees(forecast.temperature, !f)),
        match age {
            0 => "Open-Meteo, just now".to_owned(),
            minutes => format!("Open-Meteo, {minutes} min ago"),
        },
    ];
    Answer::ready(
        AnswerKind::Weather,
        format!("Weather in {}", request.city.name),
        text.clone(),
        text,
        subtitle.join(" · "),
    )
}

/// The row while live answers are off.
pub fn needs_live(request: &Request) -> Answer {
    Answer {
        needs_live: true,
        ..Answer::ready(
            AnswerKind::Weather,
            format!("Weather in {}", request.city.name),
            "Turn on live answers",
            "",
            super::WHAT_LIVE_ANSWERS_FETCH,
        )
    }
}

/// The row while the query is still being typed: reserved, nothing asked yet. The panel asks
/// again once the query is still, and ↵ asks at once.
pub fn reserved(request: &Request) -> Answer {
    Answer {
        pending: true,
        fetch_on_enter: true,
        ..Answer::ready(
            AnswerKind::Weather,
            format!("Weather in {}", request.city.name),
            "…",
            "",
            format!("Asks Open-Meteo about {} once you stop typing", geo::label(request.city)),
        )
    }
}

/// The row for a city that may be the start of a longer name: the forecast waits for ↵.
pub fn awaits_enter(request: &Request) -> Answer {
    Answer {
        fetch_on_enter: true,
        ..Answer::ready(
            AnswerKind::Weather,
            format!("Weather in {}", request.city.name),
            "↵ for the forecast",
            "",
            format!("{} — or the start of a longer name. ↵ asks Open-Meteo", geo::label(request.city)),
        )
    }
}

/// The row while the forecast is on its way.
pub fn pending(request: &Request) -> Answer {
    Answer {
        pending: true,
        ..Answer::ready(
            AnswerKind::Weather,
            format!("Weather in {}", request.city.name),
            "…",
            "",
            format!("Asking Open-Meteo about {}", geo::label(request.city)),
        )
    }
}

/// The row when the fetch failed and there is no forecast to fall back on.
pub fn unavailable(request: &Request, why: &str) -> Answer {
    Answer::ready(
        AnswerKind::Weather,
        format!("Weather in {}", request.city.name),
        "No forecast",
        "",
        format!("Could not reach Open-Meteo: {why}. ↵ tries again; so does asking in a couple of minutes."),
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::answers::tests::env;

    /// Queries that ask for a forecast. Each must reach this grammar through the router.
    pub(crate) static ALWAYS: &[&str] = &[
        "weather in new york",
        "Weather in New York",
        "weather new york",
        "weather nyc",
        "weather in london",
        "weather in Dubai",
        "weather for tokyo",
        "weather at paris",
        "weather paris",
        "forecast for berlin",
        "forecast mumbai",
        "temperature in sydney",
        "weather in portland, maine",
        "weather in sao paulo",
        "what's the weather in nyc?",
        "how's the weather in zurich",
    ];

    static NEVER: &[&str] = &[
        "weather",
        "weather app",
        "weather in",
        "weather forecast",
        "weather widget",
        "weather.com",
        "nice weather",
        "london weather",
        "weather report template",
        "weather api key",
        "weather icons",
        "weather station",
        "weather underground",
        "weather channel",
        "weather in narnia",
        "weather mobile app",
        "weather dubai mall",
        "weather 2026",
        "weather in japan",
        "forecast",
        "forecasting models",
        "temperature",
        "temperature in celsius",
        "the weather in london",
        "weathering with you",
    ];

    /// The real answer for New York on 2026-10-27, abridged.
    pub(crate) const NEW_YORK: &str = r#"{"latitude":40.710335,"longitude":-73.99308,"timezone":"America/New_York","current":{"time":"2026-10-27T05:30","interval":900,"temperature_2m":11.7,"apparent_temperature":8.8,"weather_code":0,"is_day":0},"daily":{"time":["2026-10-27"],"temperature_2m_max":[17.2],"temperature_2m_min":[7.6]}}"#;

    #[test]
    fn every_string_in_the_positive_corpus_names_a_city() {
        for query in ALWAYS {
            assert!(parse(query, &env()).is_some(), "{query:?} was not understood");
        }
        assert_eq!(parse("weather in new york", &env()).unwrap().city.name, "New York City");
        assert_eq!(parse("weather in portland, maine", &env()).unwrap().city.admin1, "ME");
    }

    #[test]
    fn no_string_in_the_negative_corpus_asks_for_a_forecast() {
        for query in NEVER {
            assert_eq!(parse(query, &env()), None, "{query:?} was claimed");
        }
    }

    #[test]
    fn the_request_carries_two_rounded_coordinates_and_nothing_of_the_query() {
        let request = parse("weather in new york", &env()).unwrap();
        let url = request_url(request.city);
        assert!(url.starts_with("https://api.open-meteo.com/v1/forecast?latitude=40.71&longitude=-74.01&"), "{url}");
        assert!(!url.to_lowercase().contains("york"), "{url}");
        assert_eq!(request.key(), (4071, -7401));
    }

    #[test]
    fn the_demo_query_answers_in_the_locale_s_unit_and_gives_the_other() {
        let request = parse("weather in new york", &env()).unwrap();
        let env = env();
        let forecast = Forecast::parse(NEW_YORK.as_bytes(), env.now.timestamp()).unwrap();
        let answer = resolve(&request, &forecast, &env);
        assert_eq!(answer.text, "53°F Clear");
        assert_eq!(answer.expression, "Weather in New York City");
        assert_eq!(answer.subtitle, "New York City, New York · H 63° L 46° · feels like 48° · 12°C · Open-Meteo, just now");
        let mut uk = env.clone();
        uk.locale = Some("GB".to_owned());
        assert_eq!(resolve(&request, &forecast, &uk).text, "12°C Clear");
    }

    #[test]
    fn an_answer_that_is_not_a_forecast_is_refused() {
        let at = Timestamp::now();
        for body in ["", "{}", r#"{"error":true,"reason":"Latitude must be in range"}"#, &NEW_YORK.replace("11.7", "9999")] {
            assert!(Forecast::parse(body.as_bytes(), at).is_err(), "{body:?}");
        }
    }

    #[test]
    fn a_forecast_answers_for_fifteen_minutes() {
        let at = Timestamp::from_second(1_793_000_000).unwrap();
        let forecast = Forecast::parse(NEW_YORK.as_bytes(), at).unwrap();
        assert!(forecast.is_fresh(Timestamp::from_second(at.as_second() + FRESH_FOR_SECONDS - 1).unwrap()));
        assert!(!forecast.is_fresh(Timestamp::from_second(at.as_second() + FRESH_FOR_SECONDS).unwrap()));
    }

    #[test]
    fn an_ambiguous_city_is_read_where_the_mac_is() {
        let us = crate::answers::tests::env_at("2026-10-27T10:00:00[America/New_York]");
        assert_eq!(parse("weather in cambridge", &us).unwrap().city.admin1, "MA");
        let uk = crate::answers::tests::env_at("2026-10-27T10:00:00[Europe/London]");
        assert_eq!(parse("weather in cambridge", &uk).unwrap().city.country, "GB");
    }

    #[test]
    fn a_forecast_fetched_in_the_future_is_not_fresh() {
        let at = Timestamp::from_second(1_793_000_000).unwrap();
        let forecast = Forecast::parse(NEW_YORK.as_bytes(), at).unwrap();
        assert!(!forecast.is_fresh(Timestamp::from_second(at.as_second() - 600).unwrap()));
    }

    #[test]
    fn the_corpora_are_large_enough_and_disjoint() {
        assert!(ALWAYS.len() >= 15 && NEVER.len() >= 25);
        for query in ALWAYS {
            assert!(!NEVER.contains(query), "{query:?} is in both");
        }
    }
}
