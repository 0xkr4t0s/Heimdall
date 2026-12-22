//! A half-hour snapshot (`heatmap/NN.bin.ttf`): reading it, and what the aircraft in a place did. Pure.
//!
//! The file is gzip over records of 16 bytes, little-endian, written by readsb (`struct heatEntry` in
//! its `globe_index.h`, which calls the format fixed). First an index, which isn't needed here; then
//! one slice after another, each headed by a marker with its time. A slice holds, for each aircraft of
//! the world, the first position received in the seconds up to the next slice, and now and then its
//! callsign and squawk.

use std::collections::BTreeMap;
use std::io::Read;

use flate2::read::MultiGzDecoder;
use heimdall_adapter_sdk::AdapterError;
use serde::Serialize;

use crate::input::Place;

const RECORD: usize = 16;
/// The first field of a slice's marker.
const MARKER: u32 = 0x0e7f_7c9d;
/// Set in the second field of a record that holds a callsign and squawk.
const IDENT: i32 = 1 << 30;
/// Set in an address that isn't an ICAO address.
const NOT_ICAO: u32 = 1 << 24;
const ADDRESS: u32 = 0x01ff_ffff;
const ON_GROUND: i16 = -123;
const NO_ALTITUDE: i16 = -124;
/// The most an unpacked snapshot may take: ten times what one takes today.
const MAX_UNPACKED: u64 = 320 << 20;
/// The most positions in the place a run keeps, and so the most its evidence holds.
pub const MAX_POSITIONS: usize = 300_000;
/// How often readsb repeats an aircraft's callsign and squawk at the least.
const IDENT_EVERY_MS: i64 = 60_000;

/// How a position came to be known, and so how far to trust it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum By {
    /// Sent by the aircraft from its own navigation.
    Adsb,
    /// The same, sent again by a ground station.
    Adsr,
    /// Sent by the aircraft over a satellite link.
    Adsc,
    /// Worked out from when several receivers heard the aircraft.
    Mlat,
    /// A radar's position, sent by a ground station.
    Tisb,
    Other,
}

impl By {
    /// From readsb's `addrtype_t`.
    fn read(kind: u32) -> Self {
        match kind {
            0 | 1 | 8 => Self::Adsb,
            2 | 9 => Self::Adsr,
            3 | 10 | 11 => Self::Tisb,
            4 => Self::Adsc,
            5 => Self::Mlat,
            _ => Self::Other,
        }
    }
}

/// One position of one aircraft.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Position {
    /// Unix milliseconds of its slice: it was received from then on, before the next slice.
    pub ts_ms: i64,
    pub lat: f64,
    pub lon: f64,
    /// By air pressure, or by GPS where the aircraft gives no other.
    pub alt_ft: Option<i32>,
    pub gs_kt: Option<f64>,
    pub on_ground: bool,
    pub by: By,
}

/// What an aircraft did in the place.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Seen {
    /// In order of time.
    pub positions: Vec<Position>,
    pub callsigns: Vec<String>,
    pub squawks: Vec<String>,
}

/// What a snapshot says about a place and a window.
#[derive(Debug, Default, PartialEq)]
pub struct Found {
    /// By address, bit 24 set when it isn't an ICAO address.
    pub aircraft: BTreeMap<u32, Seen>,
    /// Seconds between two slices.
    pub every_s: f64,
    /// Positions in the whole file.
    pub in_file: usize,
}

/// `4ca2d1`, or `~2a35f0` for an address that isn't an ICAO one.
pub fn address(key: u32) -> String {
    let mark = if key & NOT_ICAO == 0 { "" } else { "~" };
    format!("{mark}{:06x}", key & 0x00ff_ffff)
}

fn bad(what: impl std::fmt::Display) -> AdapterError {
    AdapterError::parse_error(format!("adsb.lol snapshot: {what}"))
}

/// The search is too wide for one run.
pub fn too_many() -> AdapterError {
    AdapterError::invalid_input(format!(
        "more than {MAX_POSITIONS} positions match; search a smaller area or a shorter time"
    ))
}

pub fn unpack(data: &[u8]) -> Result<Vec<u8>, AdapterError> {
    let mut raw = Vec::new();
    MultiGzDecoder::new(data).take(MAX_UNPACKED + 1).read_to_end(&mut raw).map_err(bad)?;
    if raw.len() as u64 > MAX_UNPACKED {
        return Err(bad(format!("bigger than {MAX_UNPACKED} bytes unpacked")));
    }
    Ok(raw)
}

struct Record {
    first: u32,
    a: i32,
    b: i32,
    c: i16,
    d: i16,
    /// The last eight bytes, which hold the callsign.
    text: [u8; 8],
}

