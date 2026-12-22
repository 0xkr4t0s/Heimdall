//! `geo_satellite_history` (GEO-005, card W1.9): one place from above at several dates, all drawn on
//! one frame so that any two can be laid over each other.
//!
//! Either the adapter picks the scenes, by splitting a range of days into equal parts and taking the
//! clearest Sentinel-2 scene of each, or the input names them (`scene_ids`, from a `geo_cdse`
//! search). Each picture is captured as `geo_cdse` captures a render.

use std::sync::LazyLock;

use async_trait::async_trait;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, InputError, RunContext, RunSummary, emit_result,
    is_cancelled,
};
use serde_json::{Map, Value, json};
use time::{Date, Duration, OffsetDateTime};

use crate::area::{Area, Frame, MAX_LAT};
use crate::catalogue::{SentinelScene, search_body};
use crate::input::{SearchInput, bbox, date, dump_date, field, number, scene, style, whole};
use crate::scene::{Collection, Scene, Style};
use crate::{Drawing, GeoCdse, max_px, plural};

/// The manifest.
pub const ADAPTER_TOML: &str = include_str!("../history.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("geo_satellite_history's history.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> GeoSatelliteHistory {
    GeoSatelliteHistory::default()
}

/// The most pictures of one run; the agent looks at six a round (docs/13 §4.3).
pub const MAX_PICTURES: usize = 6;
/// The side of the square around a point, metres.
const SIZE_M: (f64, f64) = (500.0, 20_000.0);
/// How many scenes of each part of the range are looked at, the clearest first.
const LOOKED_AT: i64 = 40;
/// A scene that covers this share of the area covers all of it.
const WHOLE: f64 = 0.995;
/// Metres in a degree of latitude.
const DEGREE_M: f64 = 111_320.0;

// ---------- the input ----------

/// Which scenes to draw.
#[derive(Debug, Clone, PartialEq)]
pub enum Pick {
    /// The clearest one of each of `pictures` equal parts of the range.
    Clearest {
        date_from: Date,
        /// The last day, included; None is today.
        date_to: Option<Date>,
        pictures: usize,
        /// Percent of the whole scene.
        max_cloud: f64,
    },
    /// These, oldest first, each once.
    Scenes(Vec<Scene>),
}

/// A validated job input.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryInput {
    /// The place as it was given, None with a box.
    pub place: Option<Place>,
    /// West, south, east, north: what every picture shows.
    pub bbox: [f64; 4],
    pub pick: Pick,
    /// None: true colour for optical scenes, a radar composite or grey for radar ones.
    pub style: Option<Style>,
}

/// A point and the side of the square around it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub latitude: f64,
    pub longitude: f64,
    pub size_m: f64,
}

impl Place {
    fn bbox(self) -> [f64; 4] {
        let north = self.size_m / 2.0 / DEGREE_M;
        let east = north / self.latitude.to_radians().cos();
        [self.longitude - east, self.latitude - north, self.longitude + east, self.latitude + north]
    }
}

/// The area: a point with `size_m`, or a box.
fn area(object: &Map<String, Value>, errors: &mut Vec<InputError>) -> Option<(Option<Place>, [f64; 4])> {
    if object.get("bbox").is_some_and(|v| !v.is_null()) {
        let read = |value: &Value| bbox(value).map(|area| area.bounds());
        let found = field(object, "bbox", None, errors, read)?;
        if found[1] < -MAX_LAT || found[3] > MAX_LAT {
            let msg = format!("Value error, pictures reach from {MAX_LAT}° south to {MAX_LAT}° north");
            errors.push(InputError::at("bbox", msg));
            return None;
        }
        return Some((None, found));
    }
    let latitude = field(object, "latitude", None, errors, number(-84.0, 84.0));
    let longitude = field(object, "longitude", None, errors, number(-180.0, 180.0));
    let size_m = field(object, "size_m", Some(5000.0), errors, number(SIZE_M.0, SIZE_M.1));
    let place = Place { latitude: latitude?, longitude: longitude?, size_m: size_m? };
    let around = place.bbox();
    if around[0] < -180.0 || around[2] > 180.0 {
        let msg = "Value error, the square around this place crosses the antimeridian; make it smaller";
        errors.push(InputError::at("size_m", msg));
        return None;
    }
    Some((Some(place), around))
}

