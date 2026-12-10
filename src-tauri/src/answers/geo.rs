//! Cities, countries and their time zones, offline — a trimmed GeoNames `cities15000`.
//!
//! ## Why bundled
//!
//! `weather in new york` and `3pm PST in Dubai` both need a city's time zone, and weather needs
//! its coordinates. A geocoding call would send the query itself off the Mac, which the design
//! forbids ("no query text ever leaves the Mac"), so the lookup is a table in the binary:
//! 12,273 places — every city of 50,000 or more, every national capital and every first-order
//! seat — in about 480 KB of tab-separated text (`data/`, built by
//! `scripts/answers/trim-geonames.py`). The file is sorted by population, so the first city of
//! a name is the most populous one: `paris` is Paris, France, and `portland` is Portland,
//! Oregon. A qualifier picks another (`paris, texas`, `portland me`).
//!
//! GeoNames is © GeoNames, CC BY 4.0 (<https://www.geonames.org/>); the credit is in the About
//! panel and `data/NOTICE`.
//!
//! ## Names are folded, not matched exactly
//!
//! [`fold`] lowers, strips Latin diacritics, drops `.` and `'`, and spells out `St`, `Mt` and
//! `Ft` — so `zurich`, `Zürich`, `sao paulo`, `St. Louis` and `saint louis` all find their city.
//! What folding cannot reach is an exonym the data does not carry (`Cologne` for Köln), and
//! [`ALIASES`] is that list, each entry asserted to resolve.

use std::collections::HashMap;
use std::sync::LazyLock;

static CITIES_TSV: &str = include_str!("data/cities.tsv");
static ZONES_TXT: &str = include_str!("data/zones.txt");
static COUNTRIES_TSV: &str = include_str!("data/countries.tsv");
static ADMIN1_TSV: &str = include_str!("data/admin1.tsv");

/// One place from the table.
#[derive(Debug, PartialEq)]
pub struct City {
    pub name: &'static str,
    /// ISO 3166 alpha-2.
    pub country: &'static str,
    /// GeoNames' first-order division code — `OR` for Oregon, `ENG` for England.
    pub admin1: &'static str,
    /// Two decimals, about a kilometre: the precision a weather request carries.
    pub lat: f64,
    pub lon: f64,
    /// IANA.
    pub zone: &'static str,
    /// Its place in the table, which is in population order: 0 is the most populous.
    pub rank: usize,
}

#[derive(Debug, PartialEq)]
pub struct Country {
    pub code: &'static str,
    pub name: &'static str,
    capital: &'static str,
}

/// Exonyms and nicknames the data does not carry, folded, to the folded name it does.
/// `every_alias_resolves_to_a_city` holds each one to a real row.
pub(crate) static ALIASES: &[(&str, &str)] = &[
    ("nyc", "new york city"),
    ("new york", "new york city"),
    ("manhattan", "new york city"),
    ("la", "los angeles"),
    ("sf", "san francisco"),
    ("dc", "washington"),
    ("washington dc", "washington"),
    ("washington d c", "washington"),
    ("vegas", "las vegas"),
    ("philly", "philadelphia"),
    ("bombay", "mumbai"),
    ("calcutta", "kolkata"),
    ("madras", "chennai"),
    ("bangalore", "bengaluru"),
    ("peking", "beijing"),
    ("canton", "guangzhou"),
    ("saigon", "ho chi minh city"),
    ("ho chi minh", "ho chi minh city"),
    ("hcmc", "ho chi minh city"),
    ("kiev", "kyiv"),
    ("cologne", "koln"),
    ("munchen", "munich"),
    ("wien", "vienna"),
    ("praha", "prague"),
    ("roma", "rome"),
    ("milano", "milan"),
    ("napoli", "naples"),
    ("firenze", "florence"),
    ("venezia", "venice"),
    ("torino", "turin"),
    ("lisboa", "lisbon"),
    ("moskva", "moscow"),
    ("warszawa", "warsaw"),
    ("geneve", "geneva"),
    ("den haag", "the hague"),
    ("brussel", "brussels"),
    ("bruxelles", "brussels"),
    ("antwerpen", "antwerp"),
    ("goteborg", "gothenburg"),
    ("kobenhavn", "copenhagen"),
    ("nurnberg", "nuremberg"),
    ("hanover", "hannover"),
    ("seville", "sevilla"),
    ("athina", "athens"),
    ("frankfurt", "frankfurt am main"),
    ("macao", "macau"),
    ("kl", "kuala lumpur"),
    ("cdmx", "mexico city"),
    ("rio", "rio de janeiro"),
    ("mecca", "makkah"),
];

