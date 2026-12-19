//! Pure parsing of Nominatim `format=jsonv2` answers (`/search` and `/reverse`) into places (04 §3
//! rule 2). Port of `geo_nominatim/parse.py`.
//!
//! The answer comes as [`PyJson`] (what `json.loads` made of it), and every field is read the way
//! the reference reads it: `float()` on the coordinates (so `"50.05"`, `true` and `" 1_5 "` are
//! numbers), `isinstance(x, int)` on the ids (so `true` is the id `1`), `str()` on the names, and
//! truthiness where the reference asks `if item.get(...)`.

use std::collections::BTreeMap;

use heimdall_adapter_sdk::pyjson::PyJson;
use heimdall_adapter_sdk::{pyfloat, pystr};
use serde::Serialize;

/// One place, as `NominatimPlace.model_dump(mode="json")` writes it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NominatimPlace {
    /// `node`, `way` or `relation`; None for places Nominatim made up (postcodes).
    pub osm_type: Option<String>,
    /// None also for an id outside 64 bits (a difference from the reference, which keeps it).
    pub osm_id: Option<i64>,
    pub name: Option<String>,
    pub display_name: String,
    pub lat: f64,
    pub lon: f64,
    /// The main OSM tag key, e.g. `amenity`.
    pub category: Option<String>,
    /// Its value, e.g. `place_of_worship`.
    #[serde(rename = "type")]
    pub kind: Option<String>,
    /// 4 country … 30 a building or POI.
    pub place_rank: Option<i64>,
    pub importance: Option<f64>,
    /// `[west, south, east, north]`.
    pub bbox: Option<Vec<f64>>,
    pub address: BTreeMap<String, String>,
    /// The feature on openstreetmap.org.
    pub url: Option<String>,
}

/// Why an answer gave no places.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseFail {
    /// The reference's `ParseError`, with its message.
    NotAnAnswer(String),
    /// An exception the reference doesn't catch (`OverflowError: …`), as `Type: message`.
    Uncaught(String),
}

fn not_an_answer(msg: &str) -> ParseFail {
    ParseFail::NotAnAnswer(msg.to_owned())
}

/// `float(text)`: CPython first turns every non-ASCII decimal digit into its ASCII digit and every
/// non-ASCII space into `' '`, then reads the ASCII text.
fn float_text(text: &str) -> Option<f64> {
    let ascii: String = text
        .chars()
        .map(|c| {
            if c.is_ascii() {
                c
            } else if let Some(d) = pystr::digit_value(c) {
                char::from_digit(d, 10).unwrap_or(c)
            } else if pystr::is_space(c) {
                ' '
            } else {
                c
            }
        })
        .collect();
    pyfloat::parse(&ascii)
}

/// `_float(value)`: `float(value)`, None where Python raises `TypeError` or `ValueError`; an
/// integer too big for a float raises `OverflowError`, which the reference doesn't catch.
pub fn py_float(value: Option<&PyJson>) -> Result<Option<f64>, ParseFail> {
    Ok(match value {
        Some(PyJson::Bool(b)) => Some(if *b { 1.0 } else { 0.0 }),
        Some(PyJson::Float(f)) => Some(*f),
        Some(PyJson::Int(digits)) => {
            let f = digits.parse::<f64>().unwrap_or(f64::INFINITY);
            if f.is_infinite() {
                return Err(ParseFail::Uncaught(
                    "OverflowError: int too large to convert to float".to_owned(),
                ));
            }
            Some(f)
        }
        Some(PyJson::Str(s)) => float_text(s),
        _ => None,
    })
}

/// `isinstance(value, int)` (a bool is one) and the value pydantic keeps, with the text
/// `f"{value}"` writes. An integer outside 64 bits keeps its text but no value.
fn py_int(value: Option<&PyJson>) -> Option<(Option<i64>, String, bool)> {
    match value? {
        PyJson::Bool(b) => Some((Some(i64::from(*b)), if *b { "True" } else { "False" }.to_owned(), *b)),
        v @ PyJson::Int(digits) => Some((digits.parse().ok(), digits.clone(), v.truthy())),
        _ => None,
    }
}