fn scenes(value: &Value) -> Result<Vec<Scene>, String> {
    let items = value.as_array().ok_or("Input should be a valid list")?;
    if items.is_empty() || items.len() > MAX_PICTURES {
        return Err(format!("Value error, give 1 to {MAX_PICTURES} scenes"));
    }
    let mut out = items.iter().map(scene).collect::<Result<Vec<_>, _>>()?;
    out.sort_by(|a, b| (a.start, &a.id).cmp(&(b.start, &b.id)));
    out.dedup();
    Ok(out)
}

fn clearest(object: &Map<String, Value>, errors: &mut Vec<InputError>) -> Option<Pick> {
    let date_from = field(object, "date_from", None, errors, date);
    let date_to = field(object, "date_to", Some(None), errors, |v| date(v).map(Some));
    if let (Some(from), Some(Some(to))) = (date_from, date_to)
        && to < from
    {
        errors.push(InputError::at("date_to", "Value error, date_to is before date_from"));
    }
    #[allow(clippy::cast_possible_wrap)] // six
    let most = MAX_PICTURES as i64;
    let pictures = field(object, "pictures", Some(4), errors, whole(1, most));
    let max_cloud = field(object, "max_cloud", Some(30.0), errors, number(0.0, 100.0));
    Some(Pick::Clearest {
        date_from: date_from?,
        date_to: date_to?,
        pictures: usize::try_from(pictures?).ok()?,
        max_cloud: max_cloud?,
    })
}

