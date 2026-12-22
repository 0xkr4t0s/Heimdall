//! One aircraft or ship and one area: what a new position, or none, says about it. Pure.

use heimdall_collector::Area;
use heimdall_collector::area::distance_nm;
use serde::Serialize;
use time::{Duration, OffsetDateTime};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Aircraft,
    Vessel,
}

impl Kind {
    pub const ALL: [Self; 2] = [Self::Aircraft, Self::Vessel];

    /// As the `geo` schema and the API have it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Aircraft => "aircraft",
            Self::Vessel => "vessel",
        }
    }

    /// How long after the collector began to listen everything there has been heard once. A ship at rest
    /// speaks every three minutes, an aircraft all the time. Who turns up before that was there already.
    pub const fn settling(self) -> Duration {
        match self {
            Self::Aircraft => Duration::minutes(5),
            Self::Vessel => Duration::minutes(15),
        }
    }

    /// Without a position for this long it is no longer being heard: more than the time between two
    /// stored positions, which for a ship at rest is ten minutes.
    const fn lost_after(self) -> Duration {
        self.settling()
    }

    /// How far ahead its last position is followed to see whether it was on its way out.
    const fn ahead(self) -> Duration {
        match self {
            Self::Aircraft => Duration::minutes(3),
            Self::Vessel => Duration::minutes(5),
        }
    }

    /// How far outside it has to be to have left: one that lies on the border doesn't come and go.
    const fn margin_nm(self) -> f64 {
        match self {
            Self::Aircraft => 0.5,
            Self::Vessel => 0.1,
        }
    }
}

/// A stored position.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fix {
    pub ts: OffsetDateTime,
    pub lat: f64,
    pub lon: f64,
    pub speed_kt: Option<f32>,
    pub course_deg: Option<f32>,
    /// An aircraft on the ground, or so low that it is about to be.
    pub landed: bool,
}

/// Lower than this an aircraft that is no longer heard has most likely landed.
pub const LANDING_FT: i32 = 3000;

/// What happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    Enter,
    Leave,
    Dark,
    /// Heard again after it went dark.
    Back,
    Loiter,
}

/// How entering or leaving is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum How {
    /// It was heard on both sides of the border.
    Crossed,
    /// It was first or last heard close to the border, coming in or going out.
    Edge,
    /// It was first heard well inside: it took off there, or switched its transponder on.
    Appeared,
}

/// Something to tell.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Event {
    pub what: What,
    pub how: Option<How>,
    /// The position that shows it: the last one of a ship that went dark.
    pub fix: Fix,
    /// Of `Dark` and `Back`: for how long it wasn't heard.
    pub silent: Option<Duration>,
}

/// What is known of an aircraft or ship that is, or lately was, in the area.
#[derive(Debug, Clone, PartialEq)]
pub struct Presence {
    pub inside: bool,
    pub entered_at: Option<OffsetDateTime>,
    pub last: Fix,
    pub dark: bool,
    pub loitering: bool,
}

/// The area, and from when on what happens in it is news.
#[derive(Debug, Clone, Copy)]
pub struct Watched<'a> {
    pub area: &'a Area,
    pub kind: Kind,
    /// Since when the area has been looked at.
    pub since: OffsetDateTime,
    /// Since when the collector has been hearing this kind there without a break.
    pub heard_since: OffsetDateTime,
}

