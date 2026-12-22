//! GDELT's event tables: the rows that match a search, and the reports made of them. Pure.
//!
//! A table is tab-separated without a header: 61 columns in a 15-minute file, 58 in a whole day's,
//! which lacks the second-level region of its three places. GDELT writes one row per pair of actors,
//! so one article gives several rows with one place and day; those are one report here.

use std::collections::HashMap;
use std::io::{Cursor, Read};

use heimdall_adapter_sdk::AdapterError;
use heimdall_geoint_types::{Area, Ring};
use serde::{Deserialize, Serialize};
use time::{Date, Month};

use crate::input::{GdeltInput, Place, day_text};

/// A day's table is 20 to 60 MB; more than this out of one file is refused.
const MAX_TABLE: u64 = 400_000_000;

/// How closely GDELT could place an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Precision {
    /// A town or another named place.
    Place,
    /// The middle of a state or province.
    Region,
    /// The middle of a country.
    Country,
}

/// One news report of an event at a place: the adapter's result type.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConflictEvent {
    pub rank: usize,
    /// `gdelt`.
    pub source: String,
    pub event_id: String,
    /// The day GDELT takes the event to be on, nearly always the day the article came out.
    pub date: String,
    /// What the software took the event for, in words.
    pub event_type: String,
    /// The CAMEO code behind it.
    pub code: String,
    /// Who acted, and on whom, as GDELT names them.
    pub actors: Vec<String>,
    pub lat: f64,
    pub lon: f64,
    pub place: String,
    pub precision: Precision,
    /// The article GDELT read it in first.
    pub url: Option<String>,
    /// In the first 15 minutes.
    pub mentions: u32,
    pub articles: u32,
    /// Other rows from the same article, place and day.
    pub other_event_ids: Vec<String>,
    pub evidence_sha256: Option<String>,
}

/// A row that matches, as read and as published.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub id: String,
    pub day: Date,
    pub code: String,
    pub actors: Vec<String>,
    pub lat: f64,
    pub lon: f64,
    pub place: String,
    pub precision: Precision,
    pub url: Option<String>,
    pub mentions: u32,
    pub articles: u32,
    pub line: String,
}

/// What one table gave.
#[derive(Debug, Default, PartialEq)]
pub struct Matches {
    pub rows: Vec<Row>,
    /// Rows that match but for being placed only in a region or a country.
    pub vague: usize,
}