impl AdapterInput for HistoryInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Value::Object(object) = raw else {
            let msg = "Input should be a valid dictionary or instance of HistoryInput";
            return Err(vec![InputError::new(Vec::new(), msg)]);
        };
        let mut errors = Vec::new();
        let area = area(object, &mut errors);
        let pick = if object.get("scene_ids").is_some_and(|v| !v.is_null()) {
            field(object, "scene_ids", None, &mut errors, scenes).map(Pick::Scenes)
        } else {
            clearest(object, &mut errors)
        };
        let style = field(object, "style", Some(None), &mut errors, |v| style(v).map(Some));
        if let (Some(pick), Some(Some(style))) = (&pick, style) {
            let fits = match pick {
                Pick::Clearest { .. } => matches!(style, Style::TrueColor | Style::FalseColor | Style::Swir),
                Pick::Scenes(scenes) => scenes.iter().all(|s| s.evalscript(style).is_some()),
            };
            if !fits {
                let msg = format!("Value error, not every scene can be drawn as {}", style.as_str());
                errors.push(InputError::at("style", msg));
            }
        }
        match (area, pick, style) {
            (Some((place, bbox)), Some(pick), Some(style)) if errors.is_empty() => {
                Ok(Self { place, bbox, pick, style })
            }
            _ => Err(errors),
        }
    }

    fn dump(&self) -> Option<Value> {
        let mut out = match &self.pick {
            Pick::Clearest { date_from, date_to, pictures, max_cloud } => json!({
                "date_from": dump_date(*date_from),
                "date_to": date_to.map(dump_date),
                "pictures": pictures,
                "max_cloud": max_cloud,
            }),
            Pick::Scenes(scenes) => {
                json!({"scene_ids": scenes.iter().map(|s| s.id.as_str()).collect::<Vec<_>>()})
            }
        };
        match self.place {
            Some(place) => {
                out["latitude"] = json!(place.latitude);
                out["longitude"] = json!(place.longitude);
                out["size_m"] = json!(place.size_m);
            }
            None => out["bbox"] = json!(self.bbox),
        }
        out["style"] = json!(self.style);
        Some(out)
    }

    fn json_schema() -> Value {
        let nullable = |schema: Value, title: &str, description: &str| json!({"anyOf": [schema, {"type": "null"}], "default": null, "title": title, "description": description});
        json!({
            "title": "HistoryInput",
            "type": "object",
            "description": "Give latitude and longitude, or bbox; and date_from, or scene_ids.",
            "properties": {
                "latitude": nullable(json!({"type": "number", "minimum": -84, "maximum": 84}), "Latitude", "The middle of the pictures"),
                "longitude": nullable(json!({"type": "number", "minimum": -180, "maximum": 180}), "Longitude", "The middle of the pictures"),
                "size_m": {
                    "default": 5000,
                    "minimum": SIZE_M.0,
                    "maximum": SIZE_M.1,
                    "title": "Side, metres",
                    "type": "number",
                    "description": "Of the square around the place. A pixel is 10 m, so 5000 gives 500 pixels",
                },
                "date_from": nullable(json!({"type": "string", "format": "date"}), "From", "First day (UTC). Sentinel-2 pictures start in mid-2015"),
                "date_to": nullable(json!({"type": "string", "format": "date"}), "To", "Last day (UTC), included; left out, today"),
                "pictures": {
                    "default": 4,
                    "minimum": 1,
                    "maximum": MAX_PICTURES,
                    "title": "Pictures",
                    "type": "integer",
                    "description": "The range is split into this many equal parts, and each gives its clearest picture",
                },
                "max_cloud": {
                    "default": 30,
                    "minimum": 0,
                    "maximum": 100,
                    "title": "Most cloud, %",
                    "type": "number",
                    "description": "Of the whole scene, about 110 km across, not of the place",
                },
                "style": nullable(
                    json!({"type": "string", "enum": Style::ALL}),
                    "Style",
                    "true_color (default), false_color (plants red) or swir (fires, burnt ground); radar or radar_gray for Sentinel-1 scenes in scene_ids",
                ),
                "bbox": nullable(
                    json!({"type": "array", "items": {"type": "number"}, "minItems": 4, "maxItems": 4}),
                    "Box",
                    "In place of latitude and longitude: west, south, east, north in degrees",
                ),
                "scene_ids": nullable(
                    json!({"type": "array", "items": {"type": "string"}, "minItems": 1, "maxItems": MAX_PICTURES}),
                    "Scenes",
                    "In place of the dates: ids a geo_cdse search returned",
                ),
            },
        })
    }
}

// ---------- picking ----------

/// The range in at most `parts` runs of whole days, as equal as they can be, oldest first.
fn split(from: Date, to: Date, parts: usize) -> Vec<(Date, Date)> {
    let days = (to - from).whole_days() + 1;
    let parts = i64::try_from(parts).unwrap_or(1).min(days);
    (0..parts)
        .map(|i| {
            let day = |n: i64| from + Duration::days(n);
            (day(i * days / parts), day((i + 1) * days / parts - 1))
        })
        .collect()
}

/// The clearest scene that covers the whole area or, when none does, the one that covers most of it.
fn best(scenes: Vec<SentinelScene>) -> Option<(Scene, SentinelScene)> {
    let covered = |s: &SentinelScene| s.coverage.map_or(0.0, |c| if c >= WHOLE { 1.0 } else { c });
    let cloud = |s: &SentinelScene| s.cloud_cover.unwrap_or(100.0);
    scenes.into_iter().filter(|s| covered(s) > 0.0).filter_map(|s| Some((Scene::parse(&s.id)?, s))).min_by(
        |(_, a), (_, b)| covered(b).total_cmp(&covered(a)).then_with(|| cloud(a).total_cmp(&cloud(b))),
    )
}

/// A scene to draw, with the evidence that holds its catalogue entry.
struct Chosen {
    scene: Scene,
    known: SentinelScene,
    entry_sha256: String,
}

