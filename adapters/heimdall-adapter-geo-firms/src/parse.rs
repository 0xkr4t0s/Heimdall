//! FIRMS' tables of detections. Pure.

use std::collections::HashMap;

use heimdall_adapter_sdk::AdapterError;
use serde::{Deserialize, Serialize};
use time::format_description::BorrowedFormatItem;
use time::macros::format_description;
use time::{Date, OffsetDateTime, Time};

use crate::input::{Confidence, FirmsInput, moment_text};
use crate::plan::{Request, within};

const DATE: &[BorrowedFormatItem<'_>] = format_description!("[year]-[month]-[day]");

/// One pixel of a satellite's picture that was hot: the adapter's result type. One fire is often
/// several of them, and is seen again at each pass.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FireDetection {
    pub rank: usize,
    /// The middle of the pixel. The fire is somewhere in the pixel.
    pub lat: f64,
    pub lon: f64,
    /// The farthest the fire can be from there: half the pixel's diagonal.
    pub position_error_m: f64,
    /// The pixel's size on the ground, across and along the flight path.
    pub pixel_m: [f64; 2],
    /// From the point searched around.
    pub distance_m: Option<f64>,
    /// When the satellite passed (UTC). The fire burned then; since when and until when isn't known.
    pub seen_at: String,
    /// How much later it can have been: FIRMS gives the start of a strip that takes minutes to scan.
    pub seen_at_error_s: u32,
    pub satellite: String,
    pub instrument: String,
    /// FIRMS' name for the data; `_SP` is final, `_NRT` is the quick version.
    pub product: String,
    pub confidence: Option<Confidence>,
    /// Out of 100; MODIS only.
    pub confidence_pct: Option<f64>,
    /// Fire radiative power, in megawatts.
    pub power_mw: Option<f64>,
    /// How hot the pixel looked, in kelvin.
    pub brightness_k: Option<f64>,
    pub daytime: Option<bool>,
    /// What FIRMS takes it for: `vegetation_fire`, `volcano`, `other_static_source` (industry, a gas
    /// flare) or `offshore`. Only the final data says.
    pub kind: Option<String>,
    pub evidence_sha256: Option<String>,
}

/// What one answer gave.
#[derive(Debug, Default, PartialEq)]
pub struct Table {
    /// Detections in the box, whether or not they match.
    pub rows: usize,
    pub unreadable: usize,
    pub matches: Vec<FireDetection>,
}

fn confidence(text: &str) -> (Option<Confidence>, Option<f64>) {
    match text {
        "l" | "low" => (Some(Confidence::Low), None),
        "n" | "nominal" => (Some(Confidence::Nominal), None),
        "h" | "high" => (Some(Confidence::High), None),
        // The bounds of the MODIS fire product's user guide.
        _ => match text.parse::<f64>().ok().filter(|p| (0.0..=100.0).contains(p)) {
            Some(p) if p < 30.0 => (Some(Confidence::Low), Some(p)),
            Some(p) if p < 80.0 => (Some(Confidence::Nominal), Some(p)),
            Some(p) => (Some(Confidence::High), Some(p)),
            None => (None, None),
        },
    }
}

/// `631` and `0631` are 06:31.
fn time_of_day(text: &str) -> Option<Time> {
    let n: u16 = text.parse().ok()?;
    Time::from_hms(u8::try_from(n / 100).ok()?, u8::try_from(n % 100).ok()?, 0).ok()
}

fn kind(text: &str) -> Option<String> {
    let kind = match text {
        "0" => "vegetation_fire",
        "1" => "volcano",
        "2" => "other_static_source",
        "3" => "offshore",
        _ => return None,
    };
    Some(kind.to_owned())
}

/// A line of the table.
struct Row<'a> {
    columns: &'a HashMap<&'a str, usize>,
    cells: Vec<&'a str>,
}

