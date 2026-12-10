//! Currency: `100 USD to AED`, `€50 in gbp`, `1,000 rupees to dollars`, `aed 250 in usd`.
//!
//! ## The grammar
//!
//! `<amount> <currency> in|to|into|as <currency>`, where a currency is an ISO 4217 code that
//! Frankfurter publishes, a symbol (`$`, `€`, `£`, `¥`, `₹`, `C$` …) before or after the amount,
//! or a name (`dollars`, `euros`, `dirhams`, `swiss francs`). **Both sides must be currencies and
//! there must be an amount.** That is the whole defence against hijacking: `aed invoice`,
//! `usd to aed`, `100 usd`, `$100` and `100 dollars to donuts` all fail one of the three, and
//! `50 pounds in kg` never gets here because calc answers it first as a mass.
//!
//! ## Names and symbols that mean several currencies
//!
//! `$` is a dozen dollars; "rupees", "dinars", "pesos" and "krona" are several each; `¥` is
//! yen and yuan. Each is read by where the Mac is ([`Env::region`]) — `$` in Toronto is CAD —
//! with the most-used one as the default, and an ambiguous reading names itself in the subtitle
//! ("$ read as USD"), because a conversion from the wrong dollar is a confident wrong answer.
//!
//! ## No network here
//!
//! [`parse`] is pure and decides only what was asked. Whether there is a rate to answer with,
//! and from which day, is [`super::live`]'s business; [`resolve`] turns a [`RateTable`] into
//! the row.

use super::rates::{RateTable, Unconvertible};
use super::{money, normalise, Answer, AnswerKind, Env};

/// A conversion the grammar understood.
#[derive(Debug, Clone, PartialEq)]
pub struct Conversion {
    pub amount: f64,
    pub from: &'static str,
    pub to: &'static str,
    /// How an ambiguous symbol or name was read: `$ read as USD`.
    pub notes: Vec<String>,
}

/// The ISO codes Frankfurter's v2 table carried on 2026-10-27, so a code is recognised with
/// live answers off (to offer them) and before the first table has arrived.
pub(crate) static CODES: &[&str] = &[
    "AED", "AFN", "ALL", "AMD", "ANG", "AOA", "ARS", "AUD", "AWG", "AZN", "BAM", "BBD", "BCH",
    "BDT", "BHD", "BIF", "BMD", "BND", "BOB", "BRL", "BSD", "BTC", "BTN", "BWP", "BYN", "BZD",
    "CAD", "CDF", "CHF", "CLP", "CMD", "CNH", "CNY", "COP", "CRC", "CUP", "CVE", "CZK", "DJF",
    "DKK", "DOP", "DZD", "EGP", "ERN", "ETB", "ETH", "EUR", "FJD", "FKP", "GBP", "GEL", "GGP",
    "GHS", "GIP", "GMD", "GNF", "GTQ", "GYD", "HKD", "HNL", "HTG", "HUF", "IDR", "ILS", "IMP",
    "INR", "IQD", "IRR", "ISK", "JEP", "JMD", "JOD", "JPY", "KES", "KGS", "KHR", "KMF", "KPW",
    "KRW", "KWD", "KYD", "KZT", "LAK", "LBP", "LKR", "LRD", "LSL", "LTC", "LYD", "MAD", "MDL",
    "MGA", "MKD", "MMK", "MNT", "MOP", "MRU", "MUR", "MVR", "MWK", "MXN", "MYR", "MZN", "NAD",
    "NGN", "NIO", "NOK", "NPR", "NZD", "OMR", "PAB", "PEN", "PGK", "PHP", "PKR", "PLN", "PYG",
    "QAR", "RON", "RSD", "RUB", "RWF", "SAR", "SBD", "SCR", "SDG", "SEK", "SGD", "SHP", "SLE",
    "SOS", "SRD", "SSP", "STN", "SVC", "SYP", "SZL", "THB", "TJS", "TMT", "TND", "TOP", "TRY",
    "TTD", "TWD", "TZS", "UAH", "UGX", "USD", "UYU", "UZS", "VES", "VND", "VUV", "WST", "XAF",
    "XAG", "XAU", "XCD", "XCG", "XDR", "XOF", "XPD", "XPF", "XPT", "XRP", "YER", "ZAR", "ZMW",
    "ZWG",
];