fn record(r: &[u8]) -> Record {
    let four = |at: usize| [r[at], r[at + 1], r[at + 2], r[at + 3]];
    let mut text = [0; 8];
    text.copy_from_slice(&r[8..RECORD]);
    Record {
        first: u32::from_le_bytes(four(0)),
        a: i32::from_le_bytes(four(4)),
        b: i32::from_le_bytes(four(8)),
        c: i16::from_le_bytes([r[12], r[13]]),
        d: i16::from_le_bytes([r[14], r[15]]),
        text,
    }
}

fn position(r: &Record, ts_ms: i64) -> Option<Position> {
    let (lat, lon) = (f64::from(r.a) / 1e6, f64::from(r.b) / 1e6);
    (lat.abs() <= 90.0 && lon.abs() <= 180.0).then(|| Position {
        ts_ms,
        lat,
        lon,
        alt_ft: (r.c != ON_GROUND && r.c != NO_ALTITUDE).then(|| i32::from(r.c) * 25),
        gs_kt: (r.d >= 0).then(|| f64::from(r.d) / 10.0),
        on_ground: r.c == ON_GROUND,
        by: By::read(r.first >> 27),
    })
}

fn callsign(text: [u8; 8]) -> Option<String> {
    let text = std::str::from_utf8(&text).ok()?.trim_matches([' ', '@', '\0']);
    (!text.is_empty() && text.bytes().all(|b| (b' '..=b'~').contains(&b))).then(|| text.to_owned())
}

/// The four octal digits, kept as a decimal number. 0000 also stands for "none".
fn squawk(field: i32) -> Option<String> {
    let text = format!("{:04}", field & 0xffff);
    (text != "0000" && text.len() == 4 && text.bytes().all(|b| b < b'8')).then_some(text)
}

fn add(list: &mut Vec<String>, value: Option<String>) {
    if let Some(value) = value
        && !list.contains(&value)
    {
        list.push(value);
    }
}

/// Reads the unpacked snapshot that starts at `start_ms`: every position in `place` that may have been
/// received from `from_ms` on and before `to_ms`. More than `most` of them are an error: a snapshot
/// holds some two million, and a run reads up to 49.
pub fn read(
    raw: &[u8],
    start_ms: i64,
    place: &Place,
    (from_ms, to_ms): (i64, i64),
    most: usize,
) -> Result<Found, AdapterError> {
    if !raw.len().is_multiple_of(RECORD) {
        return Err(bad("cut short"));
    }
    let records = || raw.chunks_exact(RECORD).map(record).skip_while(|r| r.first != MARKER);
    // A marker's time is split over two fields, the high half first.
    let time = |r: &Record| (i64::from(r.a.cast_unsigned()) << 32) | i64::from(r.b.cast_unsigned());
    let every_ms = |r: &Record| i64::from(r.c.cast_unsigned());
    let first = records().next().ok_or_else(|| bad("no slices in it"))?;
    let every = every_ms(&first);
    if time(&first) != start_ms || every == 0 {
        return Err(bad("not the half hour its name says"));
    }
    #[allow(clippy::cast_precision_loss)] // under 65,536
    let mut found = Found { every_s: every as f64 / 1000.0, ..Found::default() };

    let mut now = start_ms;
    let mut kept = 0;
    for r in records() {
        if r.first == MARKER {
            now = time(&r);
        } else if r.a & IDENT == 0 || r.a < 0 {
            found.in_file += 1;
            if now.saturating_add(every) > from_ms
                && now < to_ms
                && let Some(p) = position(&r, now)
                && place.contains(p.lat, p.lon)
            {
                kept += 1;
                if kept > most {
                    return Err(too_many());
                }
                found.aircraft.entry(r.first & ADDRESS).or_default().positions.push(p);
            }
        }
    }
    // Callsigns and squawks don't say where the aircraft was, so they count when it was in the place at
    // about their time.
    for r in records() {
        if r.first == MARKER {
            now = time(&r);
        } else if r.a & IDENT != 0
            && r.a >= 0
            && let Some(seen) = found.aircraft.get_mut(&(r.first & ADDRESS))
        {
            let near = seen.positions.partition_point(|p| p.ts_ms < now.saturating_sub(IDENT_EVERY_MS));
            if seen.positions.get(near).is_some_and(|p| p.ts_ms <= now.saturating_add(IDENT_EVERY_MS)) {
                add(&mut seen.callsigns, callsign(r.text));
                add(&mut seen.squawks, squawk(r.a));
            }
        }
    }
    Ok(found)
}

impl Found {
    /// Adds what a later snapshot says.
    pub fn extend(&mut self, later: Self) {
        self.every_s = self.every_s.max(later.every_s);
        self.in_file += later.in_file;
        for (key, seen) in later.aircraft {
            let mine = self.aircraft.entry(key).or_default();
            mine.positions.extend(seen.positions);
            seen.callsigns.into_iter().for_each(|c| add(&mut mine.callsigns, Some(c)));
            seen.squawks.into_iter().for_each(|s| add(&mut mine.squawks, Some(s)));
        }
    }

    pub fn positions(&self) -> usize {
        self.aircraft.values().map(|a| a.positions.len()).sum()
    }
}