/// Country names people type that are not GeoNames' own, folded, to ISO alpha-2.
static COUNTRY_ALIASES: &[(&str, &str)] = &[
    ("usa", "US"),
    ("us", "US"),
    ("america", "US"),
    ("the us", "US"),
    ("the usa", "US"),
    ("united states of america", "US"),
    ("uk", "GB"),
    ("the uk", "GB"),
    ("britain", "GB"),
    ("great britain", "GB"),
    ("england", "GB"),
    ("scotland", "GB"),
    ("wales", "GB"),
    ("uae", "AE"),
    ("the uae", "AE"),
    ("emirates", "AE"),
    ("ksa", "SA"),
    ("saudi", "SA"),
    ("korea", "KR"),
    ("holland", "NL"),
    ("netherlands", "NL"),
    ("czech republic", "CZ"),
    ("turkiye", "TR"),
    ("burma", "MM"),
    ("the philippines", "PH"),
    ("cote divoire", "CI"),
    ("east timor", "TL"),
    ("swaziland", "SZ"),
];

struct Atlas {
    cities: Vec<City>,
    /// Folded name (and folded ASCII name) → indices into `cities`, most populous first.
    by_name: HashMap<String, Vec<usize>>,
    countries: Vec<Country>,
    country_by_name: HashMap<String, usize>,
    /// `US.OR` → `Oregon`.
    admin1_names: HashMap<String, &'static str>,
    /// Folded division name → `(country, code)` for every division of that name.
    admin1_by_name: HashMap<String, Vec<(&'static str, &'static str)>>,
    /// Zone → the country of its most populous city.
    zone_country: HashMap<&'static str, &'static str>,
}

static ATLAS: LazyLock<Atlas> = LazyLock::new(Atlas::load);

impl Atlas {
    fn load() -> Self {
        let zones: Vec<&'static str> = ZONES_TXT.lines().filter(|l| !l.is_empty()).collect();
        let mut cities = Vec::with_capacity(12_500);
        let mut by_name: HashMap<String, Vec<usize>> = HashMap::with_capacity(16_000);
        let mut zone_country = HashMap::new();
        for line in CITIES_TSV.lines() {
            let mut f = line.split('\t');
            let (Some(name), Some(ascii), Some(country), Some(admin1), Some(lat), Some(lon), Some(zone)) =
                (f.next(), f.next(), f.next(), f.next(), f.next(), f.next(), f.next())
            else {
                continue;
            };
            let (Ok(lat), Ok(lon), Some(zone)) = (
                lat.parse::<f64>(),
                lon.parse::<f64>(),
                zone.parse::<usize>().ok().and_then(|i| zones.get(i).copied()),
            ) else {
                continue;
            };
            let index = cities.len();
            for key in [fold(name), fold(ascii)] {
                if key.is_empty() {
                    continue;
                }
                let entry = by_name.entry(key).or_default();
                if entry.last() != Some(&index) {
                    entry.push(index);
                }
            }
            zone_country.entry(zone).or_insert(country);
            cities.push(City { name, country, admin1, lat, lon, zone, rank: index });
        }

        let mut countries = Vec::with_capacity(260);
        let mut country_by_name = HashMap::new();
        for line in COUNTRIES_TSV.lines() {
            let mut f = line.split('\t');
            let (Some(code), Some(name), capital) = (f.next(), f.next(), f.next().unwrap_or("")) else {
                continue;
            };
            country_by_name.insert(fold(name), countries.len());
            countries.push(Country { code, name, capital });
        }
        for (alias, code) in COUNTRY_ALIASES {
            if let Some(at) = countries.iter().position(|c| c.code == *code) {
                country_by_name.entry((*alias).to_owned()).or_insert(at);
            }
        }

        let mut admin1_names = HashMap::new();
        let mut admin1_by_name: HashMap<String, Vec<(&'static str, &'static str)>> = HashMap::new();
        for line in ADMIN1_TSV.lines() {
            let Some((key, name)) = line.split_once('\t') else {
                continue;
            };
            let Some((country, code)) = key.split_once('.') else {
                continue;
            };
            admin1_names.insert(key.to_owned(), name);
            admin1_by_name.entry(fold(name)).or_default().push((country, code));
        }

        Self { cities, by_name, countries, country_by_name, admin1_names, admin1_by_name, zone_country }
    }

