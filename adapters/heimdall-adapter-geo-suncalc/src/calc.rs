//! The three modes: `position`, `times` and `latitudes` (the reference's `run_position`,
//! `run_times`, `run_latitudes`), and the result they return.

use heimdall_geoint_types::constraint::{Constraint, LatBand, SunValue};
use heimdall_geoint_types::datetime::PyDateTime;
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::py::{self, Crash, US_PER_DAY, US_PER_HOUR, US_PER_MINUTE};
use crate::solar::{self, SunPosition};
use crate::{Mode, SunInput};

/// `times` scans the window minute by minute.
pub const STEP_S: i64 = 60;
/// `latitudes` scans a meridian in 0.01-degree steps (about 1.1 km).
pub const LAT_STEP: f64 = 0.01;
pub const CIRCLE_POINTS: u32 = 360;

/// Why a mode stopped: a refused input (`InvalidInput`) or what the reference raises uncaught.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    Invalid(String),
    Crash(Crash),
}

impl From<Crash> for Stop {
    fn from(c: Crash) -> Self {
        Stop::Crash(c)
    }
}

/// The sun at one minute (`SunSample`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SunSample {
    pub time: PyDateTime,
    pub azimuth_deg: f64,
    pub elevation_deg: f64,
    /// Local apparent solar time, HH:MM.
    pub solar_time: String,
    pub shadow_bearing_deg: f64,
    /// Shadow length / object height; None when the sun is at or below the horizon.
    pub shadow_ratio: Option<f64>,
    #[serde(skip)]
    pub time_us: i64,
}

/// One run of matching minutes (`SunWindow`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SunWindow {
    pub time_from: PyDateTime,
    pub time_to: PyDateTime,
    /// The minute in the window that fits the measurement best.
    pub best: SunSample,
    /// How far the best minute is from the measured azimuth (or elevation, without one), degrees.
    pub error_deg: f64,
}

/// The run's one result (`SunResult`), written as `model_dump(mode="json")` writes it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SunResult {
    pub mode: Mode,
    pub position: Option<SunSample>,
    pub windows: Vec<SunWindow>,
    pub windows_total: i64,
    pub latitude_bands: Vec<[f64; 2]>,
    /// [lon, lat] of the point where the sun was overhead (latitudes mode).
    pub subsolar: Option<[f64; 2]>,
    pub constraints: Vec<Constraint>,
    pub geojson: Value,
}

impl SunResult {
    fn new(mode: Mode, features: Vec<Value>) -> Self {
        Self {
            mode,
            position: None,
            windows: Vec::new(),
            windows_total: 0,
            latitude_bands: Vec::new(),
            subsolar: None,
            constraints: Vec::new(),
            geojson: json!({"type": "FeatureCollection", "features": features}),
        }
    }
}

fn r(x: f64, nd: usize) -> f64 {
    py::round(x, nd)
}

/// `_az`: rounded to 3 places, then `% 360`.
fn az(x: f64) -> f64 {
    py::modulo(py::round(x, 3), 360.0)
}

fn solar_time(minutes: f64) -> String {
    let m = py::round_int(minutes).rem_euclid(1440);
    format!("{:02}:{:02}", m / 60, m % 60)
}

fn ratio(elevation: f64) -> Option<f64> {
    if elevation <= 0.0 { None } else { Some(r(1.0 / py::radians(elevation).tan(), 4)) }
}

fn dt(us: i64) -> PyDateTime {
    PyDateTime::from_offset(py::utc(us))
}

/// `sample(lat, lon, t)`, `t` already in UTC.
pub fn sample(lat: f64, lon: f64, t_us: i64) -> SunSample {
    let p = solar::sun_position(lat, lon, t_us);
    SunSample {
        time: dt(t_us),
        azimuth_deg: az(p.azimuth_deg),
        elevation_deg: r(p.elevation_deg, 3),
        solar_time: solar_time(p.solar_time_min),
        shadow_bearing_deg: az(p.azimuth_deg + 180.0),
        shadow_ratio: ratio(p.elevation_deg),
        time_us: t_us,
    }
}