impl Watched<'_> {
    /// Takes a position. `before` is the last place it was at before it was known here, if that was
    /// stored. Positions come in order of time; one that was read already changes nothing.
    pub fn step(
        &self,
        known: &mut Option<Presence>,
        before: Option<(f64, f64)>,
        fix: Fix,
        events: &mut Vec<Event>,
    ) {
        let inside = self.area.contains(fix.lat, fix.lon);
        let Some(p) = known else {
            if inside {
                let was_outside = before.is_some_and(|(lat, lon)| !self.area.contains(lat, lon));
                let entered = self.arrived(was_outside, fix, events);
                *known = Some(Presence {
                    inside: true,
                    entered_at: entered,
                    last: fix,
                    dark: false,
                    loitering: false,
                });
            }
            return;
        };
        if fix.ts <= p.last.ts {
            return;
        }
        if p.dark {
            p.dark = false;
            let silent = Some(fix.ts - p.last.ts);
            events.push(Event { what: What::Back, how: None, fix, silent });
        }
        match (p.inside, inside) {
            (false, true) => {
                let was_outside = !self.area.contains(p.last.lat, p.last.lon);
                p.entered_at = self.arrived(was_outside, fix, events);
                (p.inside, p.loitering) = (true, false);
            }
            (true, false) if self.area.distance_to_border_nm(fix.lat, fix.lon) > self.kind.margin_nm() => {
                p.inside = false;
                if fix.ts >= self.since {
                    events.push(Event { what: What::Leave, how: Some(How::Crossed), fix, silent: None });
                }
            }
            _ => {}
        }
        p.last = fix;
    }

    /// Says how it came in, if that is news, and since when it has been there, if that is known.
    fn arrived(&self, was_outside: bool, fix: Fix, events: &mut Vec<Event>) -> Option<OffsetDateTime> {
        let how = if was_outside {
            How::Crossed
        } else if self.crosses(&fix, -1.0) {
            How::Edge
        } else {
            How::Appeared
        };
        let settled = fix.ts >= self.heard_since + self.kind.settling();
        if fix.ts < self.since || (how != How::Crossed && !settled) {
            return None;
        }
        events.push(Event { what: What::Enter, how: Some(how), fix, silent: None });
        Some(fix.ts)
    }

    /// Looks at one that has been silent. `followed` when the collector stores its positions wherever it
    /// is, so that its silence can't mean that it left. Returns false when nothing need be known of it
    /// any more.
    pub fn silence(
        &self,
        p: &mut Presence,
        followed: bool,
        dark_after: Option<Duration>,
        now: OffsetDateTime,
        events: &mut Vec<Event>,
    ) -> bool {
        if !p.inside {
            return true;
        }
        let silent = now - p.last.ts.max(self.heard_since).max(self.since);
        if !followed && !p.dark && silent >= self.kind.lost_after() && self.crosses(&p.last, 1.0) {
            p.inside = false;
            events.push(Event { what: What::Leave, how: Some(How::Edge), fix: p.last, silent: None });
            return true;
        }
        if dark_after.is_some_and(|after| silent >= after) && !p.dark && !p.last.landed {
            p.dark = true;
            let silent = Some(now - p.last.ts);
            events.push(Event { what: What::Dark, how: None, fix: p.last, silent });
        }
        // One that flies on unheard is long gone; a ship in port or a parked aircraft is still there.
        let remembered = match self.kind {
            Kind::Aircraft if !p.last.landed => Duration::hours(12),
            _ => Duration::days(7),
        };
        // While dark can still be told, it isn't forgotten.
        now - p.last.ts < remembered.max(dark_after.unwrap_or_default() + Duration::HOUR)
    }

    /// Whether going on as it did (`way` 1), or having come as it did (-1), takes it across the border
    /// within the time that lies between two positions.
    fn crosses(&self, fix: &Fix, way: f64) -> bool {
        const STEPS: u32 = 20;
        let (Some(speed), Some(course)) = (fix.speed_kt, fix.course_deg) else { return false };
        let reach_nm = f64::from(speed) * self.kind.ahead().as_seconds_f64() / 3600.0;
        let (sin, cos) = f64::from(course).to_radians().sin_cos();
        (1..=STEPS).any(|step| {
            let degrees = way * reach_nm * f64::from(step) / f64::from(STEPS) / 60.0;
            let lat = fix.lat + degrees * cos;
            let lon = fix.lon + degrees * sin / fix.lat.to_radians().cos().max(0.01);
            !self.area.contains(lat, lon)
        })
    }
}

/// The path of one aircraft or ship over the time looked at for loitering.
#[derive(Debug, Clone, PartialEq)]
pub struct Path {
    first: OffsetDateTime,
    last: OffsetDateTime,
    at: [f64; 2],
    /// West, south, east, north.
    bounds: [f64; 4],
    length_nm: f64,
    /// On the ground, moored or at anchor at some point.
    pub rested: bool,
}

impl Path {
    pub fn new(ts: OffsetDateTime, lat: f64, lon: f64) -> Self {
        Self {
            first: ts,
            last: ts,
            at: [lon, lat],
            bounds: [lon, lat, lon, lat],
            length_nm: 0.0,
            rested: false,
        }
    }

    pub fn go(&mut self, ts: OffsetDateTime, lat: f64, lon: f64) {
        self.length_nm += distance_nm(self.at, [lon, lat]);
        (self.last, self.at) = (ts, [lon, lat]);
        let [west, south, east, north] = self.bounds;
        self.bounds = [west.min(lon), south.min(lat), east.max(lon), north.max(lat)];
    }

