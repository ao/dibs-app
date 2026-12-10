//! Time-zone abbreviations, and what each one is read as.
//!
//! ## Abbreviations name a zone, not an offset
//!
//! `PST` is UTC−8 by definition and almost never what it is used for: people write "3pm PST" in
//! July meaning "3pm in Los Angeles", when Los Angeles is on PDT. So every abbreviation here maps
//! to an IANA zone and the time is computed in that zone *on that day*. When what was typed and
//! what was in effect differ, the row says so — "PST read as Pacific time (PDT on that day)" —
//! because the reading is a choice, and a choice the user cannot see is one they cannot correct.
//! `GMT` and `UTC` are the exceptions: they *are* offsets, and London's summer is not GMT.
//!
//! ## Three letters, several countries
//!
//! `IST` is India, Ireland and Israel; `CST` is Chicago, China and Cuba; `AST` is Halifax and
//! Riyadh; `BST` is London and Dhaka. The reading follows where the Mac is ([`super::Env::region`]),
//! with the most-used one as the default, and an ambiguous reading always names itself in the
//! subtitle.

/// Whether an abbreviation names standard time, daylight time, or the zone as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Season {
    Standard,
    Daylight,
    Either,
}

/// One way to read an abbreviation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reading {
    /// The abbreviation as written here, uppercase: `PST`.
    pub abbreviation: &'static str,
    /// The zone it is computed in, or `None` for UTC itself.
    pub zone: Option<&'static str>,
    /// How the row names it: `Pacific time`.
    pub name: &'static str,
    pub season: Season,
    /// Whether another reading of the same letters exists, so the subtitle must name this one.
    pub ambiguous: bool,
    /// What the reading leaves out, said when it matters: Arizona keeps MST all year, so "MST in
    /// July" is two different times depending on who wrote it.
    pub aside: Option<&'static str>,
}

