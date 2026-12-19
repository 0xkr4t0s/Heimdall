//! The pure parts of `media_metadata` (04 §3 rule 2): tool arguments, and ExifTool/ffprobe JSON to
//! the highlights MV-007 asks for (GPS, device, software, created/modified timestamps). Port of
//! `media_metadata/parse.py`.

use std::sync::LazyLock;

use heimdall_adapter_sdk::pystr;
use regex::Regex;
use serde::Serialize;
use serde_json::Value;

use crate::pyjson::{Json, PyError, float_str, int_value, number_to_float, py_str, str_to_float};

/// Where a coordinate pair came from and the altitude, if any.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Gps {
    pub latitude: f64,
    pub longitude: f64,
    pub altitude_m: Option<f64>,
    /// The tag it came from, e.g. `Composite:GPSLatitude` or `ffprobe:format.location`.
    pub source: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Device {
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    pub serial: Option<String>,
}

/// What a timestamp is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Created,
    Modified,
    Gps,
}

/// Where a timestamp's offset came from; `unknown` means local time of an unknown zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Zone {
    Explicit,
    AssumedUtc,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Timestamp {
    /// `ExifIFD:DateTimeOriginal`, `ffprobe:format.creation_time`, ...
    pub tag: String,
    pub role: Role,
    pub raw: String,
    /// ISO 8601; carries an offset only when the file (or its format's spec) gives one.
    pub iso: Option<String>,
    pub zone: Zone,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Highlights {
    pub gps: Option<Gps>,
    pub device: Option<Device>,
    pub software: Vec<String>,
    pub created: Option<Timestamp>,
    pub modified: Option<Timestamp>,
    pub timestamps: Vec<Timestamp>,
    pub warnings: Vec<String>,
}

// ---- tool arguments ----

/// Every tag, numeric values (`-n`: signed decimal GPS), family-1 groups (`IFD0:Make`), duplicates
/// kept (`-a`). The System group describes the stored blob (its path, permissions, file dates on
/// this host), not the media, so it is left out.
pub fn exiftool_argv(exiftool: &str, path: &str) -> Vec<String> {
    [exiftool, "-j", "-G1", "-a", "-n", "--System:all", "-api", "LargeFileSupport=1", path]
        .map(str::to_owned)
        .to_vec()
}

/// No fetching (06 §8): `-protocol_whitelist file,pipe`.
pub fn ffprobe_argv(ffprobe: &str, path: &str) -> Vec<String> {
    [
        ffprobe,
        "-v",
        "error",
        "-protocol_whitelist",
        "file,pipe",
        "-print_format",
        "json",
        "-show_format",
        "-show_streams",
        path,
    ]
    .map(str::to_owned)
    .to_vec()
}

/// ExifTool's `-j` output for one file, without `SourceFile` (a path on this host).
pub fn clean_exiftool(doc: &Json) -> Result<Vec<(String, Json)>, String> {
    match doc {
        Json::List(items) if items.len() == 1 => match &items[0] {
            Json::Dict(tags) => Ok(tags.iter().filter(|(k, _)| k != "SourceFile").cloned().collect()),
            _ => Err("expected ExifTool JSON for one file".to_owned()),
        },
        _ => Err("expected ExifTool JSON for one file".to_owned()),
    }
}

/// ffprobe's JSON without `format.filename` (a path on this host).
pub fn clean_ffprobe(doc: &Json) -> Result<Vec<(String, Json)>, String> {
    let Json::Dict(items) = doc else {
        return Err("expected an ffprobe JSON object".to_owned());
    };
    Ok(items
        .iter()
        .map(|(k, v)| match (k.as_str(), v) {
            ("format", Json::Dict(fmt)) => {
                (k.clone(), Json::Dict(fmt.iter().filter(|(fk, _)| fk != "filename").cloned().collect()))
            }
            _ => (k.clone(), v.clone()),
        })
        .collect())
}

// ---- highlights ----

/// Tag names (without group) per role, best first: the first one present becomes created/modified.
pub const CREATED: [&str; 12] = [
    "SubSecDateTimeOriginal",
    "DateTimeOriginal",
    "CreationDate",
    "DateCreated",
    "DateTimeCreated",
    "DigitalCreationDateTime",
    "SubSecCreateDate",
    "CreateDate",
    "CreationTime",
    "MediaCreateDate",
    "TrackCreateDate",
    "creation_time",
];
pub const MODIFIED: [&str; 5] =
    ["SubSecModifyDate", "ModifyDate", "MetadataDate", "MediaModifyDate", "TrackModifyDate"];
const GPS_TIME: [&str; 1] = ["GPSDateTime"];
/// QuickTime's header dates are UTC by the format's spec, though ExifTool prints them without a zone.
const QUICKTIME_UTC: [&str; 6] =
    ["CreateDate", "ModifyDate", "TrackCreateDate", "TrackModifyDate", "MediaCreateDate", "MediaModifyDate"];

const MAKE: [&str; 3] = ["Make", "com.apple.quicktime.make", "com.android.manufacturer"];
const MODEL: [&str; 4] = ["Model", "UniqueCameraModel", "com.apple.quicktime.model", "com.android.model"];
const LENS: [&str; 4] = ["LensModel", "LensID", "Lens", "LensInfo"];
const SERIAL: [&str; 4] = ["SerialNumber", "BodySerialNumber", "InternalSerialNumber", "CameraSerialNumber"];
const SOFTWARE: [&str; 9] = [
    "Software",
    "CreatorTool",
    "ProcessingSoftware",
    "HistorySoftwareAgent",
    "Encoder",
    "EncodedBy",
    "com.apple.quicktime.software",
    "com.android.version",
    "encoder",
];
pub const STRIPPED: &str =
    "No camera, GPS or capture-date tags: the file may be stripped (platforms do this on upload)";
/// ISO 6709 strings in ffprobe tags.
const LOCATION: [&str; 2] = ["location", "com.apple.quicktime.location.ISO6709"];
const CAPTURE_HINTS: [&str; 5] = ["Make", "Model", "DateTimeOriginal", "GPSLatitude", "CreationDate"];

/// EXIF keeps the zone in a separate tag (EXIF 2.31).
fn exif_offset(name: &str) -> Option<&'static str> {
    match name {
        "DateTimeOriginal" => Some("OffsetTimeOriginal"),
        "CreateDate" => Some("OffsetTimeDigitized"),
        "ModifyDate" => Some("OffsetTime"),
        _ => None,
    }
}