/// `(what is typed, the readings by region, the default)`. Symbols, then names; lowercase.
type Name = (&'static [&'static str], &'static [(&'static [&'static str], &'static str)], &'static str);

static NAMES: &[Name] = &[
    // Symbols.
    (&["$"], DOLLARS, "USD"),
    (&["us$"], &[], "USD"),
    (&["c$", "ca$", "can$"], &[], "CAD"),
    (&["a$", "au$"], &[], "AUD"),
    (&["nz$"], &[], "NZD"),
    (&["s$"], &[], "SGD"),
    (&["hk$"], &[], "HKD"),
    (&["nt$"], &[], "TWD"),
    (&["r$"], &[], "BRL"),
    (&["mx$"], &[], "MXN"),
    (&["€"], &[], "EUR"),
    (&["£"], &[], "GBP"),
    (&["¥"], &[(&["CN"], "CNY")], "JPY"),
    (&["cn¥", "rmb¥"], &[], "CNY"),
    (&["jp¥"], &[], "JPY"),
    (&["₹", "rs", "rs."], RUPEES, "INR"),
    (&["₩"], &[], "KRW"),
    (&["₽"], &[], "RUB"),
    (&["₺"], &[], "TRY"),
    (&["₪"], &[], "ILS"),
    (&["฿"], &[], "THB"),
    (&["₱"], &[], "PHP"),
    (&["₫"], &[], "VND"),
    (&["₦"], &[], "NGN"),
    (&["₴"], &[], "UAH"),
    (&["₿"], &[], "BTC"),
    (&["zł"], &[], "PLN"),
    // Names, singular and plural.
    (&["dollar", "dollars", "bucks"], DOLLARS, "USD"),
    (&["us dollar", "us dollars", "american dollars"], &[], "USD"),
    (&["canadian dollar", "canadian dollars"], &[], "CAD"),
    (&["australian dollar", "australian dollars", "aussie dollars"], &[], "AUD"),
    (&["new zealand dollar", "new zealand dollars"], &[], "NZD"),
    (&["singapore dollar", "singapore dollars"], &[], "SGD"),
    (&["hong kong dollar", "hong kong dollars"], &[], "HKD"),
    (&["euro", "euros"], &[], "EUR"),
    (&["pound", "pounds", "quid", "sterling", "pounds sterling", "british pounds"], &[(&["EG"], "EGP")], "GBP"),
    (&["egyptian pound", "egyptian pounds"], &[], "EGP"),
    (&["yen", "japanese yen"], &[], "JPY"),
    (&["yuan", "renminbi", "rmb", "chinese yuan"], &[], "CNY"),
    (&["rupee", "rupees"], RUPEES, "INR"),
    (&["indian rupee", "indian rupees"], &[], "INR"),
    (&["pakistani rupee", "pakistani rupees"], &[], "PKR"),
    (&["sri lankan rupee", "sri lankan rupees"], &[], "LKR"),
    (&["nepalese rupee", "nepalese rupees"], &[], "NPR"),
    (&["dirham", "dirhams", "dhs"], &[(&["MA"], "MAD")], "AED"),
    (&["moroccan dirham", "moroccan dirhams"], &[], "MAD"),
    (&["riyal", "riyals", "rial", "rials"], RIYALS, "SAR"),
    (&["saudi riyal", "saudi riyals"], &[], "SAR"),
    (&["qatari riyal", "qatari riyals"], &[], "QAR"),
    (&["omani rial", "omani rials"], &[], "OMR"),
    (&["dinar", "dinars"], DINARS, "KWD"),
    (&["kuwaiti dinar", "kuwaiti dinars"], &[], "KWD"),
    (&["bahraini dinar", "bahraini dinars"], &[], "BHD"),
    (&["jordanian dinar", "jordanian dinars"], &[], "JOD"),
    // Francs are a dozen currencies: read by where the Mac is, and named on the row either way.
    (&["franc", "francs"], FRANCS, "CHF"),
    (&["swiss franc", "swiss francs"], &[], "CHF"),
    (&["cfa franc", "cfa francs"], &[(&["CM", "CF", "TD", "CG", "GQ", "GA"], "XAF")], "XOF"),
    (&["peso", "pesos"], PESOS, "MXN"),
    (&["mexican peso", "mexican pesos"], &[], "MXN"),
    (&["argentine peso", "argentine pesos"], &[], "ARS"),
    (&["philippine peso", "philippine pesos"], &[], "PHP"),
    (&["won", "korean won"], &[], "KRW"),
    (&["real", "reais", "brazilian real"], &[], "BRL"),
    (&["rand"], &[], "ZAR"),
    (&["baht"], &[], "THB"),
    (&["ringgit"], &[], "MYR"),
    (&["lira", "lire", "turkish lira"], &[], "TRY"),
    (&["ruble", "rubles", "rouble", "roubles"], &[], "RUB"),
    (&["zloty", "zlotys", "złoty"], &[], "PLN"),
    (&["krona", "kronor"], &[(&["IS"], "ISK")], "SEK"),
    (&["krone", "kroner"], &[(&["DK"], "DKK")], "NOK"),
    (&["shekel", "shekels"], &[], "ILS"),
    (&["naira"], &[], "NGN"),
    (&["shilling", "shillings"], &[(&["UG"], "UGX"), (&["TZ"], "TZS")], "KES"),
    (&["forint"], &[], "HUF"),
    (&["koruna"], &[], "CZK"),
    (&["rupiah"], &[], "IDR"),
    (&["bitcoin", "bitcoins"], &[], "BTC"),
];