    fn named(&self, folded: &str) -> &[usize] {
        let canonical = ALIASES
            .iter()
            .find(|(alias, _)| *alias == folded)
            .map_or(folded, |(_, canonical)| canonical);
        self.by_name.get(canonical).map_or(&[], Vec::as_slice)
    }

    fn country(&self, folded: &str) -> Option<&Country> {
        self.country_by_name.get(folded).map(|&i| &self.countries[i])
    }

    /// Whether `qualifier` (folded) names this city's country or first-order division —
    /// `france`, `fr`, `oregon`, `or`, `uk`.
    fn qualifies(&self, city: &City, qualifier: &str) -> bool {
        if self.country(qualifier).is_some_and(|c| c.code == city.country) {
            return true;
        }
        let code_length = qualifier.len() <= 3 && !qualifier.contains(' ');
        if code_length
            && (qualifier.eq_ignore_ascii_case(city.country) || qualifier.eq_ignore_ascii_case(city.admin1))
        {
            return true;
        }
        self.admin1_by_name
            .get(qualifier)
            .is_some_and(|divisions| divisions.iter().any(|&(c, a)| c == city.country && a == city.admin1))
    }
}

/// Index the table now — at launch, on a thread of its own — rather than on the first query that
/// needs it.
pub fn warm() {
    LazyLock::force(&ATLAS);
}

/// The city `text` names, most populous first, with an optional qualifier after a comma or as
/// the last one to three words: `paris`, `paris, texas`, `portland me`, `london ontario`.
pub fn city(text: &str) -> Option<&'static City> {
    let atlas = &*ATLAS;
    if let Some((name, qualifier)) = text.split_once(',') {
        let (name, qualifier) = (fold(name), fold(qualifier));
        return atlas
            .named(&name)
            .iter()
            .map(|&i| &atlas.cities[i])
            .find(|city| atlas.qualifies(city, &qualifier));
    }
    let folded = fold(text);
    if folded.is_empty() {
        return None;
    }
    if let Some(&first) = atlas.named(&folded).first() {
        return Some(&atlas.cities[first]);
    }
    // `portland maine`, `san jose costa rica`: the longest name that leaves a qualifier.
    let words: Vec<&str> = folded.split(' ').collect();
    for qualifier_words in 1..=3.min(words.len().saturating_sub(1)) {
        let (name, qualifier) = words.split_at(words.len() - qualifier_words);
        let (name, qualifier) = (name.join(" "), qualifier.join(" "));
        if let Some(city) = atlas
            .named(&name)
            .iter()
            .map(|&i| &atlas.cities[i])
            .find(|city| atlas.qualifies(city, &qualifier))
        {
            return Some(city);
        }
    }
    None
}

/// What a place name was read as.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Found {
    City(&'static City),
    /// A country, read at its capital.
    Country(&'static Country, &'static City),
    /// A first-order division — a US state, an Australian state — read at its largest city.
    Division { name: &'static str, country: &'static str, largest: &'static City },
}

/// A place name read, and whether the reading was a choice the row should name.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reading {
    pub found: Found,
    /// Other places answer to this name, and this one was not simply the great city of it.
    pub chosen: bool,
}

/// Cities ranked above this (the table is in population order) are kept over a namesake in the
/// Mac's region: a Canadian asking the time in London means London, England, not Ontario.
const GREAT_CITY_RANK: usize = 200;

