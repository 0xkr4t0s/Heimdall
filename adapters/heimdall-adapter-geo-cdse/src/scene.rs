//! What a scene's name says: collection, time, and for radar the mode and polarisation. Pure.
//!
//! Sentinel Hub picks data by time, not by product name, so a chosen scene is rendered by asking for
//! the few minutes it was taken in.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use time::format_description::BorrowedFormatItem;
use time::macros::format_description;
use time::{Duration, OffsetDateTime, PrimitiveDateTime};

/// A catalogue collection this adapter reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Collection {
    /// Optical, 13 bands, corrected for the atmosphere.
    #[serde(rename = "sentinel-2-l2a")]
    Sentinel2,
    /// Radar, ground range detected.
    #[serde(rename = "sentinel-1-grd")]
    Sentinel1,
}

impl Collection {
    /// Its id in the catalogue, which is also its type in Sentinel Hub.
    pub const fn id(self) -> &'static str {
        match self {
            Collection::Sentinel2 => "sentinel-2-l2a",
            Collection::Sentinel1 => "sentinel-1-grd",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Collection::Sentinel2 => "Sentinel-2",
            Collection::Sentinel1 => "Sentinel-1",
        }
    }
}

/// How a radar scene was taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Radar {
    /// Sentinel Hub's acquisition mode: `IW`, `EW` or `SM`.
    pub mode: &'static str,
    /// `HIGH` or `MEDIUM`.
    pub resolution: &'static str,
    /// `SH`, `SV`, `DH` or `DV`.
    pub polarization: String,
}

impl Radar {
    /// The band with the same polarisation sent and received.
    pub fn co(&self) -> &'static str {
        if self.polarization.ends_with('V') { "VV" } else { "HH" }
    }

    /// The band with the other polarisation received, for scenes that have it.
    pub fn cross(&self) -> Option<&'static str> {
        match self.polarization.as_str() {
            "DV" => Some("VH"),
            "DH" => Some("HV"),
            _ => None,
        }
    }
}

/// A scene, read from its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scene {
    pub id: String,
    pub collection: Collection,
    /// Sentinel-2: when the satellite started the strip this tile was cut from. Sentinel-1: when the
    /// scene starts.
    pub start: OffsetDateTime,
    /// Sentinel-1: when the scene ends.
    pub end: Option<OffsetDateTime>,
    pub radar: Option<Radar>,
}

/// Before a Sentinel-2 strip's start, in case clocks round differently.
const STRIP_BEFORE: Duration = Duration::minutes(1);
/// The longest a Sentinel-2 strip runs after its start. A tile's own time lies somewhere in it.
/// Copernicus says a window under 50 minutes never holds two passes, even near the poles.
const STRIP_AFTER: Duration = Duration::minutes(40);

static SENTINEL_2: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)] // a constant pattern
    Regex::new(
        r"^S2[A-D]_MSIL2A_([0-9]{8}T[0-9]{6})_N[0-9]{4}_R[0-9]{3}_T[0-9]{2}[A-Z]{3}_[0-9]{8}T[0-9]{6}$",
    )
    .unwrap()
});

static SENTINEL_1: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used)] // a constant pattern
    Regex::new(
        r"^S1[A-D]_(IW|EW|S[1-6])_GRD([HM])_1S(SH|SV|DH|DV)_([0-9]{8}T[0-9]{6})_([0-9]{8}T[0-9]{6})_[0-9]{6}_[0-9A-F]{6}_[0-9A-F]{4}(_COG)?$",
    )
    .unwrap()
});

const STAMP: &[BorrowedFormatItem<'_>] = format_description!("[year][month][day]T[hour][minute][second]");
const ZULU: &[BorrowedFormatItem<'_>] = format_description!("[year]-[month]-[day]T[hour]:[minute]:[second]Z");

fn stamp(text: &str) -> Option<OffsetDateTime> {
    PrimitiveDateTime::parse(text, STAMP).ok().map(PrimitiveDateTime::assume_utc)
}

/// `2026-06-14T10:05:59Z`.
pub fn zulu(at: OffsetDateTime) -> String {
    at.to_offset(time::UtcOffset::UTC).format(ZULU).unwrap_or_default()
}

impl Scene {
    /// Reads a scene's name; None when it isn't a Sentinel-2 L2A or Sentinel-1 GRD one.
    pub fn parse(id: &str) -> Option<Self> {
        if let Some(c) = SENTINEL_2.captures(id) {
            return Some(Self {
                id: id.to_owned(),
                collection: Collection::Sentinel2,
                start: stamp(&c[1])?,
                end: None,
                radar: None,
            });
        }
        let c = SENTINEL_1.captures(id)?;
        let (start, end) = (stamp(&c[4])?, stamp(&c[5])?);
        if end < start {
            return None;
        }
        Some(Self {
            id: id.to_owned(),
            collection: Collection::Sentinel1,
            start,
            end: Some(end),
            radar: Some(Radar {
                mode: match &c[1] {
                    "IW" => "IW",
                    "EW" => "EW",
                    _ => "SM",
                },
                resolution: if &c[2] == "H" { "HIGH" } else { "MEDIUM" },
                polarization: c[3].to_owned(),
            }),
        })
    }

    /// The time window that holds this scene and no other pass.
    pub fn window(&self) -> (OffsetDateTime, OffsetDateTime) {
        match self.end {
            // The name drops the fraction of a second.
            Some(end) => (self.start, end + Duration::seconds(1)),
            None => (self.start - STRIP_BEFORE, self.start + STRIP_AFTER),
        }
    }

    /// The scene's own pixel size in metres, for the bands `style` uses.
    pub fn native_m(&self, style: Style) -> f64 {
        match &self.radar {
            Some(radar) if radar.resolution == "MEDIUM" => 40.0,
            Some(radar) if radar.mode == "EW" => 25.0,
            None if style == Style::Swir => 20.0,
            _ => 10.0,
        }
    }

    /// The style a render uses when the input names none.
    pub fn default_style(&self) -> Style {
        match &self.radar {
            None => Style::TrueColor,
            Some(radar) if radar.cross().is_some() => Style::Radar,
            Some(_) => Style::RadarGray,
        }
    }

    /// The Sentinel Hub script that draws `style`, or None when this scene can't be drawn so.
    pub fn evalscript(&self, style: Style) -> Option<String> {
        match (style, &self.radar) {
            (Style::TrueColor, None) => Some(include_str!("evalscripts/true_color.js").to_owned()),
            (Style::FalseColor, None) => Some(include_str!("evalscripts/false_color.js").to_owned()),
            (Style::Swir, None) => Some(include_str!("evalscripts/swir.js").to_owned()),
            (Style::Radar, Some(radar)) => radar.cross().map(|cross| {
                include_str!("evalscripts/radar.js").replace("__CO__", radar.co()).replace("__CROSS__", cross)
            }),
            (Style::RadarGray, Some(radar)) => {
                Some(include_str!("evalscripts/radar_gray.js").replace("__CO__", radar.co()))
            }
            _ => None,
        }
    }
}

/// How a scene is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Style {
    TrueColor,
    FalseColor,
    Swir,
    Radar,
    RadarGray,
}

impl Style {
    pub const ALL: [Style; 5] =
        [Style::TrueColor, Style::FalseColor, Style::Swir, Style::Radar, Style::RadarGray];

    pub const fn as_str(self) -> &'static str {
        match self {
            Style::TrueColor => "true_color",
            Style::FalseColor => "false_color",
            Style::Swir => "swir",
            Style::Radar => "radar",
            Style::RadarGray => "radar_gray",
        }
    }
}