const DOLLARS: &[(&[&str], &str)] = &[
    (&["CA"], "CAD"),
    (&["AU"], "AUD"),
    (&["NZ"], "NZD"),
    (&["SG"], "SGD"),
    (&["HK"], "HKD"),
    (&["TW"], "TWD"),
    (&["JM"], "JMD"),
    (&["TT"], "TTD"),
    (&["BS"], "BSD"),
    (&["FJ"], "FJD"),
];
const FRANCS: &[(&[&str], &str)] = &[
    (&["SN", "CI", "ML", "BF", "NE", "TG", "BJ", "GW"], "XOF"),
    (&["CM", "CF", "TD", "CG", "GQ", "GA"], "XAF"),
    (&["GN"], "GNF"),
    (&["RW"], "RWF"),
    (&["BI"], "BIF"),
    (&["DJ"], "DJF"),
    (&["KM"], "KMF"),
    (&["CD"], "CDF"),
    (&["PF", "NC", "WF"], "XPF"),
];
const RUPEES: &[(&[&str], &str)] = &[(&["PK"], "PKR"), (&["LK"], "LKR"), (&["NP"], "NPR"), (&["MU"], "MUR"), (&["SC"], "SCR")];
const RIYALS: &[(&[&str], &str)] = &[(&["QA"], "QAR"), (&["OM"], "OMR"), (&["YE"], "YER"), (&["IR"], "IRR")];
const DINARS: &[(&[&str], &str)] = &[
    (&["BH"], "BHD"),
    (&["JO"], "JOD"),
    (&["IQ"], "IQD"),
    (&["RS"], "RSD"),
    (&["DZ"], "DZD"),
    (&["TN"], "TND"),
    (&["LY"], "LYD"),
];
const PESOS: &[(&[&str], &str)] = &[
    (&["AR"], "ARS"),
    (&["CL"], "CLP"),
    (&["CO"], "COP"),
    (&["PH"], "PHP"),
    (&["UY"], "UYU"),
    (&["DO"], "DOP"),
    (&["CU"], "CUP"),
];

/// What separates the amount from the currency wanted.
const SEPARATORS: &[&str] = &[" in ", " to ", " into ", " as ", " -> ", " → ", "->", "→"];