/// Names whose reading in one region is a place of another name: to an American, Jersey is New
/// Jersey. `(folded name, region, folded division name)`.
static REGIONAL: &[(&str, &str, &str)] = &[("jersey", "US", "new jersey")];

/// The place `text` names — a city, a country or a first-order division — read where the Mac is
/// when the name is shared (the re-check, 2026-10-27): Georgia is the US state to a Mac in the
/// US and the country elsewhere; Victoria is the Australian state in Australia and the city in
/// Canada; Cambridge is in Massachusetts to an American. A great city of the name is kept
/// whoever asks. Qualified forms (`portland, maine`) go through [`city`].
pub fn place(text: &str, region: Option<&str>) -> Option<Reading> {
    let atlas = &*ATLAS;
    let folded = fold(text);
    if folded.is_empty() {
        return None;
    }
    if let Some(region) = region {
        if let Some((_, _, local)) = REGIONAL.iter().find(|(name, r, _)| *name == folded && *r == region) {
            if let Some(found) = division_named(atlas, local, Some(region)) {
                return Some(Reading { found, chosen: true });
            }
        }
    }
    let cities = atlas.named(&folded);
    let country = atlas.country(&folded);
    let divisions = atlas.admin1_by_name.get(&folded).map_or(0, Vec::len);
    let mut countries_of_cities: Vec<&str> = cities.iter().map(|&i| atlas.cities[i].country).collect();
    countries_of_cities.dedup();
    let several = countries_of_cities.len() + usize::from(country.is_some()) + divisions > 1;
    let great = cities.first().is_some_and(|&i| i < GREAT_CITY_RANK);
    if let (Some(region), false) = (region, great) {
        if let Some(&i) = cities.iter().find(|&&i| atlas.cities[i].country == region) {
            return Some(Reading { found: Found::City(&atlas.cities[i]), chosen: several });
        }
        if let Some(found) = division_named(atlas, &folded, Some(region)) {
            return Some(Reading { found, chosen: several });
        }
    }
    if let Some(&i) = cities.first() {
        return Some(Reading { found: Found::City(&atlas.cities[i]), chosen: several && !great });
    }
    if let Some(country) = country {
        if let Some(capital) = capital(country) {
            return Some(Reading { found: Found::Country(country, capital), chosen: several });
        }
    }
    if let Some(found) = division_named(atlas, &folded, None) {
        return Some(Reading { found, chosen: several });
    }
    city(text).map(|city| Reading { found: Found::City(city), chosen: false })
}

/// The city `text` names, read where the Mac is when the name is shared — [`place`]'s rule, for
/// a grammar that wants a city and nothing else (weather).
pub fn city_in(text: &str, region: Option<&str>) -> Option<&'static City> {
    let atlas = &*ATLAS;
    let cities = atlas.named(&fold(text));
    let great = cities.first().is_some_and(|&i| i < GREAT_CITY_RANK);
    let local = region
        .filter(|_| !great)
        .and_then(|region| cities.iter().find(|&&i| atlas.cities[i].country == region));
    match local.or(cities.first()) {
        Some(&i) => Some(&atlas.cities[i]),
        None => city(text),
    }
}

/// Whether `text`, read as `city`, could be the start of the name of a more populous city still
/// being typed — `san` (a city in Mali) on the way to San Francisco, `la` on the way to Lagos,
/// `man` to Manila. A forecast is fetched for such a name only on ↵ (the re-check, 2026-10-27).
/// The same city under a longer name (`new york` → New York City) is not another city.
pub fn may_be_the_start_of_a_greater_city(text: &str, city: &City) -> bool {
    let atlas = &*ATLAS;
    let typed = fold(text);
    !typed.is_empty()
        && atlas.by_name.iter().any(|(name, indices)| {
            name.len() > typed.len()
                && name.starts_with(&typed)
                && indices.first().is_some_and(|&i| i < city.rank)
        })
}

