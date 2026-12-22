//! `site_watch` (GEO-031, card Q10b): a new satellite picture of a place next to the last clear one,
//! and what changed between them. A rule starts it when a monitor on `geo_cdse` finds a new pass; the
//! worker writes what it saw on the alert ([`outcome`]).
//!
//! **The last clear picture.** The last comparison of the same place says which one to use: its new
//! picture when most of the ground could be seen in it, else the one it was compared with. So a cloudy
//! day never becomes what the next one is compared with, and a change under the clouds is still found
//! later. Without an earlier comparison it is the newest scene with little cloud in the catalogue.
//!
//! Sentinel-2 only: `ai_scene_change` reads optical pictures, and radar has no clouds to wait out.

use heimdall_adapter_sdk::InputError;
use heimdall_core::timeutil::parse_py_isoformat;
use heimdall_jobs::recipe::{RecipeState, StepStatus};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use time::{Date, Duration, OffsetDateTime, UtcOffset};

use crate::recipe::{Earlier, Plan, Recipe, Seen, Want, read};

pub const NAME: &str = "site_watch";
pub const SEARCH: &str = "geo_cdse";
pub const DRAW: &str = "geo_satellite_history";
pub const COMPARE: &str = "ai_scene_change";
const SCENE: &str = "SentinelScene";
const PICTURE: &str = "SentinelRender";
/// The result the chain ends with.
pub const CHANGE: &str = "SceneChange";

const STYLES: [&str; 3] = ["true_color", "false_color", "swir"];
/// How far north and south Sentinel Hub draws.
const MAX_LAT: f64 = 85.0;
/// How far back a first clear picture is looked for.
const LOOK_BACK: Duration = Duration::days(90);
/// The most cloud of a whole scene that is taken for a clear one without having seen it, percent.
const CLEAR: u32 = 20;
/// The most scenes one search gives.
const MOST: u32 = 200;
/// A scene that covers this share of the place covers all of it.
const WHOLE: f64 = 0.995;
/// The share of the place that may be hidden in a picture the next one is compared with.
const HIDDEN: f64 = 0.2;

/// Why a place's first pictures can end without a comparison. It is no failure.
const NOTHING_CLEAR: &str = "there is no clear earlier picture to compare it with yet";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    bbox: Vec<f64>,
    taken_at: String,
    #[serde(default = "style")]
    style: String,
}

fn style() -> String {
    STYLES[0].to_owned()
}

/// A time, or a whole day.
fn moment(text: &str) -> Option<OffsetDateTime> {
    parse_py_isoformat(text)
        .or_else(|| parse_py_isoformat(&format!("{text}T00:00:00Z")))
        .map(|at| at.to_offset(UtcOffset::UTC))
}

/// A scene as the search gives it.
#[derive(Debug, Clone, Deserialize)]
struct Scene {
    id: String,
    acquired_at: Option<String>,
    cloud_cover: Option<f64>,
    coverage: Option<f64>,
}

impl Scene {
    fn at(&self) -> Option<OffsetDateTime> {
        self.acquired_at.as_deref().and_then(moment)
    }

    fn covers(&self) -> f64 {
        self.coverage.unwrap_or(0.0)
    }
}

/// One picture of an earlier comparison.
#[derive(Debug, Deserialize)]
struct Side {
    scene_id: String,
    acquired_at: String,
}

#[derive(Debug, Deserialize)]
struct Hidden {
    picture: String,
    #[serde(rename = "box")]
    at: [f64; 4],
}

/// What is read of a comparison.
#[derive(Debug, Deserialize)]
struct Compared {
    verdict: String,
    before: Side,
    after: Side,
    #[serde(default)]
    hidden: Vec<Hidden>,
}

impl Compared {
    /// Whether most of the place could be seen in `before` or `after`.
    fn clear(&self, picture: &str) -> bool {
        let boxes = self.hidden.iter().filter(|h| h.picture == picture);
        boxes.map(|h| (h.at[2] - h.at[0]).max(0.0) * (h.at[3] - h.at[1]).max(0.0)).sum::<f64>() <= HIDDEN
    }

    /// The clear picture it leaves for the next comparison.
    fn leaves(self) -> Option<String> {
        if self.verdict != "cant_tell" && self.clear("after") {
            Some(self.after.scene_id)
        } else if self.clear("before") {
            Some(self.before.scene_id)
        } else {
            None
        }
    }
}