#[cfg(test)]
mod tests {
    use time::macros::datetime;

    use super::*;

    const S2: &str = "S2B_MSIL2A_20261114T221759_N0513_R115_T04VDL_20261114T223616";
    const S1: &str = "S1C_EW_GRDM_1SDH_20261129T175651_20261129T175752_010555_0151AF_1822_COG";

    #[test]
    fn an_optical_name_gives_the_strip_and_its_window() {
        let scene = Scene::parse(S2).unwrap();
        assert_eq!(
            (scene.collection, scene.start),
            (Collection::Sentinel2, datetime!(2026-11-14 22:17:59 UTC))
        );
        let (from, to) = scene.window();
        assert_eq!((zulu(from), zulu(to)), ("2026-11-14T22:16:59Z".into(), "2026-11-14T22:57:59Z".into()));
        assert!(to - from < Duration::minutes(50));
        assert_eq!(scene.default_style(), Style::TrueColor);
        assert_eq!((scene.native_m(Style::TrueColor), scene.native_m(Style::Swir)), (10.0, 20.0));
    }

    #[test]
    fn a_radar_name_gives_mode_polarisation_and_window() {
        let scene = Scene::parse(S1).unwrap();
        let radar = scene.radar.clone().unwrap();
        assert_eq!((radar.mode, radar.resolution, radar.polarization.as_str()), ("EW", "MEDIUM", "DH"));
        assert_eq!((radar.co(), radar.cross()), ("HH", Some("HV")));
        let (from, to) = scene.window();
        assert_eq!((zulu(from), zulu(to)), ("2026-11-29T17:56:51Z".into(), "2026-11-29T17:57:53Z".into()));
        assert!((scene.native_m(Style::Radar) - 40.0).abs() < f64::EPSILON);
        let single = Scene::parse(&S1.replace("1SDH", "1SSV")).unwrap();
        assert_eq!(single.default_style(), Style::RadarGray);
        assert_eq!(single.evalscript(Style::Radar), None);
        assert!(single.evalscript(Style::RadarGray).unwrap().contains("s.VV"));
        // Strip-map beams are one mode to Sentinel Hub.
        assert_eq!(Scene::parse(&S1.replace("_EW_", "_S3_")).unwrap().radar.unwrap().mode, "SM");
    }

    #[test]
    fn other_names_are_refused() {
        for bad in [
            "",
            "S2B_MSIL1C_20261114T221759_N0513_R115_T04VDL_20261114T223616", // not corrected (L1C)
            "S2B_MSIL2A_20261314T221759_N0513_R115_T04VDL_20261114T223616", // month 13
            "S1C_IW_SLC__1SDV_20261129T175651_20261129T175752_010555_0151AF_1822",
            "S1C_EW_GRDM_1SDH_20261129T175752_20261129T175651_010555_0151AF_1822_COG", // ends before it starts
            "S2B_MSIL2A_20261114T221759_N0513_R115_T04VDL_20261114T223616/../x",
            "S2B_MSIL2A_20261114T221759_N0513_R115_T04VDL_20261114T223616\n",
        ] {
            assert_eq!(Scene::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn every_script_draws_four_bands_and_leaves_no_placeholder() {
        let (s2, s1) = (Scene::parse(S2).unwrap(), Scene::parse(S1).unwrap());
        for style in Style::ALL {
            let drawn: Vec<String> = [&s2, &s1].iter().filter_map(|s| s.evalscript(style)).collect();
            let [script] = &drawn[..] else { panic!("{style:?} fits one kind of scene") };
            assert!(script.starts_with("//VERSION=3\n"), "{style:?}");
            assert!(script.contains("bands: 4") && script.contains("s.dataMask"), "{style:?}");
            assert!(!script.contains("__"), "{style:?}");
        }
    }
}