#[allow(clippy::unwrap_used)] // constant patterns
static DATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^(\d{{4}})[:-](\d{{2}})[:-](\d{{2}})(?:[ T](\d{{2}}):(\d{{2}})(?::(\d{{2}})(\.\d+)?)?)?{s}*(Z|[+-]\d{{2}}:?\d{{2}})?$",
        s = pystr::SPACE_CLASS
    ))
    .unwrap()
});
#[allow(clippy::unwrap_used)]
static ISO6709: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^([+-]\d+(?:\.\d+)?)([+-]\d+(?:\.\d+)?)([+-]\d+(?:\.\d+)?)?(?:CRS[^/]*)?/?$").unwrap()
});
#[allow(clippy::unwrap_used)]
static ZONE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([+-])(\d{2}):?(\d{2})$").unwrap());

/// `int(text)` for a run of `\d` characters that fits in a `u64`, which every caller's text does
/// (at most a few digits).
fn int(text: &str) -> i64 {
    pystr::parse_digits(text).and_then(|n| i64::try_from(n).ok()).unwrap_or(i64::MAX)
}

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn valid_date(y: i64, mo: i64, d: i64) -> bool {
    (1..=9999).contains(&y) && (1..=12).contains(&mo) && d >= 1 && d <= days_in_month(y, mo)
}

