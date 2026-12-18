//! The GeoJSON a candidate or a `within` constraint may be (WGS 84 lon/lat; Python `Point`,
//! `Polygon`, `MultiPolygon`, `Geometry`, `Area`).
//!
//! Every position is checked for range and every ring for closure, as the reference does, and each
//! is written back as it came in (2 or 3 numbers, as floats).

use crate::lax;
use serde::de::Error as _;
use serde::ser::SerializeSeq;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

/// A position: longitude, latitude and an optional third number the reference keeps but never
/// reads.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Position {
    /// Longitude, -180 to 180.
    pub lon: f64,
    /// Latitude, -90 to 90.
    pub lat: f64,
    /// A third number (elevation), unchecked.
    pub z: Option<f64>,
}

impl Position {
    /// A checked position.
    pub fn new(lon: f64, lat: f64) -> Result<Self, String> {
        let p = Self { lon, lat, z: None };
        p.check()?;
        Ok(p)
    }

    fn check(&self) -> Result<(), String> {
        if (-180.0..=180.0).contains(&self.lon) && (-90.0..=90.0).contains(&self.lat) {
            Ok(())
        } else {
            Err(format!("position out of range (lon, lat): [{}, {}]", self.lon, self.lat))
        }
    }

    fn from_values(items: &[Value]) -> Result<Self, String> {
        if !(2..=3).contains(&items.len()) {
            return Err("a position has 2 or 3 numbers".to_owned());
        }
        let p = Self {
            lon: lax::float(&items[0])?,
            lat: lax::float(&items[1])?,
            z: items.get(2).map(lax::float).transpose()?,
        };
        p.check()?;
        Ok(p)
    }
}

impl Serialize for Position {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut seq = s.serialize_seq(Some(if self.z.is_some() { 3 } else { 2 }))?;
        seq.serialize_element(&self.lon)?;
        seq.serialize_element(&self.lat)?;
        if let Some(z) = self.z {
            seq.serialize_element(&z)?;
        }
        seq.end()
    }
}

impl<'de> Deserialize<'de> for Position {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::from_values(&Vec::<Value>::deserialize(d)?).map_err(D::Error::custom)
    }
}

/// A closed linear ring: at least 4 positions, the last equal to the first in lon and lat.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Ring(pub Vec<Position>);

impl<'de> Deserialize<'de> for Ring {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let ring = Vec::<Position>::deserialize(d)?;
        match (ring.first(), ring.last()) {
            (Some(a), Some(b)) if ring.len() >= 4 && a.lon == b.lon && a.lat == b.lat => Ok(Self(ring)),
            _ => Err(D::Error::custom("a polygon ring needs at least 4 positions and must be closed")),
        }
    }
}

fn de_rings<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Ring>, D::Error> {
    let rings = Vec::<Ring>::deserialize(d)?;
    if (1..=100).contains(&rings.len()) {
        Ok(rings)
    } else {
        Err(D::Error::custom("a polygon has 1 to 100 rings"))
    }
}

fn de_polygons<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Vec<Ring>>, D::Error> {
    // The reference bounds the polygon count only; a polygon of the list may have no rings.
    let polygons = Vec::<Vec<Ring>>::deserialize(d)?;
    if (1..=500).contains(&polygons.len()) {
        Ok(polygons)
    } else {
        Err(D::Error::custom("a multipolygon has 1 to 500 polygons"))
    }
}

/// What a candidate may be.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
#[serde(tag = "type", deny_unknown_fields)]
pub enum Geometry {
    /// A point.
    Point {
        /// The position.
        coordinates: Position,
    },
    /// A polygon: an outer ring and up to 99 holes.
    Polygon {
        /// The rings.
        #[serde(deserialize_with = "de_rings")]
        coordinates: Vec<Ring>,
    },
    /// Several polygons.
    MultiPolygon {
        /// The polygons.
        #[serde(deserialize_with = "de_polygons")]
        coordinates: Vec<Vec<Ring>>,
    },
}

/// What a `within` or `not_within` constraint, or a searched area, may be.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
#[serde(tag = "type", deny_unknown_fields)]
pub enum Area {
    /// A polygon.
    Polygon {
        /// The rings.
        #[serde(deserialize_with = "de_rings")]
        coordinates: Vec<Ring>,
    },
    /// Several polygons.
    MultiPolygon {
        /// The polygons.
        #[serde(deserialize_with = "de_polygons")]
        coordinates: Vec<Vec<Ring>>,
    },
}

impl From<Area> for Geometry {
    fn from(area: Area) -> Self {
        match area {
            Area::Polygon { coordinates } => Self::Polygon { coordinates },
            Area::MultiPolygon { coordinates } => Self::MultiPolygon { coordinates },
        }
    }
}

crate::lax::object_only!(Geometry, Area);