/// The conversion `query` asks for, or `None`.
pub fn parse(query: &str, env: &Env) -> Option<Conversion> {
    let q = normalise(query);
    if q.len() > super::MAX_QUERY_BYTES {
        return None;
    }
    let (left, right) = split_last(&q)?;
    let (to, to_note) = currency(right.trim(), env)?;
    let (amount, from, from_note) = amount_and_currency(left.trim(), env)?;
    Some(Conversion { amount, from, to, notes: from_note.into_iter().chain(to_note).collect() })
}

fn split_last(q: &str) -> Option<(&str, &str)> {
    let (at, len) = SEPARATORS
        .iter()
        .filter_map(|s| q.rfind(s).map(|at| (at, s.len())))
        .max_by_key(|&(at, len)| (at, len))?;
    Some((&q[..at], &q[at + len..]))
}

/// `100 usd`, `100usd`, `$100`, `100$`, `us$ 100`, `aed 250`, `1,000 swiss francs`.
fn amount_and_currency(text: &str, env: &Env) -> Option<(f64, &'static str, Option<String>)> {
    let starts_with_amount = text.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '.' | '-' | '('));
    let (amount, unit) = if starts_with_amount {
        // The amount runs while the characters are ones an amount is made of.
        let end = text
            .char_indices()
            .find(|&(_, c)| !(c.is_ascii_digit() || matches!(c, '.' | ',' | '-' | '+' | '*' | '/' | '^' | '(' | ')' | ' ')))
            .map_or(text.len(), |(i, _)| i);
        (&text[..end], &text[end..])
    } else {
        // The currency runs until the first digit or space.
        let end = text
            .char_indices()
            .find(|&(_, c)| c.is_ascii_digit() || c == ' ')
            .map_or(text.len(), |(i, _)| i);
        (&text[end..], &text[..end])
    };
    let (code, note) = currency(unit.trim(), env)?;
    let amount = crate::actions::calc::value_of(amount.trim())?;
    Some((amount, code, note))
}

/// The currency `text` names, and a note when the reading was a choice.
fn currency(text: &str, env: &Env) -> Option<(&'static str, Option<String>)> {
    if text.is_empty() || text.len() > 32 {
        return None;
    }
    if text.len() == 3 && text.bytes().all(|b| b.is_ascii_alphabetic()) {
        let upper = text.to_ascii_uppercase();
        if let Some(code) = CODES.iter().find(|code| **code == upper) {
            return Some((code, None));
        }
    }
    let (_, by_region, default) = NAMES.iter().find(|(typed, _, _)| typed.contains(&text))?;
    let regional = by_region
        .iter()
        .find(|(regions, _)| env.region().is_some_and(|r| regions.contains(&r)))
        .map(|&(_, code)| code);
    let code = regional.unwrap_or(default);
    let note = (!by_region.is_empty()).then(|| format!("{text} read as {code}"));
    Some((code, note))
}

/// How many decimals an amount of `code` is written with.
fn decimals(code: &str) -> usize {
    const NONE: &[&str] = &["JPY", "KRW", "VND", "CLP", "ISK", "UGX", "XAF", "XOF", "KMF", "PYG", "RWF", "VUV", "GNF", "DJF", "BIF", "XPF"];
    const THREE: &[&str] = &["KWD", "BHD", "OMR", "JOD", "TND", "LYD", "IQD"];
    if NONE.contains(&code) {
        0
    } else if THREE.contains(&code) {
        3
    } else {
        2
    }
}

/// `(the row, the paste)` for an amount of `code`.
fn amount_text(value: f64, code: &str) -> (String, String) {
    match decimals(code) {
        2 => money(value),
        places => {
            if value != 0.0 && value.abs() < 1.0 {
                return money(value);
            }
            let fixed = format!("{value:.places$}");
            (crate::actions::calc::group(&fixed), fixed)
        }
    }
}

/// `100 USD → AED`: the amount as calc would show it, not padded to the currency's decimals —
/// it is the user's number read back, not an answer.
fn expression(c: &Conversion) -> String {
    let (shown, _) = crate::actions::calc::render_number(c.amount);
    format!("{shown} {} → {}", c.from, c.to)
}