/// An ExifTool or ISO date (`2026:10:03 14:05:06.25+02:00`, `2026-10-03T12:05:06.000000Z`) to
/// (ISO 8601, has an offset). `offset` (`+02:00`) applies when the value has none. All-zero and
/// impossible dates (cameras with an unset clock) give None.
pub fn parse_datetime(raw: &str, offset: Option<&str>) -> Option<(String, bool)> {
    let caps = DATE.captures(pystr::strip(raw))?;
    let group = |i: usize| caps.get(i).map(|m| m.as_str());
    let (y, mo, d) = (int(group(1)?), int(group(2)?), int(group(3)?));
    let Some(h) = group(4) else {
        return valid_date(y, mo, d).then(|| (format!("{y:04}-{mo:02}-{d:02}"), false));
    };
    let (h, mi) = (int(h), int(group(5)?));
    let s = group(6).map_or(0, int);
    let micro = match group(7) {
        Some(frac) => {
            let f = str_to_float(frac).unwrap_or(0.0);
            // round(): half to even, on the float.
            #[allow(clippy::cast_possible_truncation)]
            let m = (f * 1_000_000.0).round_ties_even() as i64;
            m.min(999_999)
        }
        None => 0,
    };
    if !valid_date(y, mo, d) || !(0..24).contains(&h) || !(0..60).contains(&mi) || !(0..60).contains(&s) {
        return None;
    }
    let mut iso = format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}");
    if micro != 0 {
        iso.push_str(&format!(".{micro:06}"));
    }
    // `zone or offset`: an empty offset is no offset.
    let zone = group(8).or(offset.filter(|o| !o.is_empty()));
    let Some(zone) = zone else {
        return Some((iso, false));
    };
    let minutes = zone_minutes(zone)?;
    let sign = if minutes < 0 { '-' } else { '+' };
    let abs = minutes.abs();
    iso.push_str(&format!("{sign}{:02}:{:02}", abs / 60, abs % 60));
    Some((iso, true))
}

/// `_zone`: the offset in minutes, or None.
fn zone_minutes(text: &str) -> Option<i64> {
    if text == "Z" {
        return Some(0);
    }
    let caps = ZONE.captures(pystr::strip(text))?;
    let sign = if &caps[1] == "+" { 1 } else { -1 };
    let minutes = int(&caps[2]) * 60 + int(&caps[3]);
    (minutes < 24 * 60).then_some(sign * minutes)
}

/// `+48.8584+002.2945+035.000/` to (48.8584, 2.2945, 35.0). Degrees, or DDMM(SS) forms.
pub fn parse_iso6709(text: &str) -> Option<(f64, f64, Option<f64>)> {
    let caps = ISO6709.captures(pystr::strip(text))?;
    let lat = iso6709_part(&caps[1], 2)?;
    let lon = iso6709_part(&caps[2], 3)?;
    if lat.abs() > 90.0 || lon.abs() > 180.0 {
        return None;
    }
    let alt = caps.get(3).and_then(|m| str_to_float(m.as_str()));
    Some((lat, lon, alt))
}

#[allow(clippy::cast_precision_loss)] // a few digits
fn iso6709_part(text: &str, degree_digits: usize) -> Option<f64> {
    let sign = if text.starts_with('-') { -1.0 } else { 1.0 };
    let body = &text[1..];
    let (whole, frac) = body.split_once('.').unwrap_or((body, ""));
    let frac_value = if frac.is_empty() { 0.0 } else { str_to_float(&format!("0.{frac}")).unwrap_or(0.0) };
    let chars: Vec<char> = whole.chars().collect();
    let part = |from: usize, to: usize| -> f64 {
        let s: String = chars[from..to].iter().collect();
        pystr::parse_digits(&s).map_or(f64::INFINITY, |n| n as f64)
    };
    let n = chars.len();
    if n == degree_digits {
        Some(sign * (part(0, n) + frac_value))
    } else if n == degree_digits + 2 {
        Some(sign * (part(0, degree_digits) + (part(degree_digits, n) + frac_value) / 60.0))
    } else if n == degree_digits + 4 {
        Some(
            sign * (part(0, degree_digits)
                + part(degree_digits, n - 2) / 60.0
                + (part(n - 2, n) + frac_value) / 3600.0),
        )
    } else {
        None
    }
}

/// `key.rsplit(":", 1)[-1]`.
fn name(key: &str) -> &str {
    key.rsplit_once(':').map_or(key, |(_, n)| n)
}