/// `str(item[key]) if item.get(key) else None`.
fn text_if_truthy(item: &PyJson, key: &str) -> Option<String> {
    item.get(key).filter(|v| v.truthy()).map(PyJson::py_str)
}

/// `parse_place(item)`.
pub fn parse_place(item: &PyJson) -> Result<NominatimPlace, ParseFail> {
    if !matches!(item, PyJson::Dict(_)) {
        return Err(not_an_answer("a Nominatim place is not an object"));
    }
    let lat = py_float(item.get("lat"))?;
    let lon = py_float(item.get("lon"))?;
    let (Some(lat), Some(lon), true) = (lat, lon, item.get("display_name").is_some_and(PyJson::truthy))
    else {
        return Err(not_an_answer("a Nominatim place without position or display name"));
    };
    // [south, north, west, east], as strings.
    let mut bbox = None;
    if let Some(PyJson::List(box_)) = item.get("boundingbox")
        && box_.len() == 4
    {
        let mut values = Vec::with_capacity(4);
        for x in box_ {
            if let Some(v) = py_float(Some(x))? {
                values.push(v);
            }
        }
        if let [south, north, west, east] = values[..] {
            bbox = Some(vec![west, south, east, north]);
        }
    }
    let osm_type = match item.get("osm_type") {
        Some(PyJson::Str(s)) if *s == "node" || *s == "way" || *s == "relation" => Some(s.to_string()),
        _ => None,
    };
    let osm_id = py_int(item.get("osm_id"));
    let address = match item.get("address") {
        Some(PyJson::Dict(pairs)) => pairs.iter().map(|(k, v)| (k.to_string(), v.py_str())).collect(),
        _ => BTreeMap::new(),
    };
    let place_rank = py_int(item.get("place_rank")).and_then(|(value, _, _)| value);
    let name = text_if_truthy(item, "name");
    let display_name = item.get("display_name").map(PyJson::py_str).unwrap_or_default();
    let category = text_if_truthy(item, "category");
    let kind = text_if_truthy(item, "type");
    let importance = py_float(item.get("importance"))?;
    let url = match (&osm_type, &osm_id) {
        (Some(t), Some((_, text, true))) => Some(format!("https://www.openstreetmap.org/{t}/{text}")),
        _ => None,
    };
    Ok(NominatimPlace {
        osm_type,
        osm_id: osm_id.and_then(|(value, _, _)| value),
        name,
        display_name,
        lat,
        lon,
        category,
        kind,
        place_rank,
        importance,
        bbox,
        address,
        url,
    })
}

/// `parse_search(data)`: `/search` answers a list, empty when nothing matched.
pub fn parse_search(data: &PyJson) -> Result<Vec<NominatimPlace>, ParseFail> {
    let PyJson::List(items) = data else {
        return Err(not_an_answer("Nominatim search answer is not a list"));
    };
    items.iter().map(parse_place).collect()
}

/// `parse_reverse(data)`: `/reverse` answers one place, or `{"error": "Unable to geocode"}` where
/// there is nothing (open sea): None.
pub fn parse_reverse(data: &PyJson) -> Result<Option<NominatimPlace>, ParseFail> {
    if matches!(data, PyJson::Dict(_)) && data.get("error").is_some() && data.get("display_name").is_none() {
        return Ok(None);
    }
    parse_place(data).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn float_reads_text_as_python_does() {
        assert_eq!(float_text(" 1_5 "), Some(15.0));
        assert_eq!(float_text("\u{661}\u{662}"), Some(12.0));
        assert_eq!(float_text("\u{a0}12\u{2003}"), Some(12.0));
        assert_eq!(float_text("0x10"), None);
        assert_eq!(float_text("1__0"), None);
        assert!(float_text("nan").is_some_and(f64::is_nan));
    }
}