/// The comparisons of this place that were about pictures from before `taken`, the last one first.
fn before(seen: &Seen<'_>, taken: OffsetDateTime) -> Vec<Compared> {
    let mut out: Vec<(OffsetDateTime, Compared)> = seen
        .earlier
        .iter()
        .filter_map(|payload| serde_json::from_value::<Compared>(payload.clone()).ok())
        .filter_map(|c| Some((moment(&c.after.acquired_at)?, c)))
        .filter(|(at, _)| *at < taken)
        .collect();
    // Stable: of two comparisons of one picture, the later one stays first.
    out.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    out.into_iter().map(|(_, c)| c).collect()
}

/// Scenes in which a comparison found too much of the place hidden.
fn cloudy(earlier: &[Compared]) -> Vec<String> {
    let mut out = Vec::new();
    for c in earlier {
        for (picture, side) in [("before", &c.before), ("after", &c.after)] {
            if !c.clear(picture) {
                out.push(side.scene_id.clone());
            }
        }
    }
    out
}

fn better(a: &Scene, b: &Scene) -> std::cmp::Ordering {
    let cloud = |s: &Scene| s.cloud_cover.unwrap_or(100.0);
    // A pass comes as overlapping tiles, and can be processed again: the name of the later one is greater.
    a.covers().total_cmp(&b.covers()).then(cloud(b).total_cmp(&cloud(a))).then(a.id.cmp(&b.id))
}

/// The scene the alert is about: of the tiles of that pass the one that shows most of the place.
fn new_scene(seen: &Seen<'_>, taken: OffsetDateTime, whole_day: bool) -> Option<Scene> {
    let fits = |at: OffsetDateTime| if whole_day { at.date() == taken.date() } else { at == taken };
    scenes(seen).into_iter().filter(|s| s.at().is_some_and(fits)).max_by(better)
}

/// The newest clear scene of an earlier day that shows the whole place; without one, the one that shows
/// most of it.
fn clear_scene(seen: &Seen<'_>, taken: OffsetDateTime, not: &[String]) -> Option<String> {
    let found = scenes(seen).into_iter().filter(|s| {
        s.at().is_some_and(|at| at.date() < taken.date())
            && s.cloud_cover.is_some_and(|c| c <= f64::from(CLEAR))
            && !not.contains(&s.id)
    });
    found
        .max_by(|a, b| {
            let whole = |s: &Scene| s.covers() >= WHOLE;
            let shows = if whole(a) && whole(b) {
                std::cmp::Ordering::Equal
            } else {
                a.covers().total_cmp(&b.covers())
            };
            shows.then(a.at().cmp(&b.at())).then(better(a, b))
        })
        .map(|s| s.id)
}

fn scenes(seen: &Seen<'_>) -> Vec<Scene> {
    seen.of_kind(SCENE).filter_map(|payload| serde_json::from_value(payload.clone()).ok()).collect()
}

pub struct SiteWatch;