/// `key.rsplit(":", 1)[0] if ":" in key else ""`.
fn group(key: &str) -> &str {
    key.rsplit_once(':').map_or("", |(g, _)| g)
}

/// The tag name a role list is matched against: after the first `.` for ffprobe's tags.
fn tag_name(key: &str) -> &str {
    if key.starts_with("ffprobe:") { key.split_once('.').map_or(key, |(_, n)| n) } else { name(key) }
}

/// Python iterating `value or []`: a list's items, a dict's keys (strings), a string's characters;
/// any other truthy value is `TypeError`. Only the dict items matter to the callers.
fn iterate(value: Option<&Json>) -> Result<Vec<&Json>, PyError> {
    match value {
        None => Ok(Vec::new()),
        Some(v) if !v.truthy() => Ok(Vec::new()),
        Some(Json::List(items)) => Ok(items.iter().collect()),
        Some(Json::Dict(_) | Json::Str(_)) => Ok(Vec::new()),
        Some(other) => {
            Err(PyError::new("TypeError", format!("'{}' object is not iterable", other.type_name())))
        }
    }
}

/// `(value or {}).items()`: a truthy non-dict is `AttributeError`.
fn items(value: Option<&Json>) -> Result<&[(String, Json)], PyError> {
    match value {
        Some(Json::Dict(items)) => Ok(items),
        Some(v) if v.truthy() => Err(PyError::new(
            "AttributeError",
            format!("'{}' object has no attribute 'items'", v.type_name()),
        )),
        _ => Ok(&[]),
    }
}

/// ffprobe's container and stream tags as `ffprobe:format.<tag>` / `ffprobe:stream<n>.<tag>`.
fn ffprobe_tags(probe: Option<&Json>) -> Result<Vec<(String, Json)>, PyError> {
    let mut out: Vec<(String, Json)> = Vec::new();
    let Some(probe) = probe.filter(|p| p.truthy()) else {
        return Ok(out);
    };
    let mut put = |key: String, value: &Json| match out.iter_mut().find(|(k, _)| *k == key) {
        Some(slot) => slot.1 = value.clone(),
        None => out.push((key, value.clone())),
    };
    if let Some(fmt @ Json::Dict(_)) = probe.get("format") {
        for (k, v) in items(fmt.get("tags"))? {
            put(format!("ffprobe:format.{k}"), v);
        }
    }
    for stream in iterate(probe.get("streams"))? {
        if let Json::Dict(_) = stream {
            let index = stream.get("index").map_or_else(String::new, py_str);
            for (k, v) in items(stream.get("tags"))? {
                put(format!("ffprobe:stream{index}.{k}"), v);
            }
        }
    }
    Ok(out)
}

fn first<'a>(tags: &'a [(String, Json)], names: &[&str]) -> Option<&'a Json> {
    names.iter().find_map(|n| {
        let suffix = format!(".{n}");
        tags.iter()
            .find(|(key, value)| {
                (name(key) == *n || key.ends_with(&suffix)) && !value.is_none_empty_or_zero()
            })
            .map(|(_, v)| v)
    })
}

/// `_text`: a list joined with `", "`, then `str(value).strip()`, or None for nothing.
fn text(value: &Json) -> Option<String> {
    let joined = match value {
        Json::List(items) => items.iter().map(py_str).collect::<Vec<_>>().join(", "),
        Json::Null => String::new(),
        other => py_str(other),
    };
    let stripped = pystr::strip(&joined);
    (!stripped.is_empty()).then(|| stripped.to_owned())
}

/// `_text(v)` printed as an f-string prints it (`None` for nothing).
fn text_or_none(value: &Json) -> String {
    text(value).unwrap_or_else(|| "None".to_owned())
}

/// `{**exif, **ffprobe_tags(probe)}`.
fn merged(exif: &[(String, Json)], probe: Option<&Json>) -> Result<Vec<(String, Json)>, PyError> {
    let mut tags = exif.to_vec();
    for (k, v) in ffprobe_tags(probe)? {
        match tags.iter_mut().find(|(key, _)| *key == k) {
            Some(slot) => slot.1 = v,
            None => tags.push((k, v)),
        }
    }
    Ok(tags)
}