fn azimuth_line(lat: f64, lon: f64, s: &SunSample, length_m: f64) -> Value {
    let (end_lat, end_lon) = solar::destination(lat, lon, s.azimuth_deg, length_m);
    json!({
        "type": "Feature",
        "geometry": {"type": "LineString", "coordinates": [[lon, lat], [r(end_lon, 6), r(end_lat, 6)]]},
        "properties": {
            "layer": "sun_azimuth",
            "time": py::isoformat(s.time_us),
            "azimuth_deg": s.azimuth_deg,
            "elevation_deg": s.elevation_deg,
        },
    })
}

fn point(lat: f64, lon: f64, layer: &str) -> Value {
    json!({"type": "Feature", "geometry": {"type": "Point", "coordinates": [lon, lat]}, "properties": {"layer": layer}})
}

fn need(inp: &SunInput, fields: &[(&str, bool)]) -> Result<(), Stop> {
    let missing: Vec<&str> = fields.iter().filter(|(_, present)| !present).map(|(name, _)| *name).collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(Stop::Invalid(format!("{} needs {}", inp.mode.as_str(), missing.join(", "))))
    }
}

/// An input time as a UTC instant (`t.astimezone(UTC)`), or Python's `OverflowError`.
pub fn utc_of(t: &PyDateTime) -> Result<i64, Crash> {
    let at = t.utc();
    let us = i64::try_from(at.unix_timestamp_nanos() / 1000).map_err(|_| Crash::date_out_of_range())?;
    py::in_range(us)
}

fn sun_constraint(azimuth: f64, elevation: f64, tolerance: f64, from_us: i64, to_us: i64) -> Constraint {
    Constraint::Sun(SunValue {
        azimuth_deg: azimuth,
        elevation_deg: Some(elevation),
        tolerance_deg: tolerance,
        time_from: Some(dt(from_us)),
        time_to: Some(dt(to_us)),
    })
}

// --- position -----------------------------------------------------------------------------

/// `run_position`.
pub fn run_position(inp: &SunInput, line_m: f64) -> Result<SunResult, Stop> {
    need(
        inp,
        &[
            ("latitude", inp.latitude.is_some()),
            ("longitude", inp.longitude.is_some()),
            ("time", inp.time.is_some()),
        ],
    )?;
    let (Some(lat), Some(lon), Some(time)) = (inp.latitude, inp.longitude, inp.time.as_ref()) else {
        unreachable!("checked by need")
    };
    let t = utc_of(time)?;
    let s = sample(lat, lon, t);
    let mut features = vec![point(lat, lon, "sun_observer")];
    let mut res_constraints = Vec::new();
    if s.elevation_deg > 0.0 {
        features.push(azimuth_line(lat, lon, &s, line_m));
        res_constraints.push(sun_constraint(s.azimuth_deg, s.elevation_deg, inp.azimuth_tolerance_deg, t, t));
    }
    let mut res = SunResult::new(Mode::Position, features);
    res.position = Some(s);
    res.constraints = res_constraints;
    Ok(res)
}

// --- times --------------------------------------------------------------------------------

