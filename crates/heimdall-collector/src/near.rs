//! Tracks of everything that moved in a box over a window of time, and which of them stayed near each
//! other (GEO-030). [`tracks`] reads the series, [`meetings`] is pure and takes tracks from anywhere.

use std::collections::{BTreeSet, HashMap};

use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};

use crate::store::Bbox;
use crate::thin::PARKED_EVERY;

const EARTH_RADIUS_M: f64 = 6_371_008.8;
const FEET_M: f64 = 0.3048;

/// How often [`meetings`] looks at where everything is.
pub const TICK: Duration = Duration::minutes(1);
/// A pair may be apart, or one of them unheard, for this long and still count as together.
const GRACE: Duration = Duration::minutes(3);
/// Two aircraft this far apart in height aren't near each other, nor is one this high near a ship.
const LEVELS_M: f64 = 600.0;
/// Below this many knots a ship lies still, and an aircraft on the ground is parked.
const STILL_KT: f32 = 0.5;
/// How long one position holds when nothing follows it.
const HOLDS: Duration = Duration::minutes(1);
/// What [`meetings`] compares before it stops and says so.
const COMPARISONS: usize = 40_000_000;

/// What moved.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Mover {
    Aircraft { icao24: String },
    Ship { mmsi: i32 },
}

impl Mover {
    /// How long a straight line between two of its positions says where it was, while it moves.
    pub const fn bridged(&self) -> Duration {
        match self {
            Self::Aircraft { .. } => Duration::minutes(2),
            Self::Ship { .. } => Duration::minutes(10),
        }
    }
}

/// One received position.
#[derive(Debug, Clone, PartialEq)]
pub struct Fix {
    pub ts: OffsetDateTime,
    pub lat: f64,
    pub lon: f64,
    /// None on the ground, and where it isn't said.
    pub alt_ft: Option<i32>,
    /// It lay still, or stood on the ground.
    pub still: bool,
    /// The collector's word for how the position was made (`adsb_icao`, `mlat`, `class_a`, …).
    pub method: String,
}

/// The positions of one mover, oldest first.
#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    pub mover: Mover,
    pub fixes: Vec<Fix>,
    /// An aircraft's, as it sent them in the window.
    pub callsigns: BTreeSet<String>,
}

/// Where a mover was at a moment between two of its fixes, or at one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct At {
    pub lat: f64,
    pub lon: f64,
    pub alt_ft: Option<i32>,
    pub still: bool,
}