fn lookup<'a>(tags: &'a [(String, Json)], key: &str) -> Option<&'a Json> {
    tags.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// The highlights of ExifTool's tags and ffprobe's document. An error is an exception the reference
/// raises out of the run.
pub fn highlights(exif: &[(String, Json)], probe: Option<&Json>) -> Result<Highlights, PyError> {
    let tags = merged(exif, probe)?;
    let mut warnings: Vec<String> = exif
        .iter()
        .filter(|(k, _)| matches!(name(k), "Warning" | "Error"))
        .map(|(_, v)| format!("ExifTool: {}", text_or_none(v)))
        .collect();
    let gps = gps(&tags, &mut warnings)?;
    let device = device(&tags);
    let software = software(&tags);
    let timestamps = timestamps(&tags);
    let created = best(&timestamps, Role::Created, &CREATED);
    let modified = best(&timestamps, Role::Modified, &MODIFIED);
    warnings.extend(stripped(&tags));
    Ok(Highlights { gps, device, software, created, modified, timestamps, warnings })
}

fn gps(tags: &[(String, Json)], warnings: &mut Vec<String>) -> Result<Option<Gps>, PyError> {
    let mut found = None;
    let lat = lookup(tags, "Composite:GPSLatitude");
    let lon = lookup(tags, "Composite:GPSLongitude");
    if let (Some(lat), Some(lon)) = (lat.filter(|v| v.is_number()), lon.filter(|v| v.is_number())) {
        let latitude = number_to_float(lat)?.unwrap_or(f64::NAN);
        let longitude = number_to_float(lon)?.unwrap_or(f64::NAN);
        let altitude_m = match lookup(tags, "Composite:GPSAltitude") {
            Some(alt) => number_to_float(alt)?,
            None => None,
        };
        found = Some(Gps { latitude, longitude, altitude_m, source: "Composite:GPSLatitude".to_owned() });
    } else {
        for (key, value) in tags {
            let located = key.starts_with("ffprobe:") && LOCATION.contains(&tag_name(key));
            if located && let Some((latitude, longitude, altitude_m)) = parse_iso6709(&py_str(value)) {
                found = Some(Gps { latitude, longitude, altitude_m, source: key.clone() });
                break;
            }
        }
    }
    if let Some(g) = &found {
        if g.latitude == 0.0 && g.longitude == 0.0 {
            warnings.push("GPS is 0, 0: usually a device without a fix, so it is ignored".to_owned());
            return Ok(None);
        }
        if g.latitude.abs() > 90.0 || g.longitude.abs() > 180.0 {
            warnings.push(format!(
                "GPS out of range ({}, {}), ignored",
                float_str(g.latitude),
                float_str(g.longitude)
            ));
            return Ok(None);
        }
    }
    Ok(found)
}

fn device(tags: &[(String, Json)]) -> Option<Device> {
    let pick = |names: &[&str]| first(tags, names).and_then(text);
    let device = Device { make: pick(&MAKE), model: pick(&MODEL), lens: pick(&LENS), serial: pick(&SERIAL) };
    (device != Device::default()).then_some(device)
}

fn software(tags: &[(String, Json)]) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for (key, value) in tags {
        if SOFTWARE.contains(&tag_name(key)) {
            let values: Vec<&Json> = match value {
                Json::List(items) => items.iter().collect(),
                other => vec![other],
            };
            for v in values {
                if let Some(t) = text(v)
                    && !seen.contains(&t)
                {
                    seen.push(t);
                }
            }
        }
    }
    seen
}