/// `run_times`.
pub fn run_times(inp: &SunInput, max_days: f64, max_windows: i64, line_m: f64) -> Result<SunResult, Stop> {
    need(
        inp,
        &[
            ("latitude", inp.latitude.is_some()),
            ("longitude", inp.longitude.is_some()),
            ("time_from", inp.time_from.is_some()),
            ("time_to", inp.time_to.is_some()),
        ],
    )?;
    let (Some(lat), Some(lon), Some(time_from), Some(time_to)) =
        (inp.latitude, inp.longitude, inp.time_from.as_ref(), inp.time_to.as_ref())
    else {
        unreachable!("checked by need")
    };
    let (az_target, band) = (inp.azimuth(), inp.elevation_band());
    if az_target.is_none() && band.is_none() {
        return Err(Stop::Invalid(
            "times needs a shadow bearing or sun azimuth, a shadow ratio or sun elevation, or both"
                .to_owned(),
        ));
    }
    let start = utc_of(time_from)?;
    let end = utc_of(time_to)?;
    if end <= start {
        return Err(Stop::Invalid("time_to must be after time_from".to_owned()));
    }
    if end - start > py::timedelta(max_days, US_PER_DAY)? {
        return Err(Stop::Invalid(format!(
            "the window is at most {} days",
            heimdall_adapter_sdk::pyfloat::format_g(max_days)
        )));
    }
    let az_tol = inp.azimuth_tolerance_deg;

    // Largest miss in units of each tolerance (<= 1 matches), or None when the sun is down.
    let error = |p: &SunPosition| -> Option<f64> {
        if p.elevation_deg <= 0.0 {
            return None;
        }
        let mut worst = 0.0;
        if let Some(target) = az_target {
            worst = py::max(worst, solar::angle_diff(p.azimuth_deg, target) / az_tol);
        }
        if let Some((nominal, lo, hi)) = band {
            let e = p.elevation_deg;
            if e < lo || e > hi {
                return Some(2.0);
            }
            let half = if e >= nominal { hi - nominal } else { nominal - lo };
            worst = py::max(worst, if half > 0.0 { (e - nominal).abs() / half } else { 0.0 });
        }
        Some(worst)
    };

    // (from, to, best, best error)
    let mut windows: Vec<(i64, i64, i64, f64)> = Vec::new();
    let mut current: Option<(i64, i64, i64, f64)> = None;
    let steps = py::floor_div(py::total_seconds(end - start), 60.0);
    #[allow(clippy::cast_possible_truncation)] // at most a few hundred thousand minutes
    let steps = steps as i64;
    for i in 0..=steps {
        let t = start + i * STEP_S * py::US_PER_SECOND;
        match error(&solar::sun_position(lat, lon, t)) {
            Some(err) if err <= 1.0 => match current.as_mut() {
                None => current = Some((t, t, t, err)),
                Some(cur) => {
                    cur.1 = t;
                    if err < cur.3 {
                        cur.2 = t;
                        cur.3 = err;
                    }
                }
            },
            _ => {
                if let Some(cur) = current.take() {
                    windows.push(cur);
                }
            }
        }
    }
    if let Some(cur) = current.take() {
        windows.push(cur);
    }

    let total = windows.len();
    windows.sort_by(|a, b| a.3.partial_cmp(&b.3).unwrap_or(std::cmp::Ordering::Equal));
    let keep = py_slice_end(total, max_windows);
    let mut kept: Vec<_> = windows.into_iter().take(keep).collect();
    kept.sort_by_key(|w| w.0);

    let mut out = Vec::new();
    let mut constraints = Vec::new();
    let mut features = vec![point(lat, lon, "sun_observer")];
    for (w_from, w_to, best_t, _err) in kept {
        let best = sample(lat, lon, best_t);
        let (first, last) = (sample(lat, lon, w_from), sample(lat, lon, w_to));
        // A window's azimuth spread widens the constraint's tolerance so it covers every minute in it.
        let spread = py::max(
            solar::angle_diff(first.azimuth_deg, best.azimuth_deg),
            solar::angle_diff(last.azimuth_deg, best.azimuth_deg),
        );
        let azimuth = az_target.unwrap_or(best.azimuth_deg);
        let floor = if az_target.is_some() { az_tol } else { 0.5 };
        let tol = py::min(90.0, py::max(floor, spread + 0.5));
        let elevation = band.map_or(best.elevation_deg, |b| r(b.0, 3));
        constraints.push(sun_constraint(az(azimuth), elevation, r(tol, 3), w_from, w_to));
        let miss = match (az_target, band) {
            (Some(target), _) => solar::angle_diff(best.azimuth_deg, target),
            (None, Some(b)) => (best.elevation_deg - b.0).abs(),
            (None, None) => unreachable!("checked above"),
        };
        features.push(azimuth_line(lat, lon, &best, line_m));
        out.push(SunWindow { time_from: dt(w_from), time_to: dt(w_to), best, error_deg: r(miss, 3) });
    }
    let mut res = SunResult::new(Mode::Times, features);
    res.windows = out;
    res.windows_total = i64::try_from(total).unwrap_or(i64::MAX);
    res.constraints = constraints;
    Ok(res)
}