/// The row, from a rate table — the conversion, or a row saying why there is none: no rate for a
/// code Frankfurter stopped publishing, or an answer too large to hold.
pub fn resolve(c: &Conversion, rates: &RateTable, extra: Option<&str>) -> Answer {
    let (value, unit, date) = match rates.convert(c.amount, c.from, c.to) {
        Ok(converted) => converted,
        Err(Unconvertible::NoRate(code)) => return missing(c, &code),
        Err(Unconvertible::TooLarge) => return too_large(c),
    };
    let (text, paste) = amount_text(value, c.to);
    // How a symbol or name was read, and a refresh that failed, lead: the row truncates from the
    // end, and a disclosure that is cut off is not made (the re-check, 2026-10-27).
    let mut subtitle: Vec<String> = c.notes.clone();
    subtitle.extend(extra.map(str::to_owned));
    subtitle.extend([
        format!("1 {} = {} {}", c.from, crate::actions::calc::significant(unit, 5), c.to),
        format!("Rates {} {} · Frankfurter", date.day(), super::time::month_short(date.month())),
    ]);
    Answer::ready(AnswerKind::Currency, expression(c), format!("{text} {}", c.to), paste, subtitle.join(" · "))
}

/// The row when the answer is beyond what a number here holds — said as that, not as a missing
/// rate.
pub fn too_large(c: &Conversion) -> Answer {
    Answer::ready(AnswerKind::Currency, expression(c), "Too large", "", "The answer is beyond the largest number Dibs can hold")
}

/// The row while live answers are off: an offer, saying exactly what turning them on fetches.
pub fn needs_live(c: &Conversion) -> Answer {
    Answer {
        needs_live: true,
        ..Answer::ready(
            AnswerKind::Currency,
            expression(c),
            "Turn on live answers",
            "",
            super::WHAT_LIVE_ANSWERS_FETCH,
        )
    }
}

/// The row while the first table is on its way.
pub fn pending(c: &Conversion) -> Answer {
    Answer {
        pending: true,
        ..Answer::ready(AnswerKind::Currency, expression(c), "…", "", "Fetching the day's rates from Frankfurter")
    }
}

/// The row when there is no table and the fetch failed — the reason on screen, not in the log.
pub fn unavailable(c: &Conversion, why: &str) -> Answer {
    Answer::ready(
        AnswerKind::Currency,
        expression(c),
        "No rates yet",
        "",
        format!("Could not reach Frankfurter: {why}. Dibs tries again in a few minutes."),
    )
}

