//! Constraints: one thing a clue implies about where the picture is (13 §5.4; Python `CountryIn`
//! … `Viewpoint` and the `Constraint` union).
//!
//! A constraint is `{"kind": …, "value": …}`. Values are checked as the reference checks them:
//! country codes are upper-cased, de-duplicated and sorted; rings must close; bands, angles and
//! windows must be in range.

use crate::datetime::{self, PyDateTime};
use crate::geojson::{Area, Position};
use crate::lax;
use regex::Regex;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::LazyLock;

/// One constraint (13 §5.4).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
#[serde(tag = "kind", content = "value", deny_unknown_fields, rename_all = "snake_case")]
pub enum Constraint {
    /// The picture is in one of these countries.
    CountryIn(CountryCodes),
    /// The picture is in none of these countries.
    CountryNotIn(CountryCodes),
    /// The picture is inside this area.
    Within(Area),
    /// The picture is outside this area.
    NotWithin(Area),
    /// The picture is between these latitudes.
    LatBand(LatBand),
    /// The picture is in one of these WWF biomes.
    Biome(Biomes),
    /// The picture is near an OpenStreetMap feature.
    NearFeature(NearFeatureValue),
    /// The sun is where the shadows say.
    Sun(SunValue),
    /// Traffic drives on this side.
    DrivingSide(Side),
    /// The picture was taken in this window.
    TimeRange(TimeRangeValue),
    /// The picture was taken from here, looking this way.
    Viewpoint(ViewpointValue),
}

impl Constraint {
    /// The kind, as stored.
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::CountryIn(_) => "country_in",
            Self::CountryNotIn(_) => "country_not_in",
            Self::Within(_) => "within",
            Self::NotWithin(_) => "not_within",
            Self::LatBand(_) => "lat_band",
            Self::Biome(_) => "biome",
            Self::NearFeature(_) => "near_feature",
            Self::Sun(_) => "sun",
            Self::DrivingSide(_) => "driving_side",
            Self::TimeRange(_) => "time_range",
            Self::Viewpoint(_) => "viewpoint",
        }
    }
}

static ISO2: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z]{2}\z").expect("a valid pattern"));

/// 1 to 260 ISO 3166-1 alpha-2 codes, normalised: trimmed, upper case, unique, sorted. Only the
/// shape is checked (two letters), not that the code is assigned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct CountryCodes(pub Vec<String>);

impl<'de> Deserialize<'de> for CountryCodes {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let given = Vec::<String>::deserialize(d)?;
        if !(1..=260).contains(&given.len()) {
            return Err(D::Error::custom("a country list has 1 to 260 codes"));
        }
        let mut codes: Vec<String> = given.iter().map(|c| lax::py_strip(c).to_uppercase()).collect();
        let bad: Vec<&String> = codes.iter().filter(|c| !ISO2.is_match(c)).collect();
        if !bad.is_empty() {
            return Err(D::Error::custom(format!("not ISO 3166-1 alpha-2 codes: {bad:?}")));
        }
        codes.sort();
        codes.dedup();
        Ok(Self(codes))
    }
}

/// `[min, max]` latitudes, with -90 ≤ min ≤ max ≤ 90.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(transparent)]
pub struct LatBand(pub [f64; 2]);

impl<'de> Deserialize<'de> for LatBand {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let items = Vec::<Value>::deserialize(d)?;
        let [lo, hi] = items.as_slice() else {
            return Err(D::Error::custom("lat_band has 2 numbers"));
        };
        let (lo, hi) = (lax::float(lo).map_err(D::Error::custom)?, lax::float(hi).map_err(D::Error::custom)?);
        if -90.0 <= lo && lo <= hi && hi <= 90.0 {
            Ok(Self([lo, hi]))
        } else {
            Err(D::Error::custom("lat_band is [min, max] with -90 <= min <= max <= 90"))
        }
    }
}