    /// Whether it stayed about one place for the whole of `window` without resting: it flew or sailed at
    /// least two and a half times as far as the place is wide, where a straight way is once, there and
    /// back twice, and a circle a little over two; or it hardly moved: an aircraft that hovers, a ship
    /// that drifts. A ship that lies still is in port or at anchor, whatever it says.
    pub fn loiters(&self, kind: Kind, window: Duration) -> bool {
        const WINDING: f64 = 2.5;
        const HOVERING_NM: f64 = 2.0;
        const LYING_STILL_NM: f64 = 0.2;
        const DRIFTING_KT: f64 = 2.0;
        let took = self.last - self.first;
        if self.rested || took < window * 0.75 {
            return false;
        }
        let [west, south, east, north] = self.bounds;
        let width_nm = distance_nm([west, south], [east, north]);
        let winds = self.length_nm >= WINDING * width_nm;
        match kind {
            Kind::Aircraft => winds || width_nm < HOVERING_NM,
            Kind::Vessel => {
                let speed_kt = self.length_nm / (took.as_seconds_f64() / 3600.0);
                width_nm >= LYING_STILL_NM && (winds || speed_kt <= DRIFTING_KT)
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;
    use time::macros::datetime;

    use super::*;

    const T: OffsetDateTime = datetime!(2026-12-22 12:00 UTC);

    /// A degree of longitude and latitude on the equator, 60 nautical miles a side.
    fn area() -> Area {
        let ring = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0], [0.0, 0.0]];
        Area::from_geojson(&json!({"type": "Polygon", "coordinates": [ring]})).unwrap()
    }

    fn at(minutes: i64, lon: f64, speed_kt: f32) -> Fix {
        let ts = T + Duration::minutes(minutes);
        Fix { ts, lat: 0.5, lon, speed_kt: Some(speed_kt), course_deg: Some(90.0), landed: false }
    }

    struct Run<'a> {
        watched: Watched<'a>,
        known: Option<Presence>,
        events: Vec<Event>,
    }

    impl<'a> Run<'a> {
        /// The collector has been listening for an hour.
        fn new(area: &'a Area, kind: Kind) -> Self {
            let (since, heard_since) = (T - Duration::HOUR, T - Duration::HOUR);
            Self { watched: Watched { area, kind, since, heard_since }, known: None, events: vec![] }
        }

        fn fix(&mut self, before: Option<(f64, f64)>, fix: Fix) -> &mut Self {
            self.watched.step(&mut self.known, before, fix, &mut self.events);
            self
        }

        fn silent(&mut self, minutes: i64, followed: bool, dark_min: Option<i64>) -> bool {
            let dark = dark_min.map(Duration::minutes);
            let now = T + Duration::minutes(minutes);
            self.watched.silence(self.known.as_mut().unwrap(), followed, dark, now, &mut self.events)
        }

        fn told(&mut self) -> Vec<(What, Option<How>)> {
            self.events.drain(..).map(|e| (e.what, e.how)).collect()
        }
    }

    #[test]
    fn geo007_a_track_through_an_area_enters_and_leaves_once() {
        let area = area();
        let mut run = Run::new(&area, Kind::Vessel);
        run.fix(None, at(0, -0.1, 12.0));
        assert_eq!((run.known.clone(), run.told()), (None, vec![]), "outside is nobody's business");
        for (minute, lon) in [(1, 0.1), (2, 0.5), (3, 0.9)] {
            run.fix(Some((0.5, -0.1)), at(minute, lon, 12.0));
        }
        assert_eq!(run.told(), [(What::Enter, Some(How::Crossed))]);
        // Read again, as each look does with the last minutes.
        run.fix(None, at(2, 0.5, 12.0));
        // On the border is not outside yet.
        run.fix(None, at(4, 1.001, 12.0)).fix(None, at(5, 0.999, 12.0));
        assert_eq!(run.told(), []);
        run.fix(None, at(6, 1.1, 12.0)).fix(None, at(7, 1.2, 12.0)).fix(None, at(3, 0.9, 12.0));
        assert_eq!(run.told(), [(What::Leave, Some(How::Crossed))]);
        run.fix(None, at(8, 0.9, 12.0));
        assert_eq!(run.told(), [(What::Enter, Some(How::Crossed))]);
    }

    #[test]
    fn geo007_one_that_was_there_before_anyone_listened_didnt_enter() {
        let area = area();
        let mut run = Run::new(&area, Kind::Vessel);
        run.watched.heard_since = T;
        run.fix(None, at(14, 0.5, 0.0));
        assert_eq!((run.told(), run.known.take().unwrap().entered_at), (vec![], None));
        // It was seen outside, so it did come in.
        run.fix(Some((0.5, 1.5)), at(14, 0.5, 0.0));
        assert_eq!(run.told(), [(What::Enter, Some(How::Crossed))]);
        run.known = None;
        run.watched.since = T + Duration::HOUR;
        run.fix(Some((0.5, 1.5)), at(14, 0.5, 0.0));
        assert_eq!(run.told(), [], "before the operator asked");
    }

    #[test]
    fn geo007_first_heard_at_the_border_came_in_and_well_inside_appeared() {
        let area = area();
        let mut run = Run::new(&area, Kind::Aircraft);
        // 450 kt is 22 nautical miles in three minutes, 0.37 degrees.
        run.fix(None, at(0, 0.3, 450.0));
        assert_eq!(run.told(), [(What::Enter, Some(How::Edge))]);
        run.known = None;
        run.fix(None, at(0, 0.5, 450.0));
        assert_eq!(run.told(), [(What::Enter, Some(How::Appeared))]);
    }