/// The division named `folded`, in `region` if given, read at its largest city.
fn division_named(atlas: &'static Atlas, folded: &str, region: Option<&str>) -> Option<Found> {
    let divisions = atlas.admin1_by_name.get(folded)?;
    atlas.cities.iter().find_map(|city| {
        divisions
            .iter()
            .filter(|&&(c, _)| region.is_none_or(|r| r == c))
            .find(|&&(c, a)| c == city.country && a == city.admin1)
            .and_then(|&(c, a)| {
                atlas.admin1_names.get(&format!("{c}.{a}")).map(|name| Found::Division { name, country: c, largest: city })
            })
    })
}

/// The country `text` names — GeoNames' name or a common one (`usa`, `uk`, `uae`).
pub fn country(text: &str) -> Option<&'static Country> {
    ATLAS.country(&fold(text))
}

/// A country's capital, or failing that its most populous city — the place "time in <country>"
/// is read as.
pub fn capital(country: &Country) -> Option<&'static City> {
    let atlas = &*ATLAS;
    let wanted = fold(country.capital);
    atlas
        .named(&wanted)
        .iter()
        .map(|&i| &atlas.cities[i])
        .find(|city| city.country == country.code)
        .or_else(|| atlas.cities.iter().find(|city| city.country == country.code))
}

/// The country of a zone's most populous city: `Asia/Dubai` → `AE`.
pub fn country_of_zone(zone: &str) -> Option<&'static str> {
    ATLAS.zone_country.get(zone).copied()
}

/// How many zones the table's cities in `code` use — more than one is why "time in the US"
/// has to say which.
pub fn zones_in(code: &str) -> usize {
    let mut zones: Vec<&str> = ATLAS
        .cities
        .iter()
        .filter(|c| c.country == code)
        .map(|c| c.zone)
        .collect();
    zones.sort_unstable();
    zones.dedup();
    zones.len()
}

/// A country's name from its code.
pub fn country_name(code: &str) -> Option<&'static str> {
    ATLAS.countries.iter().find(|c| c.code == code).map(|c| c.name)
}

/// How a city is named on a row: `Portland, Oregon` where a state is how people say it (the
/// US, Canada, Australia), `Paris, France` elsewhere, and `Singapore` for a city that is its
/// own country.
pub fn label(city: &City) -> String {
    let atlas = &*ATLAS;
    let country = country_name(city.country).unwrap_or(city.country);
    if matches!(city.country, "US" | "CA" | "AU") {
        if let Some(state) = atlas.admin1_names.get(&format!("{}.{}", city.country, city.admin1)) {
            if *state != city.name {
                return format!("{}, {state}", city.name);
            }
        }
    }
    if fold(country) == fold(city.name) {
        return city.name.to_owned();
    }
    format!("{}, {country}", city.name)
}