/// 1 to 14 WWF terrestrial ecoregion biome codes (1–14), as given (duplicates kept).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Biomes(pub Vec<i64>);

impl<'de> Deserialize<'de> for Biomes {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let items = Vec::<Value>::deserialize(d)?;
        if !(1..=14).contains(&items.len()) {
            return Err(D::Error::custom("biome has 1 to 14 codes"));
        }
        let codes = items.iter().map(lax::int).collect::<Result<Vec<_>, _>>().map_err(D::Error::custom)?;
        if codes.iter().all(|c| (1..=14).contains(c)) {
            Ok(Self(codes))
        } else {
            Err(D::Error::custom("biome codes are 1 to 14"))
        }
    }
}

fn de_tags<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<String, Option<String>>, D::Error> {
    let tags = BTreeMap::<String, Option<String>>::deserialize(d)?;
    if (1..=10).contains(&tags.len()) { Ok(tags) } else { Err(D::Error::custom("tags has 1 to 10 entries")) }
}

fn de_distance<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    let v = lax::de_f64(d)?;
    if v > 0.0 && v <= 50_000.0 { Ok(v) } else { Err(D::Error::custom("distance_m is > 0 and <= 50000")) }
}

const fn default_distance() -> f64 {
    200.0
}

/// An OpenStreetMap feature to look for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
#[serde(deny_unknown_fields)]
pub struct FeatureFilter {
    /// OSM tags; `None` means the key with any value (`{"amenity": "place_of_worship", "name": None}`).
    #[serde(deserialize_with = "de_tags")]
    pub tags: BTreeMap<String, Option<String>>,
    /// How near, in metres (0 < d ≤ 50 000; default 200).
    #[serde(default = "default_distance", deserialize_with = "de_distance")]
    pub distance_m: f64,
}

/// The value of a `near_feature` constraint: a feature, and others that must be near the same place.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
#[serde(deny_unknown_fields)]
pub struct NearFeatureValue {
    /// OSM tags; `None` means the key with any value.
    #[serde(deserialize_with = "de_tags")]
    pub tags: BTreeMap<String, Option<String>>,
    /// How near, in metres (0 < d ≤ 50 000; default 200).
    #[serde(default = "default_distance", deserialize_with = "de_distance")]
    pub distance_m: f64,
    /// Other features that must be within their `distance_m` of the same place (at most 5).
    #[serde(default, deserialize_with = "lax::de_vec_max::<_, _, 5>")]
    pub co_occurs: Vec<FeatureFilter>,
}

fn de_heading<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    let v = lax::de_f64(d)?;
    if (0.0..360.0).contains(&v) { Ok(v) } else { Err(D::Error::custom("an angle is >= 0 and < 360")) }
}

fn de_elevation<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    match lax::de_opt_f64(d)? {
        Some(v) if !(-90.0..=90.0).contains(&v) => Err(D::Error::custom("elevation_deg is -90 to 90")),
        v => Ok(v),
    }
}

fn de_sun_tolerance<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    let v = lax::de_f64(d)?;
    if v > 0.0 && v <= 90.0 { Ok(v) } else { Err(D::Error::custom("tolerance_deg is > 0 and <= 90")) }
}

const fn default_sun_tolerance() -> f64 {
    10.0
}

#[derive(Deserialize)]
#[serde(remote = "Self")]
#[serde(deny_unknown_fields)]
struct SunValueIn {
    #[serde(deserialize_with = "de_heading")]
    azimuth_deg: f64,
    #[serde(default, deserialize_with = "de_elevation")]
    elevation_deg: Option<f64>,
    #[serde(default = "default_sun_tolerance", deserialize_with = "de_sun_tolerance")]
    tolerance_deg: f64,
    #[serde(default, deserialize_with = "datetime::de_opt")]
    time_from: Option<PyDateTime>,
    #[serde(default, deserialize_with = "datetime::de_opt")]
    time_to: Option<PyDateTime>,
}