impl Recipe for SiteWatch {
    fn name(&self) -> &'static str {
        NAME
    }

    fn title(&self) -> &'static str {
        "Site watch"
    }

    fn summary(&self) -> &'static str {
        "Draws a new Sentinel-2 picture of a place next to the last clear one and says what changed."
    }

    fn steps(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("find", "The new scene and the last clear one"),
            ("draw", "Both pictures of the place"),
            ("compare", "What changed between them"),
        ]
    }

    fn tools(&self) -> &'static [&'static str] {
        &[SEARCH, DRAW, COMPARE]
    }

    fn first_tools(&self) -> &'static [&'static str] {
        &[SEARCH]
    }

    fn reads(&self) -> &'static [&'static str] {
        &[SCENE, PICTURE]
    }

    fn starts_from(&self) -> &'static [(&'static str, &'static str)] {
        &[]
    }

    fn earlier(&self) -> Option<Earlier> {
        Some(Earlier { kind: CHANGE, same: &["bbox", "style"] })
    }

    fn input_schema(&self) -> Value {
        json!({
            "title": "Site watch",
            "type": "object",
            "properties": {
                "bbox": {
                    "type": "array", "items": {"type": "number"}, "minItems": 4, "maxItems": 4,
                    "title": "Box", "description": "[west, south, east, north] in degrees",
                },
                "taken_at": {
                    "type": "string", "title": "Taken",
                    "description": "When the new scene was taken: the time a search gives, or a day (UTC)",
                },
                "style": {
                    "type": "string", "enum": STYLES, "default": STYLES[0], "title": "Style",
                    "description": "true_color, false_color (plants red) or swir (fires, burnt ground)",
                },
            },
            "required": ["bbox", "taken_at"],
        })
    }

    fn check(&self, input: &Map<String, Value>) -> Result<Map<String, Value>, Vec<InputError>> {
        let (typed, map) = read::<Input>(input)?;
        let mut errors = Vec::new();
        let fits = matches!(typed.bbox[..], [w, s, e, n]
            if -180.0 <= w && w < e && e <= 180.0 && -MAX_LAT <= s && s < n && n <= MAX_LAT);
        if !fits {
            let msg = format!(
                "Value error, bbox is [west, south, east, north] with west < east and south < north, from \
                 {MAX_LAT}° south to {MAX_LAT}° north"
            );
            errors.push(InputError::at("bbox", msg));
        }
        if moment(&typed.taken_at).is_none() {
            errors.push(InputError::at("taken_at", "Value error, give a time or a day, as 2026-11-14"));
        }
        if !STYLES.contains(&typed.style.as_str()) {
            errors.push(InputError::at("style", format!("Input should be one of {}", STYLES.join(", "))));
        }
        if errors.is_empty() { Ok(map) } else { Err(errors) }
    }

    fn plan(&self, step: &str, seen: &Seen<'_>) -> Plan {
        let Some((input, taken)) =
            seen.input_as::<Input>().and_then(|input| moment(&input.taken_at).map(|at| (input, at)))
        else {
            return Plan::Skip("the recipe's input can't be read".to_owned());
        };
        let earlier = before(seen, taken);
        let not = cloudy(&earlier);
        let left = earlier.into_iter().next().and_then(Compared::leaves);
        match step {
            "find" => {
                let search = |from: Date, to: Date, cloud: u32| {
                    let input = json!({
                        "bbox": input.bbox, "satellite": "sentinel-2", "max_cloud": cloud,
                        "date_from": from.to_string(), "date_to": to.to_string(), "max_results": MOST,
                    });
                    Want::fields(SEARCH, input)
                };
                let day = taken.date();
                let mut wants = vec![search(day, day, 100)];
                if left.is_none()
                    && let (Some(from), Some(to)) = (day.checked_sub(LOOK_BACK), day.previous_day())
                {
                    wants.push(search(from, to, CLEAR));
                }
                Plan::Run { wants, note: None }
            }
            "draw" => {
                let Some(new) = new_scene(seen, taken, input.taken_at.len() <= 10) else {
                    return Plan::Skip("the catalogue has no scene of this place from that time".to_owned());
                };
                let Some(clear) = left.or_else(|| clear_scene(seen, taken, &not)) else {
                    return Plan::Skip(NOTHING_CLEAR.to_owned());
                };
                let input = json!({"bbox": input.bbox, "scene_ids": [clear, new.id], "style": input.style});
                Plan::Run { wants: vec![Want::fields(DRAW, input)], note: None }
            }
            "compare" => {
                let mut pictures: Vec<(OffsetDateTime, &str, &str)> = seen
                    .of_kind(PICTURE)
                    .filter_map(|p| {
                        let at = moment(p["acquired_at"].as_str()?)?;
                        Some((at, p["scene_id"].as_str()?, p["sha256"].as_str()?))
                    })
                    .collect();
                pictures.sort_unstable();
                // A retried run can have drawn a scene twice.
                pictures.dedup_by_key(|(_, scene, _)| *scene);
                let [(_, _, before), (_, _, after)] = pictures[..] else {
                    return Plan::Skip("there are no two pictures to compare".to_owned());
                };
                let input = json!({"before_sha256": before, "after_sha256": after});
                Plan::Run { wants: vec![Want::fields(COMPARE, input)], note: None }
            }
            other => Plan::Skip(format!("there is no step {other}")),
        }
    }
}

/// What a chain that has ended came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// It ended with a comparison.
    Compared,
    /// The place has no clear earlier picture yet.
    NothingClear,
    /// A step came to nothing, and why as far as the recipe knows.
    Failed { why: String },
}