/// Great-circle distance in metres.
pub fn distance_m(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (lat_a, lat_b) = (a.0.to_radians(), b.0.to_radians());
    let (d_lat, d_lon) = (lat_b - lat_a, (b.1 - a.1).to_radians());
    let h = (d_lat / 2.0).sin().powi(2) + lat_a.cos() * lat_b.cos() * (d_lon / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_M * h.sqrt().min(1.0).asin()
}

/// A difference of longitudes, the short way round.
pub fn turn(degrees: f64) -> f64 {
    (degrees + 180.0).rem_euclid(360.0) - 180.0
}

/// Whether the way from one fix to the next is known: they are close in time, or it lay still.
pub fn bridged(mover: &Mover, a: &Fix, b: &Fix) -> bool {
    let gap = b.ts - a.ts;
    // A still one is stored every ten minutes; one missed report is no gap.
    gap <= mover.bridged() || (a.still && b.still && gap <= PARKED_EVERY * 2 + HOLDS)
}

/// The point a share (0 to 1) of the way from `a` to `b`.
pub fn between(a: &Fix, b: &Fix, share: f64) -> At {
    let alt_ft = match (a.alt_ft, b.alt_ft) {
        #[allow(clippy::cast_possible_truncation)] // between two i32
        (Some(x), Some(y)) => Some((f64::from(x) + (f64::from(y) - f64::from(x)) * share).round() as i32),
        (x, y) => x.or(y),
    };
    At {
        lat: a.lat + (b.lat - a.lat) * share,
        lon: turn(a.lon + turn(b.lon - a.lon) * share),
        alt_ft,
        still: a.still && b.still,
    }
}

impl Track {
    /// Where it was at `at`; `next` is the first fix after that.
    fn at(&self, at: OffsetDateTime, next: usize) -> Option<At> {
        let before = self.fixes.get(next.checked_sub(1)?)?;
        if let Some(after) = self.fixes.get(next).filter(|after| bridged(&self.mover, before, after)) {
            return Some(between(before, after, (at - before.ts) / (after.ts - before.ts)));
        }
        (at - before.ts <= HOLDS).then_some(At {
            lat: before.lat,
            lon: before.lon,
            alt_ft: before.alt_ft,
            still: before.still,
        })
    }
}

/// What was read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tracks {
    /// By address, then by MMSI.
    pub tracks: Vec<Track>,
    /// There were more positions than the limit: nothing after this moment was read.
    pub cut_at: Option<OffsetDateTime>,
    /// Before this moment only the samples are left (NFR-010).
    pub sampled_until: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Series {
    Aircraft,
    Ships,
}

/// A row of either series.
struct Row {
    mover: Mover,
    fix: Fix,
    callsign: Option<String>,
}

/// The tracks inside the one or two `boxes` (two on both sides of the 180th meridian) from `from` to
/// `to`, both included, of at most `limit` positions, the oldest first.
///
/// The whole positions are read as far back as they are kept, and the samples before that.
pub async fn tracks(
    conn: &mut PgConnection,
    series: Series,
    boxes: &[Bbox],
    from: OffsetDateTime,
    to: OffsetDateTime,
    limit: usize,
) -> Result<Tracks, sqlx::Error> {
    let Some(first) = boxes.first() else { return Ok(Tracks::default()) };
    let boxes = [*first, *boxes.last().unwrap_or(first)];
    let kept_since = match series {
        Series::Aircraft => {
            sqlx::query_scalar!("SELECT min(ts) FROM geo.aircraft_position").fetch_one(&mut *conn).await?
        }
        Series::Ships => {
            sqlx::query_scalar!("SELECT min(ts) FROM geo.vessel_position").fetch_one(&mut *conn).await?
        }
    };
    // A sample's row is one of the positions, so those from `kept_since` on would be there twice.
    let whole_from = kept_since.map_or(to, |since| since.max(from));
    let mut rows = Vec::new();
    let mut sampled_until = None;
    if from < whole_from || kept_since.is_none() {
        let until = if kept_since.is_none() { to } else { whole_from - Duration::MICROSECOND };
        rows = read(&mut *conn, series, true, boxes, from, until.min(to), limit + 1).await?;
        sampled_until = (!rows.is_empty()).then_some(until.min(to));
    }
    if kept_since.is_some() && rows.len() <= limit && whole_from <= to {
        rows.extend(read(conn, series, false, boxes, whole_from, to, limit + 1 - rows.len()).await?);
    }
    let cut_at = (rows.len() > limit).then(|| rows.pop().map(|row| row.fix.ts)).flatten();

    let mut by_mover: HashMap<Mover, Track> = HashMap::new();
    for Row { mover, fix, callsign } in rows {
        let track = by_mover.entry(mover.clone()).or_insert_with(|| Track {
            mover,
            fixes: Vec::new(),
            callsigns: BTreeSet::new(),
        });
        track.fixes.push(fix);
        track.callsigns.extend(callsign);
    }
    let mut tracks: Vec<Track> = by_mover.into_values().collect();
    tracks.sort_by(|a, b| a.mover.cmp(&b.mover));
    Ok(Tracks { tracks, cut_at, sampled_until })
}

async fn read(
    conn: &mut PgConnection,
    series: Series,
    samples: bool,
    [a, b]: [Bbox; 2],
    from: OffsetDateTime,
    to: OffsetDateTime,
    limit: usize,
) -> Result<Vec<Row>, sqlx::Error> {
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    // Both boxes have the same south and north. Each of the four queries reads one table, so that its
    // index by time gives the rows in order and the limit ends the scan.
    macro_rules! aircraft {
        ($sql:literal) => {
            sqlx::query!($sql, from, to, a[1], a[3], a[0], a[2], b[0], b[2], limit)
                .fetch_all(conn)
                .await?
                .into_iter()
                .map(|r| Row {
                    fix: Fix {
                        ts: r.ts,
                        lat: r.lat,
                        lon: r.lon,
                        alt_ft: r.alt_baro_ft,
                        still: r.on_ground && r.gs_kt.is_none_or(|kt| kt < STILL_KT),
                        method: r.method.unwrap_or_default(),
                    },
                    mover: Mover::Aircraft { icao24: r.icao24 },
                    callsign: r.callsign.filter(|c| !c.is_empty()),
                })
                .collect()
        };
    }
    macro_rules! ships {
        ($sql:literal) => {
            sqlx::query!($sql, from, to, a[1], a[3], a[0], a[2], b[0], b[2], limit)
                .fetch_all(conn)
                .await?
                .into_iter()
                .map(|r| Row {
                    fix: Fix {
                        ts: r.ts,
                        lat: r.lat,
                        lon: r.lon,
                        alt_ft: None,
                        // At anchor or moored, where the ship doesn't give its speed.
                        still: r.sog_kt.map_or(matches!(r.nav_status, Some(1 | 5)), |kt| kt < STILL_KT),
                        method: r.method,
                    },
                    mover: Mover::Ship { mmsi: r.mmsi },
                    callsign: None,
                })
                .collect()
        };
    }
    Ok(match (series, samples) {
        (Series::Aircraft, false) => aircraft!(
            "SELECT icao24, ts, lat, lon, alt_baro_ft, gs_kt, on_ground, callsign, method
             FROM geo.aircraft_position
             WHERE ts BETWEEN $1 AND $2 AND lat BETWEEN $3 AND $4
                 AND (lon BETWEEN $5 AND $6 OR lon BETWEEN $7 AND $8)
             ORDER BY ts LIMIT $9"
        ),
        (Series::Aircraft, true) => aircraft!(
            "SELECT icao24, ts, lat, lon, alt_baro_ft, gs_kt, on_ground, callsign, method
             FROM geo.aircraft_sample
             WHERE bucket BETWEEN $1::timestamptz - interval '1 day' AND $2
                 AND ts BETWEEN $1 AND $2 AND lat BETWEEN $3 AND $4
                 AND (lon BETWEEN $5 AND $6 OR lon BETWEEN $7 AND $8)
             ORDER BY bucket, ts LIMIT $9"
        ),
        (Series::Ships, false) => ships!(
            "SELECT mmsi, ts, lat, lon, sog_kt, nav_status, method
             FROM geo.vessel_position
             WHERE ts BETWEEN $1 AND $2 AND lat BETWEEN $3 AND $4
                 AND (lon BETWEEN $5 AND $6 OR lon BETWEEN $7 AND $8)
             ORDER BY ts LIMIT $9"
        ),
        (Series::Ships, true) => ships!(
            "SELECT mmsi, ts, lat, lon, sog_kt, nav_status, method
             FROM geo.vessel_sample
             WHERE bucket BETWEEN $1::timestamptz - interval '1 day' AND $2
                 AND ts BETWEEN $1 AND $2 AND lat BETWEEN $3 AND $4
                 AND (lon BETWEEN $5 AND $6 OR lon BETWEEN $7 AND $8)
             ORDER BY bucket, ts LIMIT $9"
        ),
    })
}

/// Two movers that stayed near each other.
#[derive(Debug, Clone, PartialEq)]
pub struct Meeting {
    /// Their places in the list of tracks, the smaller first.
    pub pair: (usize, usize),
    pub from: OffsetDateTime,
    pub to: OffsetDateTime,
    /// The least distance between them, to the tick.
    pub nearest_m: f64,
    pub nearest_at: OffsetDateTime,
    /// The middle between them then.
    pub lat: f64,
    pub lon: f64,
    /// Both lay still for most of it, as in a port or on an apron.
    pub still: bool,
}

/// What counts as a meeting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Near {
    pub within_m: f64,
    pub at_least: Duration,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Meetings {
    /// By when they began.
    pub meetings: Vec<Meeting>,
    /// There was more to compare than is done in one go: nothing after this moment was looked at.
    pub cut_at: Option<OffsetDateTime>,
}

struct Open {
    from: OffsetDateTime,
    last: OffsetDateTime,
    nearest: (f64, OffsetDateTime, f64, f64),
    ticks: u32,
    still: u32,
}

/// The pairs that were within `near.within_m` of each other for `near.at_least`, both in the place
/// `counts` says (asked with the latitude and longitude of the middle between them).
///
/// Every minute each track is put where it was, on a straight line between two fixes that are close in
/// time; where a track has a longer gap it is nowhere. A pair starts to count while at least one of the two
/// moves: ships that lay side by side all along didn't meet. It goes on while both lie still.
pub fn meetings(tracks: &[Track], near: Near, counts: impl Fn(f64, f64) -> bool) -> Meetings {
    let start = tracks.iter().filter_map(|t| t.fixes.first()).map(|f| f.ts).min();
    let end = tracks.iter().filter_map(|t| t.fixes.last()).map(|f| f.ts).max();
    let (Some(start), Some(end)) = (start, end) else { return Meetings::default() };
    // Cells of a grid are at least `within_m` wide everywhere, so whoever is near is in one next to it.
    let farthest = tracks.iter().flat_map(|t| &t.fixes).map(|f| f.lat.abs()).fold(0.0, f64::max);
    let degree_m = EARTH_RADIUS_M.to_radians();
    let rows = degree_m / near.within_m;
    let columns = rows * farthest.to_radians().cos().max(1e-6);
    let origin = tracks.iter().flat_map(|t| &t.fixes).map(|f| f.lon).next().unwrap_or_default();
    #[allow(clippy::cast_possible_truncation)] // a cell's number
    let cell = |at: &At| ((at.lat * rows).floor() as i64, (turn(at.lon - origin) * columns).floor() as i64);

    let mut out = Meetings::default();
    let mut open: HashMap<(usize, usize), Open> = HashMap::new();
    let mut next = vec![0_usize; tracks.len()];
    let mut here: Vec<Option<At>> = vec![None; tracks.len()];
    let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    let mut compared = 0;
    let mut now = start;
    while now <= end {
        grid.clear();
        for (i, track) in tracks.iter().enumerate() {
            while track.fixes.get(next[i]).is_some_and(|f| f.ts <= now) {
                next[i] += 1;
            }
            here[i] = track.at(now, next[i]);
            if let Some(at) = &here[i] {
                grid.entry(cell(at)).or_default().push(i);
            }
        }
        for (i, at) in here.iter().enumerate().filter_map(|(i, at)| Some((i, at.as_ref()?))) {
            if at.still {
                continue;
            }
            let (row, column) = cell(at);
            for key in (-1..=1).flat_map(|r| (-1..=1).map(move |c| (row + r, column + c))) {
                for &j in grid.get(&key).into_iter().flatten() {
                    // Two that move find each other twice.
                    let Some(other) = here[j].as_ref().filter(|o| i != j && (o.still || i < j)) else {
                        continue;
                    };
                    compared += 1;
                    if let Some(found) = together(at, other, near.within_m, &counts) {
                        note(&mut open, (i.min(j), i.max(j)), now, found);
                    }
                }
            }
        }
        // Pairs that both came to rest.
        for (&(i, j), pair) in open.iter_mut().filter(|(_, pair)| pair.last < now) {
            compared += 1;
            if let (Some(a), Some(b)) = (&here[i], &here[j])
                && let Some(found) = together(a, b, near.within_m, &counts)
            {
                pair.note(now, found);
            }
        }
        open.retain(|pair, seen| now - seen.last <= GRACE || !seen.close(*pair, near, &mut out.meetings));
        if compared > COMPARISONS && now < end {
            out.cut_at = Some(now);
            break;
        }
        now += TICK;
    }
    for (pair, seen) in open {
        seen.close(pair, near, &mut out.meetings);
    }
    out.meetings.sort_by_key(|m| (m.from, m.pair));
    out
}

/// How far apart, the middle, and whether both lie still; None when they aren't together.
fn together(
    a: &At,
    b: &At,
    within_m: f64,
    counts: &impl Fn(f64, f64) -> bool,
) -> Option<(f64, f64, f64, bool)> {
    // Without a height it is on the ground or on the water, or doesn't say.
    let height = |at: &At| f64::from(at.alt_ft.unwrap_or_default()) * FEET_M;
    if (height(a) - height(b)).abs() > LEVELS_M {
        return None;
    }
    let apart = distance_m((a.lat, a.lon), (b.lat, b.lon));
    let (lat, lon) = (a.lat.midpoint(b.lat), turn(a.lon + turn(b.lon - a.lon) / 2.0));
    (apart <= within_m && counts(lat, lon)).then_some((apart, lat, lon, a.still && b.still))
}

fn note(
    open: &mut HashMap<(usize, usize), Open>,
    pair: (usize, usize),
    now: OffsetDateTime,
    found: (f64, f64, f64, bool),
) {
    open.entry(pair)
        .or_insert(Open {
            from: now,
            last: now,
            nearest: (f64::INFINITY, now, found.1, found.2),
            ticks: 0,
            still: 0,
        })
        .note(now, found);
}

impl Open {
    fn note(&mut self, now: OffsetDateTime, (apart, lat, lon, still): (f64, f64, f64, bool)) {
        self.last = now;
        self.ticks += 1;
        self.still += u32::from(still);
        if apart < self.nearest.0 {
            self.nearest = (apart, now, lat, lon);
        }
    }

    /// Lists the pair if it lasted; always true, for the caller that drops it.
    fn close(&self, pair: (usize, usize), near: Near, out: &mut Vec<Meeting>) -> bool {
        if self.last - self.from >= near.at_least {
            let (nearest_m, nearest_at, lat, lon) = self.nearest;
            let still = self.still * 2 > self.ticks;
            out.push(Meeting {
                pair,
                from: self.from,
                to: self.last,
                nearest_m,
                nearest_at,
                lat,
                lon,
                still,
            });
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    const START: OffsetDateTime = datetime!(2026-12-20 08:00 UTC);
    const NEAR: Near = Near { within_m: 500.0, at_least: Duration::minutes(10) };

    /// A ship with a position at each (minute, latitude, longitude, still).
    fn ship(mmsi: i32, fixes: &[(i64, f64, f64, bool)]) -> Track {
        let fixes = fixes.iter().map(|&(minute, lat, lon, still)| Fix {
            ts: START + Duration::minutes(minute),
            lat,
            lon,
            alt_ft: None,
            still,
            method: "class_a".to_owned(),
        });
        Track { mover: Mover::Ship { mmsi }, fixes: fixes.collect(), callsigns: BTreeSet::new() }
    }

    fn plane(icao24: &str, alt_ft: i32) -> Track {
        let mut track = ship(0, &[]);
        track.mover = Mover::Aircraft { icao24: icao24.to_owned() };
        track.fixes = (0..=20)
            .map(|m| Fix {
                ts: START + Duration::minutes(m),
                lat: 50.0 + 0.1 * m as f64,
                lon: 10.0,
                alt_ft: Some(alt_ft),
                still: false,
                method: "adsb_icao".to_owned(),
            })
            .collect();
        track
    }

    fn found(tracks: &[Track]) -> Vec<Meeting> {
        meetings(tracks, NEAR, |_, _| true).meetings
    }

    #[test]
    fn geo030_a_ship_that_comes_alongside_has_met_the_other() {
        // One lies still; the other arrives at 08:20, stays until 09:00 and leaves.
        let lying = ship(
            1,
            &[(0, 55.0, 10.0, true), (20, 55.0, 10.0, true), (40, 55.0, 10.0, true), (80, 55.0, 10.0, true)],
        );
        let lying = Track {
            fixes: (0..=8)
                .map(|n| Fix { ts: START + Duration::minutes(n * 10), ..lying.fixes[0].clone() })
                .collect(),
            ..lying
        };
        let comes = ship(
            2,
            &[
                (10, 55.05, 10.0, false),
                (20, 55.001, 10.0, false),
                (30, 55.001, 10.0, true),
                (45, 55.001, 10.0, true),
                (60, 55.001, 10.0, true),
                (70, 55.05, 10.0, false),
            ],
        );
        let met = found(&[lying, comes]);
        assert_eq!(met.len(), 1);
        let m = &met[0];
        assert_eq!(m.pair, (0, 1));
        assert!((m.nearest_m - 111.2).abs() < 1.0, "{m:?}");
        assert!(m.from >= START + Duration::minutes(19) && m.from <= START + Duration::minutes(20), "{m:?}");
        assert!(m.to >= START + Duration::minutes(60) && m.to < START + Duration::minutes(63), "{m:?}");
        assert!(m.still, "side by side most of the time");
    }

    #[test]
    fn geo030_ships_that_lay_side_by_side_all_along_did_not_meet() {
        let moored =
            |mmsi, lat| ship(mmsi, &[(0, lat, 10.0, true), (10, lat, 10.0, true), (20, lat, 10.0, true)]);
        assert_eq!(found(&[moored(1, 55.0), moored(2, 55.001)]), []);
    }

    #[test]
    fn geo030_passing_is_not_meeting_and_a_gap_is_nobody() {
        // They cross at 08:10, at 10 knots each.
        let north = ship(1, &[(0, 55.0, 10.0, false), (10, 55.027, 10.0, false), (20, 55.054, 10.0, false)]);
        let south = ship(2, &[(0, 55.054, 10.0, false), (10, 55.027, 10.0, false), (20, 55.0, 10.0, false)]);
        assert_eq!(found(&[north, south]), []);
        // Both were there before and after, and unheard for half an hour between.
        let silent = |mmsi| ship(mmsi, &[(0, 55.0, 10.0, false), (30, 55.0, 10.0, false)]);
        assert_eq!(found(&[silent(1), silent(2)]), []);
    }

    #[test]
    fn geo030_aircraft_at_other_heights_are_not_together() {
        assert_eq!(found(&[plane("a", 30_000), plane("b", 34_000)]), []);
        let met = found(&[plane("a", 30_000), plane("b", 31_000)]);
        assert_eq!((met.len(), met[0].to - met[0].from), (1, Duration::minutes(20)));
        // A helicopter low over a ship, and an airliner high above it.
        let below = ship(3, &[(0, 50.0, 10.0, false), (10, 51.0, 10.0, false), (20, 52.0, 10.0, false)]);
        assert_eq!(found(&[plane("a", 500), below.clone()]).len(), 1);
        assert_eq!(found(&[plane("a", 30_000), below]), []);
    }

    #[test]
    fn geo030_a_meeting_counts_only_in_the_place() {
        let tracks = [plane("a", 30_000), plane("b", 30_500)];
        let south = meetings(&tracks, NEAR, |lat, _| lat < 51.25).meetings;
        assert_eq!((south.len(), south[0].to - START), (1, Duration::minutes(12)));
        assert_eq!(meetings(&tracks, NEAR, |lat, _| lat < 50.5).meetings, []);
    }

    #[test]
    fn geo030_a_meeting_on_the_180th_meridian_and_near_the_pole() {
        let (lon, still) = (179.9995, false);
        let west = ship(1, &[(0, 78.0, lon, still), (10, 78.0, lon, still), (20, 78.0, lon, still)]);
        let east = ship(2, &[(0, 78.0, -lon, still), (10, 78.0, -lon, still), (20, 78.0, -lon, still)]);
        let met = found(&[west, east]);
        assert_eq!(met.len(), 1);
        assert!(met[0].nearest_m < 30.0 && met[0].lon.abs() > 179.99, "{met:?}");
    }

    #[test]
    fn geo030_all_pairs_near_each_other_are_found_as_a_full_comparison_finds_them() {
        // Ships drifting at random in a small bay, compared the slow way.
        let mut seed = 7_u64;
        let mut random = || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 40) as f64 / f64::from(1 << 24)
        };
        let tracks: Vec<Track> = (0..40)
            .map(|mmsi| {
                let (mut lat, mut lon) = (60.0 + random() * 0.05, 10.0 + random() * 0.1);
                let fixes: Vec<_> = (0..=30)
                    .map(|n| {
                        lat += (random() - 0.5) * 0.002;
                        lon += (random() - 0.5) * 0.004;
                        (n * 2, lat, lon, false)
                    })
                    .collect();
                ship(mmsi, &fixes)
            })
            .collect();
        let got = found(&tracks);
        let mut want = Vec::new();
        for i in 0..tracks.len() {
            for j in i + 1..tracks.len() {
                let pair = found(&[tracks[i].clone(), tracks[j].clone()]);
                want.extend(pair.into_iter().map(|m| Meeting { pair: (i, j), ..m }));
            }
        }
        want.sort_by_key(|m| (m.from, m.pair));
        assert!(want.len() > 10, "{}", want.len());
        assert_eq!(got, want);
    }
}