fn timestamps(tags: &[(String, Json)]) -> Vec<Timestamp> {
    let mut stamps = Vec::new();
    for (key, value) in tags {
        let name = tag_name(key);
        let role = if CREATED.contains(&name) {
            Role::Created
        } else if MODIFIED.contains(&name) {
            Role::Modified
        } else if GPS_TIME.contains(&name) {
            Role::Gps
        } else {
            continue;
        };
        let Json::Str(raw) = value else { continue };
        let group = group(key);
        let offset = match exif_offset(name) {
            Some(tag) if matches!(group, "IFD0" | "ExifIFD") => match lookup(tags, &format!("ExifIFD:{tag}"))
            {
                Some(Json::Str(o)) => Some(o.as_str()),
                _ => None,
            },
            _ => None,
        };
        // "0000:00:00 00:00:00" and the like: no date was set.
        let Some((mut iso, has_zone)) = parse_datetime(raw, offset) else { continue };
        let mut zone = if has_zone { Zone::Explicit } else { Zone::Unknown };
        if !has_zone && QUICKTIME_UTC.contains(&name) && (group == "QuickTime" || group.starts_with("Track"))
        {
            iso.push_str("+00:00");
            zone = Zone::AssumedUtc;
        }
        stamps.push(Timestamp { tag: key.clone(), role, raw: raw.clone(), iso: Some(iso), zone });
    }
    stamps
}

fn best(stamps: &[Timestamp], role: Role, order: &[&str]) -> Option<Timestamp> {
    let rank = |t: &Timestamp| order.iter().position(|n| *n == tag_name(&t.tag)).unwrap_or(usize::MAX);
    // min(): the first of the lowest rank.
    let mut best: Option<&Timestamp> = None;
    for t in stamps.iter().filter(|t| t.role == role) {
        if best.is_none_or(|b| rank(t) < rank(b)) {
            best = Some(t);
        }
    }
    best.cloned()
}

fn stripped(tags: &[(String, Json)]) -> Option<String> {
    let hinted = tags.iter().any(|(k, _)| CAPTURE_HINTS.contains(&name(k)))
        || tags.iter().any(|(k, _)| k.starts_with("ffprobe:format.com."));
    (!hinted).then(|| STRIPPED.to_owned())
}

/// What the result reports of the picture's size and the video's streams.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Dimensions {
    pub width: Option<Value>,
    pub height: Option<Value>,
    pub duration_s: Option<f64>,
    pub codecs: Vec<String>,
}

/// `isinstance(v, int)` (a bool is an int) as the JSON number pydantic writes for an `int` field.
fn int_field(value: Option<&Json>) -> Option<Value> {
    match value {
        Some(Json::Bool(b)) => Some(Value::from(i64::from(*b))),
        Some(Json::Int(digits)) => Some(int_value(digits)),
        _ => None,
    }
}

/// `_dimensions`: width and height from `Composite:ImageSize` or the first video stream, the
/// container's duration and every stream's codec.
pub fn dimensions(tags: &[(String, Json)], probe: Option<&Json>) -> Result<Dimensions, PyError> {
    let mut out = Dimensions::default();
    if let Some(Json::Str(size)) = lookup(tags, "Composite:ImageSize") {
        let parts: Vec<&str> = size.split(pystr::is_space).filter(|p| !p.is_empty()).collect();
        if parts.len() == 2 && parts.iter().all(|p| p.chars().all(is_digit)) {
            out.width = Some(digits_value(parts[0])?);
            out.height = Some(digits_value(parts[1])?);
        }
    }
    let Some(probe) = probe.filter(|p| p.truthy()) else {
        return Ok(out);
    };
    for stream in iterate(probe.get("streams"))? {
        if !matches!(stream, Json::Dict(_)) {
            continue;
        }
        if let Some(codec) = stream.get("codec_name").filter(|c| c.truthy()) {
            out.codecs.push(py_str(codec));
        }
        if stream.get("codec_type") == Some(&Json::Str("video".to_owned())) && out.width.is_none() {
            let (w, h) = (int_field(stream.get("width")), int_field(stream.get("height")));
            if w.is_some() && h.is_some() {
                out.width = w;
                out.height = h;
            }
        }
    }
    let fmt = probe.get("format");
    let raw = match fmt {
        Some(Json::Dict(_)) => fmt.and_then(|f| f.get("duration")),
        Some(v) if v.truthy() => {
            return Err(PyError::new(
                "AttributeError",
                format!("'{}' object has no attribute 'get'", v.type_name()),
            ));
        }
        _ => None,
    };
    out.duration_s = match raw {
        None | Some(Json::Null) => None,
        Some(Json::Str(s)) => str_to_float(s),
        Some(n @ (Json::Bool(_) | Json::Int(_) | Json::Float(_))) => number_to_float(n)?,
        Some(_) => None,
    };
    Ok(out)
}