/// How many items `items[:n]` keeps of `len`.
fn py_slice_end(len: usize, n: i64) -> usize {
    let len_i = i64::try_from(len).unwrap_or(i64::MAX);
    let end = if n < 0 { (len_i + n).max(0) } else { n.min(len_i) };
    usize::try_from(end).unwrap_or(0)
}

// --- latitudes ----------------------------------------------------------------------------

/// Contiguous runs of matching latitudes → [[lo, hi], …].
fn bands(points: &[(f64, bool)]) -> Vec<[f64; 2]> {
    let mut out: Vec<[f64; 2]> = Vec::new();
    for &(lat, ok) in points {
        if !ok {
            continue;
        }
        match out.last_mut() {
            Some(last) if (last[1] - (lat - LAT_STEP)).abs() < LAT_STEP / 2.0 => last[1] = lat,
            _ => out.push([lat, lat]),
        }
    }
    out.into_iter()
        .map(|[lo, hi]| [r(py::max(-90.0, lo - LAT_STEP / 2.0), 3), r(py::min(90.0, hi + LAT_STEP / 2.0), 3)])
        .collect()
}

/// Small circle of angular radius `radius_deg` around (lat0, lon0), split at the antimeridian.
fn circle(lat0: f64, lon0: f64, radius_deg: f64) -> Vec<Vec<[f64; 2]>> {
    let dist = py::radians(radius_deg) * solar::EARTH_RADIUS_M;
    let mut lines: Vec<Vec<[f64; 2]>> = vec![Vec::new()];
    let mut prev: Option<f64> = None;
    for k in 0..=CIRCLE_POINTS {
        let bearing = 360.0 * f64::from(k) / f64::from(CIRCLE_POINTS);
        let (la, lo) = solar::destination(lat0, lon0, bearing, dist);
        if prev.is_some_and(|p| (lo - p).abs() > 180.0) {
            lines.push(Vec::new());
        }
        if let Some(line) = lines.last_mut() {
            line.push([r(lo, 4), r(la, 4)]);
        }
        prev = Some(lo);
    }
    lines.retain(|line| line.len() > 1);
    lines
}

fn merge(mut bands: Vec<[f64; 2]>) -> Vec<[f64; 2]> {
    // Python sorts the lists lexicographically.
    bands.sort_by(|a, b| {
        a[0].partial_cmp(&b[0])
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a[1].partial_cmp(&b[1]).unwrap_or(std::cmp::Ordering::Equal))
    });
    let mut out: Vec<[f64; 2]> = Vec::new();
    for [a, b] in bands {
        match out.last_mut() {
            Some(last) if a <= last[1] => last[1] = py::max(last[1], b),
            _ => out.push([a, b]),
        }
    }
    out
}

fn meridian(lon: f64, band: [f64; 2]) -> Value {
    json!({
        "type": "Feature",
        "geometry": {"type": "LineString", "coordinates": [[lon, band[0]], [lon, band[1]]]},
        "properties": {"layer": "sun_latitude_band", "lat_min": band[0], "lat_max": band[1]},
    })
}

/// `_local_date`: the calendar date at mean solar time for `lon`.
fn local_date(t: &PyDateTime, lon: f64) -> Result<time::Date, Crash> {
    let shifted = py::add(utc_of(t)?, py::timedelta(lon / 15.0, US_PER_HOUR)?)?;
    Ok(py::date(shifted))
}

/// `solar_noon(day, lon)`: UTC instant of local apparent noon at `lon` on `day`.
pub fn solar_noon(day: time::Date, lon: f64) -> Result<i64, Crash> {
    let noon = py::noon_of(day);
    let mut t = py::add(noon, -py::timedelta(lon / 15.0, US_PER_HOUR)?)?;
    for _ in 0..2 {
        let eot = solar::subsolar(t).equation_of_time_min;
        t = py::add(noon, -py::timedelta(4.0 * lon + eot, US_PER_MINUTE)?)?;
    }
    Ok(t)
}