/// The row when the table has no rate for `code` — one Frankfurter stopped publishing.
pub fn missing(c: &Conversion, code: &str) -> Answer {
    Answer::ready(
        AnswerKind::Currency,
        expression(c),
        "No rate",
        "",
        format!("Frankfurter's table has no rate for {code} today"),
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::answers::rates::{tests::sample_body, RateTable};
    use crate::answers::tests::env;

    /// `(query, (amount, from, to))`, read from a Mac in Dubai.
    pub(crate) static ALWAYS: &[(&str, (f64, &str, &str))] = &[
        ("100 USD to AED", (100.0, "USD", "AED")),
        ("100 usd to aed", (100.0, "USD", "AED")),
        ("100usd in aed", (100.0, "USD", "AED")),
        ("€50 in gbp", (50.0, "EUR", "GBP")),
        ("€ 50 in gbp", (50.0, "EUR", "GBP")),
        ("50€ to usd", (50.0, "EUR", "USD")),
        ("$100 to inr", (100.0, "USD", "INR")),
        ("£20 to $", (20.0, "GBP", "USD")),
        ("aed 250 in usd", (250.0, "AED", "USD")),
        ("1,000 rupees to dollars", (1000.0, "INR", "USD")),
        ("1000 inr to aed", (1000.0, "INR", "AED")),
        ("2.5 euros into dirhams", (2.5, "EUR", "AED")),
        ("100 swiss francs to eur", (100.0, "CHF", "EUR")),
        ("10000 yen to usd", (10000.0, "JPY", "USD")),
        ("50 pounds to euros", (50.0, "GBP", "EUR")),
        ("1 btc in usd", (1.0, "BTC", "USD")),
        ("2*50 usd to eur", (100.0, "USD", "EUR")),
        ("100 c$ to usd", (100.0, "CAD", "USD")),
        ("100 usd -> aed", (100.0, "USD", "AED")),
        ("100 USD as KWD", (100.0, "USD", "KWD")),
        ("100 kwd to usd", (100.0, "KWD", "USD")),
        ("1 usd to usd", (1.0, "USD", "USD")),
        ("1 cup to usd", (1.0, "CUP", "USD")),
    ];

    static NEVER: &[&str] = &[
        "aed invoice",
        "usd",
        "usd to aed",
        "100 usd",
        "$100",
        "€50",
        "100 dollars to donuts",
        "dollars to donuts",
        "100 to usd",
        "usd 100",
        "100 usd to",
        "100 usd to aed and eur",
        "100 xyz to usd",
        "50 pounds in kg",
        "1 cup in ml",
        "100 usd in 2026",
        "2026-09-17 usd to aed",
        "1-800-555-1234 usd to aed",
        "pay 100 usd to sam",
        "send $100 to mom",
        "100 usd to aed please",
        "the 100 usd to aed rate",
        "convert usd to aed",
        "usd/aed",
        "100 apples in usd",
        "in usd",
        "100 in",
    ];

    #[test]
    fn every_string_in_the_positive_corpus_is_understood_exactly() {
        let env = env();
        for (query, (amount, from, to)) in ALWAYS {
            let c = parse(query, &env).unwrap_or_else(|| panic!("{query:?} was not understood"));
            assert_eq!((c.amount, c.from, c.to), (*amount, *from, *to), "{query:?}");
        }
    }

    #[test]
    fn no_string_in_the_negative_corpus_is_a_conversion() {
        let env = env();
        for query in NEVER {
            assert_eq!(parse(query, &env), None, "{query:?} was claimed");
        }
    }

    #[test]
    fn francs_are_several_currencies_and_the_row_says_which() {
        // Swiss, CFA (two of them), Guinean, Rwandan, Congolese… "francs" read silently as CHF was
        // a guess passed off as an answer (the re-check, 2026-10-27).
        let dubai = env();
        let c = parse("100 francs to usd", &dubai).unwrap();
        assert_eq!((c.from, c.notes.clone()), ("CHF", vec!["francs read as CHF".to_owned()]));
        let dakar = crate::answers::tests::env_at("2026-10-27T10:00:00[Africa/Dakar]");
        assert_eq!(parse("100 francs to usd", &dakar).unwrap().from, "XOF");
        let douala = crate::answers::tests::env_at("2026-10-27T10:00:00[Africa/Douala]");
        assert_eq!(parse("100 francs to usd", &douala).unwrap().from, "XAF");
        assert!(parse("100 swiss francs to usd", &dubai).unwrap().notes.is_empty());
        assert_eq!(parse("100 cfa francs to usd", &dubai).unwrap().from, "XOF");
    }

    #[test]
    fn mass_and_volume_stay_calc_s_when_a_name_is_shared() {
        // `pounds` is a mass and a currency, `cup` a volume and the Cuban peso. calc answers the
        // unit first, so the router never asks this grammar; the router test says so whole.
        let env = env();
        assert!(matches!(crate::answers::route("50 pounds in kg", &env), Some(crate::answers::Intent::Ready(_))));
        assert!(matches!(crate::answers::route("1 cup in ml", &env), Some(crate::answers::Intent::Ready(_))));
    }

    #[test]
    fn the_demo_query_answers_with_the_rate_and_the_day_it_is_from() {
        let rates = RateTable::parse(sample_body().as_bytes(), jiff::Timestamp::now()).unwrap();
        let c = parse("100 USD to AED", &env()).unwrap();
        let answer = resolve(&c, &rates, None);
        assert_eq!(answer.expression, "100 USD → AED");
        assert_eq!(answer.text, "367.25 AED");
        assert_eq!(answer.value_to_paste, "367.25");
        assert_eq!(answer.subtitle, "1 USD = 3.6725 AED · Rates 27 Oct · Frankfurter");
        assert_eq!(answer.kind, AnswerKind::Currency);
    }

    #[test]
    fn a_dollar_is_read_by_where_the_mac_is_and_says_which() {
        let dubai = env();
        let c = parse("$100 to eur", &dubai).unwrap();
        assert_eq!(c.from, "USD");
        assert_eq!(c.notes, vec!["$ read as USD".to_owned()]);
        // The reading leads the subtitle, where truncation cannot take it.
        let rates = RateTable::parse(sample_body().as_bytes(), jiff::Timestamp::now()).unwrap();
        let row = resolve(&c, &rates, Some("could not refresh"));
        assert!(row.subtitle.starts_with("$ read as USD · could not refresh · 1 USD = "), "{}", row.subtitle);
        let toronto = crate::answers::tests::env_at("2026-10-27T10:00:00[America/Toronto]");
        assert_eq!(parse("$100 to eur", &toronto).unwrap().from, "CAD");
        assert_eq!(parse("1000 rupees to usd", &crate::answers::tests::env_at("2026-10-27T10:00:00[Asia/Karachi]")).unwrap().from, "PKR");
        // An unambiguous name needs no note.
        assert!(parse("100 euros to usd", &dubai).unwrap().notes.is_empty());
    }

    #[test]
    fn amounts_are_written_with_the_currency_s_own_decimals() {
        let rates = RateTable::parse(sample_body().as_bytes(), jiff::Timestamp::now()).unwrap();
        let env = env();
        let yen = resolve(&parse("100 usd to jpy", &env).unwrap(), &rates, None);
        assert_eq!(yen.text, "15,730 JPY");
        let dinar = resolve(&parse("100 usd to kwd", &env).unwrap(), &rates, None);
        assert_eq!(dinar.text, "30.610 KWD");
        let bitcoin = resolve(&parse("100 usd to btc", &env).unwrap(), &rates, None);
        assert_eq!(bitcoin.text, "0.001227 BTC");
        assert!(bitcoin.subtitle.contains("Rates 23 Oct"), "the older quote's day: {}", bitcoin.subtitle);
    }

    #[test]
    fn an_answer_too_large_to_hold_says_so_rather_than_that_there_is_no_rate() {
        let rates = RateTable::parse(sample_body().as_bytes(), jiff::Timestamp::now()).unwrap();
        let c = parse("2^1023 usd to inr", &env()).unwrap();
        let answer = resolve(&c, &rates, None);
        assert_eq!(answer.text, "Too large");
        assert!(answer.value_to_paste.is_empty());
        let missing = resolve(&parse("100 usd to xau", &env()).unwrap(), &rates, None);
        assert_eq!(missing.text, "No rate");
        assert!(missing.subtitle.contains("XAU"), "{}", missing.subtitle);
    }

    #[test]
    fn with_live_answers_off_the_row_is_an_offer_with_nothing_to_paste() {
        let c = parse("100 usd to aed", &env()).unwrap();
        let offer = needs_live(&c);
        assert!(offer.needs_live && !offer.pending);
        assert!(offer.value_to_paste.is_empty());
        assert_eq!(offer.subtitle, super::super::WHAT_LIVE_ANSWERS_FETCH);
        let waiting = pending(&c);
        assert!(waiting.pending && !waiting.needs_live && waiting.value_to_paste.is_empty());
    }

    #[test]
    fn every_name_reads_as_a_code_frankfurter_publishes() {
        for (typed, by_region, default) in NAMES {
            assert!(CODES.contains(default), "{typed:?} → {default}");
            for (_, code) in by_region.iter() {
                assert!(CODES.contains(code), "{typed:?} → {code}");
            }
            for t in typed.iter() {
                assert_eq!(*t, t.to_lowercase(), "{t:?} is not lowercase");
            }
        }
    }

    #[test]
    fn the_corpora_are_large_enough_and_disjoint() {
        assert!(ALWAYS.len() >= 20 && NEVER.len() >= 25, "{} / {}", ALWAYS.len(), NEVER.len());
        for (query, _) in ALWAYS {
            assert!(!NEVER.contains(query), "{query:?} is in both");
        }
    }
}