/// `Zürich` → `zurich`, `St. Louis` → `saint louis`, `Ho-Chi-Minh` → `ho chi minh`.
///
/// Lowercase; Latin diacritics stripped; `.` `'` `’` dropped; every other separator one space;
/// `st`/`ste`/`mt`/`ft` spelled out, because GeoNames writes `Saint Petersburg` and `St. Louis`
/// and people type either for both. A script with no ASCII form is kept as it is, lowered, so a
/// name typed in it still matches itself.
pub fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for c in text.chars().flat_map(char::to_lowercase) {
        let mapped: Option<&str> = match c {
            '.' | '\'' | '’' | 'ʻ' | 'ʼ' => continue,
            c if c.is_whitespace() || matches!(c, '-' | '_' | ',' | '/' | '(' | ')') => {
                pending_space = !out.is_empty();
                continue;
            }
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => Some("a"),
            'æ' => Some("ae"),
            'ç' | 'ć' | 'č' | 'ĉ' => Some("c"),
            'ď' | 'đ' | 'ð' => Some("d"),
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' => Some("e"),
            'ğ' | 'ġ' => Some("g"),
            'ħ' => Some("h"),
            'ì' | 'í' | 'î' | 'ï' | 'ī' | 'į' | 'ı' => Some("i"),
            'ķ' => Some("k"),
            'ł' | 'ľ' | 'ļ' => Some("l"),
            'ñ' | 'ń' | 'ň' | 'ņ' => Some("n"),
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' => Some("o"),
            'œ' => Some("oe"),
            'ř' | 'ŕ' => Some("r"),
            'ś' | 'š' | 'ş' | 'ș' => Some("s"),
            'ß' => Some("ss"),
            'ť' | 'ţ' | 'ț' => Some("t"),
            'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' | 'ų' => Some("u"),
            'ý' | 'ÿ' => Some("y"),
            'ź' | 'ż' | 'ž' => Some("z"),
            'þ' => Some("th"),
            _ => None,
        };
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        match mapped {
            Some(ascii) => out.push_str(ascii),
            None => out.push(c),
        }
    }
    if !out.contains(' ') && !matches!(out.as_str(), "st" | "ste" | "mt" | "ft") {
        return out;
    }
    out.split(' ')
        .map(|word| match word {
            "st" => "saint",
            "ste" => "sainte",
            "mt" => "mount",
            "ft" => "fort",
            other => other,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_line_of_the_bundled_table_parses() {
        // A line that does not parse is a city that silently is not there. The counts are the
        // generator's own (`trim-geonames.py` printed 12,273 cities and 347 zones).
        assert_eq!(ATLAS.cities.len(), CITIES_TSV.lines().count());
        assert!(ATLAS.cities.len() > 12_000, "{} cities", ATLAS.cities.len());
        assert_eq!(ATLAS.countries.len(), COUNTRIES_TSV.lines().count());
        assert!(ZONES_TXT.lines().count() > 300);
    }

    #[test]
    fn building_the_city_index_cold_takes_a_bounded_time() {
        // The cold half of the latency budget, measured on every run: the first keystroke that
        // needs a city builds the index (the app builds it at launch, `warm`, so in practice it
        // never does). Debug profile on a shared builder, so the bound is generous; what it
        // catches is the index growing a cost it should not have.
        let started = std::time::Instant::now();
        let atlas = Atlas::load();
        let took = started.elapsed();
        println!("the city index took {took:?} to build ({} cities)", atlas.cities.len());
        assert!(took < std::time::Duration::from_millis(300), "{took:?}");
    }

    #[test]
    fn every_zone_the_table_names_is_one_this_mac_knows() {
        // A city whose zone the tz database does not have is a city with no time answer and,
        // worse, a time grammar that would refuse it for a reason nobody can see.
        let unknown: Vec<&str> = ZONES_TXT
            .lines()
            .filter(|zone| jiff::tz::TimeZone::get(zone).is_err())
            .collect();
        assert!(unknown.is_empty(), "zones the tz database does not know: {unknown:?}");
    }

    #[test]
    fn a_name_finds_its_most_populous_city() {
        for (query, name, country) in [
            ("paris", "Paris", "FR"),
            ("London", "London", "GB"),
            ("portland", "Portland", "US"),
            ("dubai", "Dubai", "AE"),
            ("new york", "New York City", "US"),
            ("NYC", "New York City", "US"),
            ("zurich", "Zürich", "CH"),
            ("Zürich", "Zürich", "CH"),
            ("sao paulo", "São Paulo", "BR"),
            ("st louis", "St. Louis", "US"),
            ("saint louis", "St. Louis", "US"),
            ("st. petersburg", "Saint Petersburg", "RU"),
            ("ho-chi-minh", "Ho Chi Minh City", "VN"),
            ("bangalore", "Bengaluru", "IN"),
            ("cologne", "Köln", "DE"),
            ("frankfurt", "Frankfurt am Main", "DE"),
            ("singapore", "Singapore", "SG"),
            ("washington dc", "Washington", "US"),
        ] {
            let city = city(query).unwrap_or_else(|| panic!("{query:?} found nothing"));
            assert_eq!((city.name, city.country), (name, country), "{query:?}");
        }
    }

    #[test]
    fn a_qualifier_picks_a_smaller_city_of_the_same_name() {
        for (query, admin1, country) in [
            ("portland, maine", "ME", "US"),
            ("portland me", "ME", "US"),
            ("springfield, il", "IL", "US"),
            ("springfield illinois", "IL", "US"),
            ("london, ontario", "08", "CA"),
            ("vancouver wa", "WA", "US"),
            ("sydney, canada", "07", "CA"),
        ] {
            let city = city(query).unwrap_or_else(|| panic!("{query:?} found nothing"));
            assert_eq!((city.admin1, city.country), (admin1, country), "{query:?}");
        }
        // A qualifier that matches nothing is no city, not the unqualified one.
        assert_eq!(city("paris, japan"), None);
    }

    #[test]
    fn words_that_are_not_places_find_nothing() {
        for query in ["", "app", "machine", "forecast", "narnia", "file", "a bottle", "today", "widget"] {
            assert_eq!(city(query), None, "{query:?}");
        }
    }

    #[test]
    fn every_alias_resolves_to_a_city() {
        for (alias, canonical) in ALIASES {
            assert_eq!(fold(alias), *alias, "{alias:?} is not folded");
            assert!(ATLAS.by_name.contains_key(*canonical), "{alias:?} → {canonical:?}, which is no city");
        }
        for (alias, code) in COUNTRY_ALIASES {
            assert_eq!(fold(alias), *alias, "{alias:?} is not folded");
            assert_eq!(country(alias).map(|c| c.code), Some(*code), "{alias:?}");
        }
    }

    #[test]
    fn countries_and_divisions_find_the_place_their_time_is_read_at() {
        assert_eq!(country("India").and_then(capital).map(|c| c.zone), Some("Asia/Kolkata"));
        assert_eq!(country("uae").and_then(capital).map(|c| c.name), Some("Abu Dhabi"));
        assert_eq!(country("japan").and_then(capital).map(|c| c.name), Some("Tokyo"));
        // Macao's capital is spelled "Macao" and its city "Macau": the fallback is the most
        // populous city, so the country still has a time.
        assert_eq!(country("macao").and_then(capital).map(|c| c.zone), Some("Asia/Macau"));
        let zone_of = |text: &str| match place(text, None).map(|r| r.found) {
            Some(Found::Division { largest, .. }) => Some(largest.zone),
            _ => None,
        };
        assert_eq!(zone_of("california"), Some("America/Los_Angeles"));
        assert_eq!(zone_of("texas"), Some("America/Chicago"));
        assert!(zones_in("US") > 4 && zones_in("AE") == 1);
    }

    #[test]
    fn a_zone_s_country_is_its_largest_city_s() {
        assert_eq!(country_of_zone("Asia/Dubai"), Some("AE"));
        assert_eq!(country_of_zone("America/New_York"), Some("US"));
        assert_eq!(country_of_zone("Europe/London"), Some("GB"));
        assert_eq!(country_of_zone("Asia/Kolkata"), Some("IN"));
        assert_eq!(country_of_zone("Nowhere/Else"), None);
    }

    #[test]
    fn a_city_is_labelled_the_way_people_say_it() {
        assert_eq!(label(city("portland").unwrap()), "Portland, Oregon");
        assert_eq!(label(city("paris").unwrap()), "Paris, France");
        assert_eq!(label(city("singapore").unwrap()), "Singapore");
        assert_eq!(label(city("dubai").unwrap()), "Dubai, United Arab Emirates");
    }

    #[test]
    fn folding_reaches_the_ascii_a_user_types() {
        assert_eq!(fold("Zürich"), "zurich");
        assert_eq!(fold("  São   Paulo "), "sao paulo");
        assert_eq!(fold("St. Louis"), "saint louis");
        assert_eq!(fold("Ft. Worth"), "fort worth");
        assert_eq!(fold("Kraków"), "krakow");
        assert_eq!(fold("Malmö"), "malmo");
        assert_eq!(fold("Ho-Chi-Minh"), "ho chi minh");
        assert_eq!(fold("O'Fallon"), "ofallon");
        assert_eq!(fold("東京"), "東京");
    }

    #[test]
    fn coordinates_are_rounded_to_a_kilometre() {
        // The precision a weather request carries off the Mac, by construction of the table.
        for city in ATLAS.cities.iter().take(500) {
            assert_eq!((city.lat * 100.0).round() / 100.0, city.lat, "{}", city.name);
            assert_eq!((city.lon * 100.0).round() / 100.0, city.lon, "{}", city.name);
        }
    }
}