/// `run_latitudes`.
pub fn run_latitudes(inp: &SunInput) -> Result<SunResult, Stop> {
    need(inp, &[("time", inp.time.is_some())])?;
    let Some(time) = inp.time.as_ref() else { unreachable!("checked by need") };
    let Some((nominal, lo, hi)) = inp.elevation_band() else {
        return Err(Stop::Invalid("latitudes needs a shadow ratio or a sun elevation".to_owned()));
    };
    let mut features: Vec<Value> = Vec::new();
    let lat_bands: Vec<[f64; 2]>;
    let mut sub: Option<[f64; 2]> = None;

    if inp.local_noon {
        // At local apparent noon the sun is on the meridian: elevation = 90 - |lat - declination|.
        let noon = match inp.longitude {
            None => py::noon_of(time.local.date()),
            Some(lon) => solar_noon(local_date(time, lon)?, lon)?,
        };
        let decl = solar::subsolar(noon).declination_deg;
        let (z_lo, z_hi) = (90.0 - solar::apparent_to_geometric(hi), 90.0 - solar::apparent_to_geometric(lo));
        let mut found = Vec::new();
        for sign in [1.0, -1.0] {
            // sun to the south (observer north of it) or to the north
            let (x, y) = (decl + sign * z_lo, decl + sign * z_hi);
            let (a, b) = if y < x { (y, x) } else { (x, y) };
            if b < -90.0 || a > 90.0 {
                continue;
            }
            found.push([r(py::max(-90.0, a), 3), r(py::min(90.0, b), 3)]);
        }
        lat_bands = merge(found);
        if let Some(lon) = inp.longitude {
            features.extend(lat_bands.iter().map(|b| meridian(lon, *b)));
        }
    } else if let Some(lon) = inp.longitude {
        let t = utc_of(time)?;
        let n = py::round_int(180.0 / LAT_STEP);
        let mut pts = Vec::new();
        for i in 1..n {
            #[allow(clippy::cast_precision_loss)] // below 18,000
            let lat = -90.0 + i as f64 * LAT_STEP;
            let e = solar::sun_position(lat, lon, t).elevation_deg;
            pts.push((r(lat, 4), lo <= e && e <= hi));
        }
        lat_bands = bands(&pts);
        features.extend(lat_bands.iter().map(|b| meridian(lon, *b)));
    } else {
        // Every place that saw the sun at this elevation lies on a circle around the subsolar point.
        let t = utc_of(time)?;
        let ss = solar::subsolar(t);
        sub = Some([r(ss.longitude, 4), r(ss.latitude, 4)]);
        let z_nom = 90.0 - solar::apparent_to_geometric(nominal);
        let (z_lo, z_hi) = (90.0 - solar::apparent_to_geometric(hi), 90.0 - solar::apparent_to_geometric(lo));
        lat_bands = vec![[r(py::max(-90.0, ss.latitude - z_hi), 3), r(py::min(90.0, ss.latitude + z_hi), 3)]];
        let when = py::isoformat(t);
        for (name, z) in [("sun_circle", z_nom), ("sun_circle_inner", z_lo), ("sun_circle_outer", z_hi)] {
            let ring = circle(ss.latitude, ss.longitude, z);
            let mut props = Map::new();
            props.insert("layer".into(), name.into());
            props.insert("elevation_deg".into(), json!(r(90.0 - z, 3)));
            props.insert("time".into(), when.clone().into());
            features.push(json!({
                "type": "Feature",
                "geometry": {"type": "MultiLineString", "coordinates": ring},
                "properties": props,
            }));
        }
        features.push(point(ss.latitude, ss.longitude, "subsolar_point"));
    }

    let constraints =
        lat_bands.iter().filter(|b| b[0] <= b[1]).map(|b| Constraint::LatBand(LatBand(*b))).collect();
    let mut res = SunResult::new(Mode::Latitudes, features);
    res.latitude_bands = lat_bands;
    res.subsolar = sub;
    res.constraints = constraints;
    Ok(res)
}