/// The table in a downloaded file.
pub fn unzip(data: &[u8]) -> Result<String, AdapterError> {
    let bad = |e: String| AdapterError::parse_error(format!("GDELT file: {e}"));
    let mut archive = zip::ZipArchive::new(Cursor::new(data)).map_err(|e| bad(e.to_string()))?;
    let file = archive.by_index(0).map_err(|e| bad(e.to_string()))?;
    let mut table = Vec::new();
    file.take(MAX_TABLE + 1).read_to_end(&mut table).map_err(|e| bad(e.to_string()))?;
    if table.len() as u64 > MAX_TABLE {
        return Err(bad(format!("the table is bigger than {MAX_TABLE} bytes")));
    }
    // Some place names are cut or mangled at the source, and must not cost the whole file.
    Ok(String::from_utf8(table).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

/// Whether a point is inside the rings (even-odd, so a second ring is a hole).
fn inside(rings: &[Ring], lon: f64, lat: f64) -> bool {
    let mut odd = false;
    for pair in rings.iter().flat_map(|r| r.0.windows(2)) {
        let (a, b) = (&pair[0], &pair[1]);
        if (a.lat > lat) != (b.lat > lat) && lon < (b.lon - a.lon) * (lat - a.lat) / (b.lat - a.lat) + a.lon {
            odd = !odd;
        }
    }
    odd
}

fn within(place: &Place, lon: f64, lat: f64) -> bool {
    match place {
        Place::Bbox([w, s, e, n]) => (*w..=*e).contains(&lon) && (*s..=*n).contains(&lat),
        Place::Polygon(Area::Polygon { coordinates }) => inside(coordinates, lon, lat),
        Place::Polygon(Area::MultiPolygon { coordinates }) => coordinates.iter().any(|p| inside(p, lon, lat)),
    }
}

fn day(text: &str) -> Option<Date> {
    let part = |range: std::ops::Range<usize>| text.get(range)?.parse::<u8>().ok();
    let year = text.get(..4)?.parse().ok()?;
    let month = Month::try_from(part(4..6)?).ok()?;
    (text.len() == 8).then(|| Date::from_calendar_date(year, month, part(6..8)?).ok())?
}

/// The rows of a table that the search asks for.
pub fn matches(table: &str, input: &GdeltInput) -> Result<Matches, AdapterError> {
    let mut out = Matches::default();
    let (mut rows, mut readable) = (0_usize, 0_usize);
    for line in table.lines().filter(|l| !l.is_empty()) {
        rows += 1;
        let cells: Vec<&str> = line.split('\t').collect();
        // Where the event's own place starts, and its latitude.
        let (at, lat) = match cells.len() {
            61 => (51, 56),
            58 => (49, 53),
            _ => continue,
        };
        readable += 1;
        if !input.events.roots().contains(&cells[28]) {
            continue;
        }
        let Some(day) = day(cells[1]).filter(|d| (input.date_from..=input.date_to).contains(d)) else {
            continue;
        };
        let (Ok(lat), Ok(lon)) = (cells[lat].parse::<f64>(), cells[lat + 1].parse::<f64>()) else {
            continue; // no place
        };
        let mentions = cells[31].parse().unwrap_or(0);
        if !within(&input.place, lon, lat) || i64::from(mentions) < input.min_mentions {
            continue;
        }
        let precision = match cells[at] {
            "3" | "4" => Precision::Place,
            "2" | "5" => Precision::Region,
            _ => Precision::Country,
        };
        if input.exact_places && precision != Precision::Place {
            out.vague += 1;
            continue;
        }
        let url = cells[cells.len() - 1];
        out.rows.push(Row {
            id: cells[0].to_owned(),
            day,
            code: cells[26].to_owned(),
            actors: [cells[6], cells[16]].into_iter().filter(|a| !a.is_empty()).map(str::to_owned).collect(),
            lat,
            lon,
            place: cells[at + 1].to_owned(),
            precision,
            url: (url.starts_with("https://") || url.starts_with("http://")).then(|| url.to_owned()),
            mentions,
            articles: cells[33].parse().unwrap_or(0),
            line: line.to_owned(),
        });
    }
    if rows > 0 && readable == 0 {
        return Err(AdapterError::parse_error("GDELT file: the rows have neither 58 nor 61 columns"));
    }
    Ok(out)
}

/// The reports in the rows, the most mentioned first, then the newest.
pub fn reports(mut rows: Vec<Row>) -> Vec<ConflictEvent> {
    rows.sort_by(|a, b| {
        b.mentions.cmp(&a.mentions).then_with(|| b.day.cmp(&a.day)).then_with(|| a.id.cmp(&b.id))
    });
    let mut out: Vec<ConflictEvent> = Vec::new();
    let mut seen: HashMap<(Date, u64, u64, String), usize> = HashMap::new();
    for row in rows {
        // A row without an article's address stands alone.
        let article = row.url.clone().unwrap_or_else(|| row.id.clone());
        let key = (row.day, row.lat.to_bits(), row.lon.to_bits(), article);
        if let Some(report) = seen.get(&key).and_then(|i| out.get_mut(*i)) {
            if report.event_id != row.id {
                report.other_event_ids.push(row.id);
            }
            continue;
        }
        seen.insert(key, out.len());
        out.push(ConflictEvent {
            rank: out.len() + 1,
            source: "gdelt".to_owned(),
            event_id: row.id,
            date: day_text(row.day),
            event_type: event_type(&row.code).to_owned(),
            code: row.code,
            actors: row.actors,
            lat: row.lat,
            lon: row.lon,
            place: row.place,
            precision: row.precision,
            url: row.url,
            mentions: row.mentions,
            articles: row.articles,
            other_event_ids: Vec::new(),
            evidence_sha256: None,
        });
    }
    out
}

/// A CAMEO code in words. A code of four digits is a finer kind of its first three.
pub fn event_type(code: &str) -> &'static str {
    match code.get(..3).unwrap_or(code) {
        "141" => "Demonstration",
        "142" => "Hunger strike",
        "143" => "Strike or boycott",
        "144" => "Blockade by protesters",
        "145" => "Riot",
        "151" | "152" => "Raised alert",
        "153" => "Police mobilised",
        "154" => "Armed forces mobilised",
        "171" => "Property seized or damaged",
        "172" => "Restrictions imposed",
        "173" => "Arrest or charge",
        "174" => "Expulsion",
        "175" => "Violent repression",
        "181" => "Abduction or hostage taking",
        "182" => "Physical assault",
        "183" => "Bombing",
        "184" => "Human shield",
        "185" => "Attempted assassination",
        "186" => "Assassination",
        "191" => "Blockade",
        "192" => "Territory occupied",
        "193" => "Small arms fire",
        "194" => "Artillery or tank fire",
        "195" => "Air strike",
        "196" => "Ceasefire violated",
        "201" => "Mass expulsion",
        "202" => "Mass killing",
        "203" => "Ethnic cleansing",
        "204" => "Weapons of mass destruction",
        other => match other.get(..2).unwrap_or(other) {
            "14" => "Protest",
            "15" => "Show of force",
            "17" => "Coercion",
            "18" => "Assault",
            "19" => "Military force",
            "20" => "Mass violence",
            _ => "Event",
        },
    }
}