    #[test]
    fn geo007_silence_near_the_border_is_leaving_and_elsewhere_going_dark() {
        let area = area();
        let mut run = Run::new(&area, Kind::Aircraft);
        run.fix(None, at(0, 0.8, 450.0)).told();
        run.silent(4, false, Some(30));
        assert_eq!(run.told(), []);
        run.silent(5, false, Some(30));
        assert_eq!(run.told(), [(What::Leave, Some(How::Edge))]);

        // The same silence of a watched one, which would have been heard outside too.
        let mut run = Run::new(&area, Kind::Aircraft);
        run.fix(None, at(0, 0.8, 450.0)).told();
        run.silent(29, true, Some(30));
        assert_eq!(run.told(), []);
        run.silent(30, true, Some(30));
        run.silent(31, true, Some(30));
        assert_eq!(run.told(), [(What::Dark, None)]);
        // Heard again outside.
        run.fix(None, at(50, 1.5, 450.0));
        let silent = run.events[0].silent;
        assert_eq!(
            (run.told()[..].to_vec(), silent),
            (vec![(What::Back, None), (What::Leave, Some(How::Crossed))], Some(Duration::minutes(50)))
        );
    }

    #[test]
    fn geo007_silence_counts_only_while_the_collector_hears() {
        let area = area();
        let mut run = Run::new(&area, Kind::Vessel);
        run.fix(None, at(0, 0.5, 8.0)).told();
        run.watched.heard_since = T + Duration::hours(3);
        run.silent(200, false, Some(60));
        assert_eq!(run.told(), []);
        run.silent(240, false, Some(60));
        assert_eq!(run.events[0].silent, Some(Duration::hours(4)), "but it says since when");
        assert_eq!(run.told(), [(What::Dark, None)]);
    }

    #[test]
    fn geo007_an_aircraft_that_lands_doesnt_go_dark() {
        let area = area();
        let mut run = Run::new(&area, Kind::Aircraft);
        run.fix(None, Fix { landed: true, ..at(0, 0.5, 90.0) }).told();
        assert!(run.silent(24 * 60, true, Some(30)), "it is still there tomorrow");
        assert!(!run.silent(8 * 24 * 60, true, Some(30)));
        assert_eq!(run.told(), []);
        run.fix(None, at(9 * 24 * 60, 1.5, 300.0));
        assert_eq!(run.told(), [(What::Leave, Some(How::Crossed))]);
    }

    fn path(minutes: i64, place: impl Fn(f64) -> (f64, f64)) -> Path {
        let (lat, lon) = place(0.0);
        let mut path = Path::new(T, lat, lon);
        for half in 1..=minutes * 2 {
            #[allow(clippy::cast_precision_loss)]
            let t = half as f64 / 2.0;
            let (lat, lon) = place(t);
            path.go(T + Duration::seconds(half * 30), lat, lon);
        }
        path
    }

    #[test]
    fn geo007_circling_and_drifting_is_loitering_and_passing_isnt() {
        let hour = Duration::HOUR;
        // A circle of 10 nautical miles across, once in 12 minutes.
        let circle = |t: f64| {
            let (sin, cos) = (t / 12.0 * std::f64::consts::TAU).sin_cos();
            (0.5 + sin / 12.0, 0.5 + cos / 12.0)
        };
        assert!(path(60, circle).loiters(Kind::Aircraft, hour));
        assert!(!path(40, circle).loiters(Kind::Aircraft, hour), "not for long enough");
        // Up and down a line, 20 minutes each way, and once along it.
        let patrol = |t: f64| (0.5, (t % 40.0 - 20.0).abs() / 60.0);
        assert!(path(60, patrol).loiters(Kind::Aircraft, hour));
        assert!(!path(60, |t| (0.5, t / 60.0)).loiters(Kind::Aircraft, hour));
        assert!(path(60, |_| (0.5, 0.5)).loiters(Kind::Aircraft, hour), "hovering");

        // A knot and a half, straight on; twelve; not at all.
        assert!(path(60, |t| (0.5, t * 1.5 / 3600.0)).loiters(Kind::Vessel, hour));
        assert!(!path(60, |t| (0.5, t * 12.0 / 3600.0)).loiters(Kind::Vessel, hour));
        assert!(!path(60, |_| (0.5, 0.5)).loiters(Kind::Vessel, hour));
        let mut anchored = path(60, |t| (0.5, t * 1.5 / 3600.0));
        anchored.rested = true;
        assert!(!anchored.loiters(Kind::Vessel, hour));
    }
}