/// The adapter.
#[derive(Debug, Clone, Default)]
pub struct GeoSatelliteHistory {
    hub: GeoCdse,
}

impl GeoSatelliteHistory {
    /// The scenes to draw, oldest first, how many answers were captured, and what was not found.
    async fn choose(
        ctx: &dyn RunContext,
        input: &HistoryInput,
    ) -> Result<(Vec<Chosen>, i64, Vec<String>), AdapterError> {
        let (mut chosen, mut captured, mut missing) = (Vec::new(), 0, Vec::new());
        match &input.pick {
            Pick::Scenes(scenes) => {
                for scene in scenes {
                    let (known, entry_sha256) = GeoCdse::look_up(ctx, scene, input.bbox).await?;
                    captured += 1;
                    chosen.push(Chosen { scene: scene.clone(), known, entry_sha256 });
                }
            }
            Pick::Clearest { date_from, date_to, pictures, max_cloud } => {
                let today = OffsetDateTime::now_utc().date();
                let last = date_to.map_or(today, |day| day.min(today));
                if last < *date_from {
                    return Err(AdapterError::invalid_input("date_from is in the future"));
                }
                for (from, to) in split(*date_from, last, *pictures) {
                    let search = SearchInput {
                        area: Area::Bbox(input.bbox),
                        collections: vec![Collection::Sentinel2],
                        date_from: from,
                        date_to: to,
                        max_cloud: *max_cloud,
                        max_results: LOOKED_AT,
                        watch: false,
                    };
                    let mut body = search_body(&search, Collection::Sentinel2);
                    body["limit"] = json!(LOOKED_AT);
                    body["sortby"] = json!([{"field": "properties.eo:cloud_cover", "direction": "asc"}]);
                    let (found, answer) =
                        GeoCdse::ask(ctx, body, Collection::Sentinel2, &search.area).await?;
                    captured += 1;
                    match best(found) {
                        Some((scene, known)) => chosen.push(Chosen { scene, known, entry_sha256: answer }),
                        None => missing
                            .push(format!("no scene with at most {max_cloud}% cloud from {from} to {to}")),
                    }
                }
            }
        }
        Ok((chosen, captured, missing))
    }
}