/// The value of a `sun` constraint: where the sun was, and when the picture may have been taken.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "SunValueIn")]
pub struct SunValue {
    /// Sun azimuth, 0 ≤ a < 360.
    pub azimuth_deg: f64,
    /// Sun elevation, -90 to 90.
    pub elevation_deg: Option<f64>,
    /// How far off the measured angles may be (0 < t ≤ 90; default 10).
    pub tolerance_deg: f64,
    /// Earliest time (no zone means UTC).
    pub time_from: Option<PyDateTime>,
    /// Latest time.
    pub time_to: Option<PyDateTime>,
}

impl TryFrom<SunValueIn> for SunValue {
    type Error = &'static str;

    fn try_from(v: SunValueIn) -> Result<Self, Self::Error> {
        if let (Some(from), Some(to)) = (v.time_from, v.time_to)
            && from.utc() > to.utc()
        {
            return Err("sun: time_from is after time_to");
        }
        Ok(Self {
            azimuth_deg: v.azimuth_deg,
            elevation_deg: v.elevation_deg,
            tolerance_deg: v.tolerance_deg,
            time_from: v.time_from,
            time_to: v.time_to,
        })
    }
}

/// Which side traffic drives on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    /// Left-hand traffic.
    Left,
    /// Right-hand traffic.
    Right,
}

#[derive(Deserialize)]
#[serde(remote = "Self")]
#[serde(deny_unknown_fields)]
struct TimeRangeIn {
    #[serde(default, deserialize_with = "datetime::de_opt")]
    earliest: Option<PyDateTime>,
    #[serde(default, deserialize_with = "datetime::de_opt")]
    latest: Option<PyDateTime>,
}

/// The value of a `time_range` constraint: at least one end.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "TimeRangeIn")]
pub struct TimeRangeValue {
    /// Earliest time (no zone means UTC).
    pub earliest: Option<PyDateTime>,
    /// Latest time.
    pub latest: Option<PyDateTime>,
}

impl TryFrom<TimeRangeIn> for TimeRangeValue {
    type Error = &'static str;

    fn try_from(v: TimeRangeIn) -> Result<Self, Self::Error> {
        match (v.earliest, v.latest) {
            (None, None) => Err("time_range needs earliest, latest or both"),
            (Some(a), Some(b)) if a.utc() > b.utc() => Err("time_range: earliest is after latest"),
            (earliest, latest) => Ok(Self { earliest, latest }),
        }
    }
}

fn de_view_tolerance<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    let v = lax::de_f64(d)?;
    if v > 0.0 && v <= 180.0 { Ok(v) } else { Err(D::Error::custom("tolerance_deg is > 0 and <= 180")) }
}

const fn default_view_tolerance() -> f64 {
    15.0
}

fn de_fov<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    match lax::de_opt_f64(d)? {
        Some(v) if !(v > 0.0 && v <= 360.0) => Err(D::Error::custom("fov_deg is > 0 and <= 360")),
        v => Ok(v),
    }
}

/// The value of a `viewpoint` constraint: where the camera stood and which way it looked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
#[serde(deny_unknown_fields)]
pub struct ViewpointValue {
    /// The camera position.
    pub point: Position,
    /// The heading, 0 ≤ h < 360.
    #[serde(deserialize_with = "de_heading")]
    pub heading_deg: f64,
    /// How far off the heading may be (0 < t ≤ 180; default 15).
    #[serde(default = "default_view_tolerance", deserialize_with = "de_view_tolerance")]
    pub tolerance_deg: f64,
    /// Field of view (0 < f ≤ 360).
    #[serde(default, deserialize_with = "de_fov")]
    pub fov_deg: Option<f64>,
}

crate::lax::object_only!(Constraint, FeatureFilter, NearFeatureValue, ViewpointValue);
crate::lax::object_only!(de: SunValueIn, TimeRangeIn);