impl Row<'_> {
    /// Empty for a column the table doesn't have.
    fn cell(&self, name: &str) -> &str {
        self.columns.get(name).and_then(|n| self.cells.get(*n)).copied().unwrap_or_default()
    }
}

fn detection(row: &Row<'_>, request: &Request) -> Option<(OffsetDateTime, FireDetection)> {
    let number = |name: &str| row.cell(name).parse::<f64>().ok().filter(|n| n.is_finite());
    let lat = number("latitude").filter(|n| n.abs() <= 90.0)?;
    let lon = number("longitude").filter(|n| n.abs() <= 180.0)?;
    // In kilometres.
    let size = |name: &str| number(name).filter(|n| *n > 0.0);
    let pixel_m = [(size("scan")? * 1000.0).round(), (size("track")? * 1000.0).round()];
    let seen = Date::parse(row.cell("acq_date"), DATE).ok()?.with_time(time_of_day(row.cell("acq_time"))?);
    let seen = seen.assume_utc();
    let modis = request.satellite.id == "MODIS";
    let (confidence, confidence_pct) = confidence(row.cell("confidence"));
    let satellite = match row.cell("satellite") {
        name if modis && name.starts_with('T') => "Terra",
        name if modis && name.starts_with('A') => "Aqua",
        _ => request.satellite.name,
    };
    let detection = FireDetection {
        rank: 0,
        lat,
        lon,
        position_error_m: (pixel_m[0].hypot(pixel_m[1]) / 2.0).ceil(),
        pixel_m,
        distance_m: None,
        seen_at: moment_text(seen),
        // The length of a strip: five minutes for MODIS, six for VIIRS.
        seen_at_error_s: if modis { 300 } else { 360 },
        satellite: satellite.to_owned(),
        instrument: if modis { "MODIS" } else { "VIIRS" }.to_owned(),
        product: request.product.clone(),
        confidence,
        confidence_pct,
        power_mw: number("frp"),
        brightness_k: number(if modis { "brightness" } else { "bright_ti4" }),
        daytime: match row.cell("daynight") {
            "D" => Some(true),
            "N" => Some(false),
            _ => None,
        },
        kind: kind(row.cell("type")),
        evidence_sha256: None,
    };
    Some((seen, detection))
}

/// The detections of an answer that the search asks for. An empty answer has none.
pub fn read(table: &str, request: &Request, input: &FirmsInput) -> Result<Table, AdapterError> {
    let mut lines = table.lines().map(str::trim).filter(|l| !l.is_empty());
    let Some(header) = lines.next() else { return Ok(Table::default()) };
    let columns: HashMap<&str, usize> = header.split(',').enumerate().map(|(n, c)| (c.trim(), n)).collect();
    for name in ["latitude", "longitude", "scan", "track", "acq_date", "acq_time", "confidence"] {
        if !columns.contains_key(name) {
            return Err(AdapterError::parse_error(format!("FIRMS: the answer has no column {name}")));
        }
    }
    let mut out = Table::default();
    for line in lines {
        out.rows += 1;
        let row = Row { columns: &columns, cells: line.split(',').map(str::trim).collect() };
        let Some((seen, mut found)) = detection(&row, request) else {
            out.unreadable += 1;
            continue;
        };
        // As with the place, what may have been seen in the window counts.
        let latest = seen + time::Duration::seconds(i64::from(found.seen_at_error_s));
        let in_time = latest >= input.from && seen <= input.to;
        // A detection whose confidence can't be read is listed: leaving it out would hide it.
        let sure = found.confidence.is_none_or(|c| c >= input.min_confidence);
        if let Some(distance) = within(&input.place, found.lat, found.lon, found.position_error_m)
            && in_time
            && sure
        {
            found.distance_m = distance.map(f64::round);
            out.matches.push(found);
        }
    }
    if out.rows > 0 && out.unreadable == out.rows {
        return Err(AdapterError::parse_error("FIRMS: not one row of the answer can be read"));
    }
    Ok(out)
}