#[async_trait]
impl Adapter for GeoSatelliteHistory {
    type Input = HistoryInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: HistoryInput) -> Result<RunSummary, AdapterError> {
        let client = GeoCdse::client(ctx)?;
        let max_px = max_px(ctx)?;
        ctx.progress(0.0, "looking for scenes").await?;
        let (chosen, captured, mut missing) = Self::choose(ctx, &input).await?;

        // One frame for all, at the finest pixel any of the scenes has.
        let style = |scene: &Scene| input.style.unwrap_or_else(|| scene.default_style());
        let native = chosen.iter().map(|c| c.scene.native_m(style(&c.scene))).fold(f64::INFINITY, f64::min);
        let frame = Frame::new(input.bbox, None, native, max_px)
            .map_err(|_| AdapterError::invalid_input("the area is too big"))?;

        let (mut drawn, mut spent) = (Vec::new(), 0.0);
        for (n, Chosen { scene, known, entry_sha256 }) in chosen.iter().enumerate() {
            #[allow(clippy::cast_precision_loss)] // at most six
            let done = 20.0 + 80.0 * n as f64 / chosen.len() as f64;
            let day = scene.start.date();
            ctx.progress(done, &format!("drawing {day} ({} of {})", n + 1, chosen.len())).await?;
            let style = style(scene);
            let evalscript = scene.evalscript(style).ok_or_else(|| {
                AdapterError::invalid_input(format!("this scene can't be drawn as {}", style.as_str()))
            })?;
            let drawing = Drawing { scene, known, entry_sha256, style, evalscript, frame: &frame };
            match self.hub.draw(ctx, &client, &drawing).await {
                Ok((render, units)) => {
                    emit_result(ctx, &render).await?;
                    spent += units.unwrap_or(0.0);
                    drawn.push(day);
                }
                Err(e) if is_cancelled(&e) => return Err(e),
                // Sentinel Hub doesn't hold this scene here; it may hold the others.
                Err(e) if e.class == heimdall_adapter_sdk::ErrorClass::InvalidInput => {
                    missing.push(format!("{day}: {}", e.message));
                }
                // The pictures there are stay: a retry would pay for them again and list them twice.
                Err(e) if !drawn.is_empty() => {
                    missing.push(format!("stopped at {day}: {}", e.message));
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        ctx.progress(100.0, "done").await?;

        let mut message = match drawn[..] {
            [] => "no picture".to_owned(),
            [day] => format!("1 picture, of {day}"),
            [first, .., last] => format!("{} from {first} to {last}", plural(drawn.len(), "picture")),
        };
        if !drawn.is_empty() {
            message += &format!(
                ", {}×{} pixels at {:.0} m, {spent:.2} processing units",
                frame.width, frame.height, frame.resolution_m
            );
        }
        if !missing.is_empty() {
            message += &format!("; {}", missing.join("; "));
        }
        let results = i64::try_from(drawn.len()).unwrap_or(i64::MAX);
        Ok(RunSummary { message, results, evidence: captured + results, tool_version: None })
    }
}

#[cfg(test)]
mod tests {
    use time::macros::date;

    use super::*;

    #[test]
    fn a_range_splits_into_equal_runs_of_days_without_gaps() {
        assert_eq!(
            split(date!(2026 - 01 - 01), date!(2026 - 01 - 10), 3),
            [
                (date!(2026 - 01 - 01), date!(2026 - 01 - 03)),
                (date!(2026 - 01 - 04), date!(2026 - 01 - 06)),
                (date!(2026 - 01 - 07), date!(2026 - 01 - 10)),
            ]
        );
        // No more parts than days.
        let day = date!(2026 - 01 - 01);
        assert_eq!(split(day, day, 4), [(day, day)]);
        for parts in 1..=MAX_PICTURES {
            let runs = split(date!(2017 - 03 - 05), date!(2026 - 12 - 22), parts);
            assert_eq!(runs.len(), parts);
            assert!(runs.windows(2).all(|w| w[1].0 == w[0].1.next_day().unwrap()));
        }
    }

    #[test]
    fn the_clearest_scene_that_covers_the_area_wins() {
        let scene = |tile: &str, coverage: Option<f64>, cloud: f64| SentinelScene {
            id: format!("S2B_MSIL2A_20261114T221759_N0513_R115_T{tile}_20261114T223616"),
            collection: Collection::Sentinel2,
            platform: None,
            acquired_at: None,
            cloud_cover: Some(cloud),
            coverage,
            bbox: None,
            geometry: Value::Null,
            orbit_state: None,
            relative_orbit: None,
            grid: None,
            instrument_mode: None,
            polarizations: Vec::new(),
            url: String::new(),
            tile_url: None,
        };
        let pick = |list: Vec<SentinelScene>| best(list).map(|(_, s)| s.id[39..44].to_owned());
        let all = [
            scene("04VDL", Some(0.6), 0.1),
            scene("04VEL", Some(1.0), 20.0),
            scene("04VFL", Some(1.0), 5.0),
            scene("04VGL", None, 0.0),
        ];
        assert_eq!(pick(all.to_vec()).as_deref(), Some("04VFL"));
        assert_eq!(pick(vec![all[0].clone(), all[3].clone()]).as_deref(), Some("04VDL"));
        assert_eq!(pick(vec![all[3].clone(), scene("04VHL", Some(0.0), 0.0)]), None);
    }

    #[test]
    fn a_place_is_a_square_on_the_ground() {
        let [w, s, e, n] = Place { latitude: 60.0, longitude: 10.0, size_m: 11_132.0 }.bbox();
        assert!((n - s - 0.1).abs() < 1e-9 && (e - w - 0.2).abs() < 1e-9, "{w} {s} {e} {n}");
    }
}