/// `(letters, regions that read it this way, zone, name, season)`, letters uppercase. An empty region list is the
/// default reading; a row with regions wins only where the Mac is in one of them.
type Row = (&'static str, &'static [&'static str], Option<&'static str>, &'static str, Season);

static TABLE: &[Row] = &[
    // North America.
    ("PST", &[], Some("America/Los_Angeles"), "Pacific time", Season::Standard),
    ("PDT", &[], Some("America/Los_Angeles"), "Pacific time", Season::Daylight),
    ("PT", &[], Some("America/Los_Angeles"), "Pacific time", Season::Either),
    ("PACIFIC", &[], Some("America/Los_Angeles"), "Pacific time", Season::Either),
    ("MST", &[], Some("America/Denver"), "Mountain time", Season::Standard),
    ("MDT", &[], Some("America/Denver"), "Mountain time", Season::Daylight),
    ("MT", &[], Some("America/Denver"), "Mountain time", Season::Either),
    ("MOUNTAIN", &[], Some("America/Denver"), "Mountain time", Season::Either),
    ("CST", &["CN", "TW", "HK", "MO"], Some("Asia/Shanghai"), "China Standard Time", Season::Either),
    ("CST", &["CU"], Some("America/Havana"), "Cuba time", Season::Standard),
    ("CST", &[], Some("America/Chicago"), "Central time", Season::Standard),
    ("CDT", &[], Some("America/Chicago"), "Central time", Season::Daylight),
    ("CT", &[], Some("America/Chicago"), "Central time", Season::Either),
    ("CENTRAL", &[], Some("America/Chicago"), "Central time", Season::Either),
    ("EST", &[], Some("America/New_York"), "Eastern time", Season::Standard),
    ("EDT", &[], Some("America/New_York"), "Eastern time", Season::Daylight),
    ("ET", &[], Some("America/New_York"), "Eastern time", Season::Either),
    ("EASTERN", &[], Some("America/New_York"), "Eastern time", Season::Either),
    ("AKST", &[], Some("America/Anchorage"), "Alaska time", Season::Standard),
    ("AKDT", &[], Some("America/Anchorage"), "Alaska time", Season::Daylight),
    ("HST", &[], Some("Pacific/Honolulu"), "Hawaii time", Season::Either),
    (
        "AST",
        &["SA", "KW", "IQ", "QA", "BH", "YE", "AE", "OM"],
        Some("Asia/Riyadh"),
        "Arabia Standard Time",
        Season::Either,
    ),
    ("AST", &[], Some("America/Halifax"), "Atlantic time", Season::Standard),
    ("ADT", &[], Some("America/Halifax"), "Atlantic time", Season::Daylight),
    ("NST", &[], Some("America/St_Johns"), "Newfoundland time", Season::Standard),
    ("NDT", &[], Some("America/St_Johns"), "Newfoundland time", Season::Daylight),
    ("BRT", &[], Some("America/Sao_Paulo"), "Brasília time", Season::Either),
    ("ART", &[], Some("America/Argentina/Buenos_Aires"), "Argentina time", Season::Either),
    // UTC itself.
    ("UTC", &[], None, "UTC", Season::Either),
    ("GMT", &[], None, "GMT", Season::Either),
    ("Z", &[], None, "UTC", Season::Either),
    ("ZULU", &[], None, "UTC", Season::Either),
    // Europe and Africa.
    ("BST", &["BD"], Some("Asia/Dhaka"), "Bangladesh time", Season::Either),
    ("BST", &[], Some("Europe/London"), "UK time", Season::Daylight),
    ("WET", &[], Some("Europe/Lisbon"), "Western European time", Season::Standard),
    ("WEST", &[], Some("Europe/Lisbon"), "Western European time", Season::Daylight),
    ("CET", &[], Some("Europe/Paris"), "Central European time", Season::Standard),
    ("CEST", &[], Some("Europe/Paris"), "Central European time", Season::Daylight),
    ("EET", &[], Some("Europe/Athens"), "Eastern European time", Season::Standard),
    ("EEST", &[], Some("Europe/Athens"), "Eastern European time", Season::Daylight),
    ("MSK", &[], Some("Europe/Moscow"), "Moscow time", Season::Either),
    ("TRT", &[], Some("Europe/Istanbul"), "Turkey time", Season::Either),
    ("WAT", &[], Some("Africa/Lagos"), "West Africa time", Season::Either),
    ("CAT", &[], Some("Africa/Maputo"), "Central Africa time", Season::Either),
    ("EAT", &[], Some("Africa/Nairobi"), "East Africa time", Season::Either),
    ("SAST", &[], Some("Africa/Johannesburg"), "South Africa time", Season::Either),
    // Asia and the Pacific.
    ("IST", &["IE"], Some("Europe/Dublin"), "Irish time", Season::Either),
    ("IST", &["IL", "PS"], Some("Asia/Jerusalem"), "Israel time", Season::Either),
    ("IST", &[], Some("Asia/Kolkata"), "India Standard Time", Season::Either),
    ("GST", &[], Some("Asia/Dubai"), "Gulf Standard Time", Season::Either),
    ("PKT", &[], Some("Asia/Karachi"), "Pakistan time", Season::Either),
    ("NPT", &[], Some("Asia/Kathmandu"), "Nepal time", Season::Either),
    ("ICT", &[], Some("Asia/Bangkok"), "Indochina time", Season::Either),
    ("WIB", &[], Some("Asia/Jakarta"), "Western Indonesia time", Season::Either),
    ("SGT", &[], Some("Asia/Singapore"), "Singapore time", Season::Either),
    ("MYT", &[], Some("Asia/Kuala_Lumpur"), "Malaysia time", Season::Either),
    ("PHT", &[], Some("Asia/Manila"), "Philippine time", Season::Either),
    ("HKT", &[], Some("Asia/Hong_Kong"), "Hong Kong time", Season::Either),
    ("JST", &[], Some("Asia/Tokyo"), "Japan time", Season::Either),
    ("KST", &[], Some("Asia/Seoul"), "Korea time", Season::Either),
    ("AWST", &[], Some("Australia/Perth"), "Australian Western time", Season::Either),
    ("ACST", &[], Some("Australia/Adelaide"), "Australian Central time", Season::Standard),
    ("ACDT", &[], Some("Australia/Adelaide"), "Australian Central time", Season::Daylight),
    ("AEST", &[], Some("Australia/Sydney"), "Australian Eastern time", Season::Standard),
    ("AEDT", &[], Some("Australia/Sydney"), "Australian Eastern time", Season::Daylight),
    ("AET", &[], Some("Australia/Sydney"), "Australian Eastern time", Season::Either),
    ("NZST", &[], Some("Pacific/Auckland"), "New Zealand time", Season::Standard),
    ("NZDT", &[], Some("Pacific/Auckland"), "New Zealand time", Season::Daylight),
];

/// How `letters` is read from `region`, or `None` if it is no abbreviation here.
pub fn reading(letters: &str, region: Option<&str>) -> Option<Reading> {
    let rows: Vec<&Row> = TABLE.iter().filter(|row| row.0.eq_ignore_ascii_case(letters)).collect();
    let chosen = rows
        .iter()
        .find(|row| region.is_some_and(|r| row.1.contains(&r)))
        .or_else(|| rows.iter().find(|row| row.1.is_empty()))?;
    let readings_with_other_zones = rows.iter().filter(|row| row.2 != chosen.2).count();
    Some(Reading {
        abbreviation: chosen.0,
        zone: chosen.2,
        name: chosen.3,
        season: chosen.4,
        ambiguous: readings_with_other_zones > 0,
        aside: match chosen.0 {
            "MST" => Some("Arizona stays on MST"),
            "AEST" => Some("Queensland stays on AEST"),
            _ => None,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_zone_in_the_table_is_one_the_tz_database_knows() {
        for row in TABLE {
            if let Some(zone) = row.2 {
                assert!(jiff::tz::TimeZone::get(zone).is_ok(), "{}: {zone}", row.0);
            }
        }
    }

    #[test]
    fn every_abbreviation_has_a_default_reading() {
        // A reading that only exists in some regions would be an abbreviation that works in
        // Dublin and not in Dubai, with nothing on screen to say why.
        for row in TABLE {
            assert!(reading(row.0, None).is_some(), "{} has no default", row.0);
            assert_eq!(row.0, row.0.to_ascii_uppercase(), "{} is not uppercase", row.0);
        }
    }

    #[test]
    fn an_ambiguous_abbreviation_is_read_by_where_the_mac_is_and_says_so() {
        let india = reading("ist", Some("AE")).unwrap();
        assert_eq!((india.zone, india.ambiguous), (Some("Asia/Kolkata"), true));
        assert_eq!(reading("ist", Some("IE")).unwrap().zone, Some("Europe/Dublin"));
        assert_eq!(reading("ist", Some("IL")).unwrap().zone, Some("Asia/Jerusalem"));
        assert_eq!(reading("cst", Some("US")).unwrap().zone, Some("America/Chicago"));
        assert_eq!(reading("cst", Some("CN")).unwrap().zone, Some("Asia/Shanghai"));
        assert_eq!(reading("ast", Some("SA")).unwrap().zone, Some("Asia/Riyadh"));
        assert_eq!(reading("ast", Some("CA")).unwrap().zone, Some("America/Halifax"));
        assert_eq!(reading("bst", Some("GB")).unwrap().zone, Some("Europe/London"));
        // The same letters for the same zone are not an ambiguity: `pst` and `pdt` are one.
        assert!(!reading("pst", None).unwrap().ambiguous);
        assert!(!reading("gst", None).unwrap().ambiguous);
        assert_eq!(reading("file", None), None);
    }
}