/// Reads it off the recipe's state; `compared` is whether the job has a [`CHANGE`].
pub fn outcome(state: &RecipeState, compared: bool) -> Outcome {
    if compared {
        return Outcome::Compared;
    }
    // What stopped the chain is the first step that came to nothing; the ones after it follow from it.
    let stopped = state.steps.iter().find(|s| s.status != StepStatus::Done);
    match stopped.and_then(|s| s.notes.first()) {
        Some(why) if why == NOTHING_CLEAR => Outcome::NothingClear,
        Some(why) => Outcome::Failed { why: why.clone() },
        None => Outcome::Failed { why: "the comparison gave no answer".to_owned() },
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::recipe::{Found, WantInput};

    const TAKEN: &str = "2026-11-14T10:20:21.024Z";

    fn input() -> Map<String, Value> {
        let input = json!({"bbox": [13.0, 52.0, 13.1, 52.1], "taken_at": TAKEN});
        SiteWatch.check(input.as_object().unwrap()).unwrap()
    }

    fn plan(step: &str, results: &[Found], earlier: &[Value]) -> Plan {
        let input = input();
        let seen = Seen { input: &input, steps: &[], results, earlier, tools: &[], room: 100 };
        SiteWatch.plan(step, &seen)
    }

    fn scene(id: &str, at: &str, cloud: f64, coverage: f64) -> Found {
        let payload = json!({"id": id, "acquired_at": at, "cloud_cover": cloud, "coverage": coverage});
        Found { kind: SCENE.to_owned(), payload }
    }

    /// A comparison; `hidden` is `(picture, share)`.
    fn compared(verdict: &str, before: &str, after: (&str, &str), hidden: &[(&str, f64)]) -> Value {
        let hidden: Vec<Value> =
            hidden.iter().map(|(p, share)| json!({"picture": p, "box": [0.0, 0.0, share, 1.0]})).collect();
        json!({
            "verdict": verdict, "hidden": hidden,
            "before": {"scene_id": before, "acquired_at": "2026-10-01T10:20:21Z"},
            "after": {"scene_id": after.0, "acquired_at": after.1},
        })
    }

    fn inputs(plan: Plan) -> Vec<Map<String, Value>> {
        let Plan::Run { wants, .. } = plan else { panic!("{plan:?}") };
        let fields = |want: Want| match want.input {
            WantInput::Fields(map) => map,
            other => panic!("{other:?}"),
        };
        wants.into_iter().map(fields).collect()
    }

    fn drawn(results: &[Found], earlier: &[Value]) -> Value {
        inputs(plan("draw", results, earlier)).remove(0)["scene_ids"].clone()
    }

    #[test]
    fn geo031_the_first_time_a_clear_scene_is_looked_for_in_the_days_before() {
        let asked = inputs(plan("find", &[], &[]));
        assert_eq!(asked.len(), 2);
        assert_eq!(
            (&asked[0]["date_from"], &asked[0]["date_to"]),
            (&json!("2026-11-14"), &json!("2026-11-14"))
        );
        assert_eq!(asked[0]["max_cloud"], 100, "the new scene is drawn whatever its cloud");
        assert_eq!(
            (&asked[1]["date_from"], &asked[1]["date_to"]),
            (&json!("2026-08-16"), &json!("2026-11-13"))
        );
        assert_eq!(asked[1]["max_cloud"], 20);

        let results = [
            scene("part", TAKEN, 1.0, 0.4),
            scene("new", TAKEN, 9.0, 1.0),
            scene("other pass", "2026-11-14T10:10:00Z", 0.0, 1.0),
            scene("newest, half", "2026-11-12T10:20:00Z", 0.0, 0.5),
            scene("newer", "2026-11-09T10:20:00Z", 12.0, 1.0),
            scene("clearest", "2026-11-04T10:20:00Z", 0.0, 1.0),
        ];
        assert_eq!(drawn(&results, &[]), json!(["newer", "new"]));
        assert_eq!(drawn(&results[..4], &[]), json!(["newest, half", "new"]));
        assert_eq!(plan("draw", &results[..3], &[]), Plan::Skip(NOTHING_CLEAR.to_owned()));
        assert!(matches!(plan("draw", &results[3..], &[]), Plan::Skip(why) if why.contains("no scene")));
    }

    #[test]
    fn geo031_the_next_is_compared_with_the_last_one_that_was_clear() {
        let new = [scene("new", TAKEN, 9.0, 1.0)];
        let day = "2026-11-09T10:20:00Z";
        for (earlier, reference) in [
            (compared("no_visible_change", "old", ("last", day), &[]), "last"),
            (compared("changed", "old", ("last", day), &[("after", 0.1), ("before", 0.5)]), "last"),
            // Clouds, over the new picture only: the one before it stays.
            (compared("cant_tell", "old", ("last", day), &[("after", 0.9)]), "old"),
            (compared("no_visible_change", "old", ("last", day), &[("after", 0.3)]), "old"),
            (compared("changed", "old", ("last", day), &[("after", 0.3)]), "old"),
            // Not sure of what it saw: both are clear, and the older one shows the change still.
            (compared("cant_tell", "old", ("last", day), &[]), "old"),
        ] {
            assert_eq!(inputs(plan("find", &[], std::slice::from_ref(&earlier))).len(), 1);
            assert_eq!(drawn(&new, &[earlier]), json!([reference, "new"]));
        }
        // The last by when its picture was taken, not by when it was compared; and none of later ones.
        let several = [
            compared("no_visible_change", "a", ("b", "2026-10-20T10:20:00Z"), &[]),
            compared("no_visible_change", "a", ("c", day), &[]),
            compared("no_visible_change", "a", ("later", "2026-11-19T10:20:00Z"), &[]),
        ];
        assert_eq!(drawn(&new, &several), json!(["c", "new"]));
    }

    #[test]
    fn geo031_a_scene_that_turned_out_cloudy_is_not_taken_for_a_clear_one() {
        let earlier =
            [compared("cant_tell", "x", ("y", "2026-11-09T10:20:00Z"), &[("before", 0.6), ("after", 0.6)])];
        assert_eq!(inputs(plan("find", &[], &earlier)).len(), 2);
        let results = [
            scene("new", TAKEN, 9.0, 1.0),
            scene("y", "2026-11-09T10:20:00Z", 5.0, 1.0),
            scene("x", "2026-11-04T10:20:00Z", 5.0, 1.0),
            scene("z", "2026-10-30T10:20:00Z", 5.0, 1.0),
        ];
        assert_eq!(drawn(&results, &earlier), json!(["z", "new"]));
        assert_eq!(plan("draw", &results[..3], &earlier), Plan::Skip(NOTHING_CLEAR.to_owned()));
    }

    #[test]
    fn geo031_two_pictures_are_compared_the_earlier_first() {
        let picture = |scene: &str, at: &str, sha: &str| Found {
            kind: PICTURE.to_owned(),
            payload: json!({"scene_id": scene, "acquired_at": at, "sha256": sha}),
        };
        let results = [
            picture("new", TAKEN, "b"),
            picture("old", "2026-11-09T10:20:00Z", "a"),
            picture("old", "2026-11-09T10:20:00Z", "a2"),
        ];
        let asked = inputs(plan("compare", &results, &[]));
        assert_eq!(json!(asked), json!([{"before_sha256": "a", "after_sha256": "b"}]));
        assert!(matches!(plan("compare", &results[..1], &[]), Plan::Skip(_)));
    }

    #[test]
    fn geo031_an_input_is_a_box_a_time_and_a_style() {
        let wrong = |bbox: Value, taken: &str, style: &str| {
            let input = json!({"bbox": bbox, "taken_at": taken, "style": style});
            let errors = SiteWatch.check(input.as_object().unwrap()).unwrap_err();
            errors.iter().map(|e| e.to_string().split(':').next().unwrap().to_owned()).collect::<Vec<_>>()
        };
        let good = json!([13, 52, 13.1, 52.1]);
        assert_eq!(wrong(json!([13, 52, 13]), TAKEN, "swir"), ["bbox"]);
        assert_eq!(wrong(json!([13, 52, 12, 53]), TAKEN, "swir"), ["bbox"]);
        assert_eq!(wrong(json!([13, 80, 14, 89]), TAKEN, "swir"), ["bbox"]);
        assert_eq!(wrong(good.clone(), "yesterday", "swir"), ["taken_at"]);
        assert_eq!(wrong(good, "2026-11-14", "radar"), ["style"]);
    }
}