/// `str.isdigit()` for one character: the decimal digits (`Nd`) and the other characters with a
/// digit value (superscripts, circled digits; Unicode 15.0 as Python 3.12 has it), which `int()`
/// refuses.
fn is_digit(c: char) -> bool {
    pystr::digit_value(c).is_some() || is_other_digit(c)
}

fn is_other_digit(c: char) -> bool {
    matches!(c,
        '\u{b2}'..='\u{b3}' | '\u{b9}' | '\u{1369}'..='\u{1371}' | '\u{19da}' | '\u{2070}' | '\u{2074}'..='\u{2079}'
        | '\u{2080}'..='\u{2089}' | '\u{2460}'..='\u{2468}' | '\u{2474}'..='\u{247c}' | '\u{2488}'..='\u{2490}'
        | '\u{24ea}' | '\u{24f5}'..='\u{24fd}' | '\u{24ff}' | '\u{2776}'..='\u{277e}' | '\u{2780}'..='\u{2788}'
        | '\u{278a}'..='\u{2792}' | '\u{10a40}'..='\u{10a43}' | '\u{10e60}'..='\u{10e68}' | '\u{11052}'..='\u{1105a}'
        | '\u{1f100}'..='\u{1f10a}')
}

/// `int(text)` of `isdigit()` characters, as a JSON number: a digit that isn't decimal is
/// `ValueError`.
fn digits_value(text: &str) -> Result<Value, PyError> {
    if text.chars().any(is_other_digit) {
        return Err(PyError::new(
            "ValueError",
            format!("invalid literal for int() with base 10: {}", pystr::repr(text)),
        ));
    }
    let ascii: String = text
        .chars()
        .map(|c| pystr::digit_value(c).and_then(|d| char::from_digit(d, 10)).unwrap_or(c))
        .collect();
    let trimmed = ascii.trim_start_matches('0');
    Ok(int_value(if trimmed.is_empty() { "0" } else { trimmed }))
}

#[cfg(test)]
mod tests {
    use super::*;

    type Case = (&'static str, Option<&'static str>, Option<(&'static str, bool)>);

    #[test]
    fn datetimes_parse_as_the_python_tests_say() {
        let cases: [Case; 9] = [
            ("2026:10:03 14:05:06", None, Some(("2026-10-03T14:05:06", false))),
            ("2026:10:03 14:05:06", Some("+02:00"), Some(("2026-10-03T14:05:06+02:00", true))),
            ("2026:10:03 14:05:06.25-05:30", None, Some(("2026-10-03T14:05:06.250000-05:30", true))),
            ("2026-10-03T12:05:06.000000Z", None, Some(("2026-10-03T12:05:06+00:00", true))),
            ("2026-10-03T14:05:06+0200", None, Some(("2026-10-03T14:05:06+02:00", true))),
            ("2026:10:03", None, Some(("2026-10-03", false))),
            ("0000:00:00 00:00:00", None, None),
            ("2026:13:40 99:00:00", None, None),
            ("yesterday", None, None),
        ];
        for (raw, offset, expected) in cases {
            assert_eq!(
                parse_datetime(raw, offset),
                expected.map(|(iso, zone)| (iso.to_owned(), zone)),
                "{raw}"
            );
        }
    }

    #[test]
    fn iso6709_forms() {
        assert_eq!(parse_iso6709("+48.8584+002.2945+035.000/"), Some((48.8584, 2.2945, Some(35.0))));
        assert_eq!(parse_iso6709("-33.8688+151.2093/"), Some((-33.8688, 151.2093, None)));
        let (lat, lon, _) = parse_iso6709("+4851.504+00217.670/").unwrap();
        assert_eq!(((lat * 1e4).round() / 1e4, (lon * 1e4).round() / 1e4), (48.8584, 2.2945));
        assert_eq!(parse_iso6709("+95.0+000.0/"), None);
        assert_eq!(parse_iso6709("nonsense"), None);
    }
}
