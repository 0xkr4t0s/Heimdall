//! Turns what the model answered into what the investigation takes, and drops the rest.
//!
//! Nothing here fails a round. An item outside the closed lists (13 §5.3, §5.4, §6), one that doesn't
//! read, a repeat, or one past a round's limit is left out and noted as [`Dropped`]; the adapter logs
//! the notes and keeps them in the round's trail step.

use std::collections::{BTreeMap, BTreeSet};

use heimdall_adapter_sdk::context::SkillInfo;
use heimdall_geoint_types::vocab::{is_iso_alpha2, is_scene_tag};
use heimdall_geoint_types::{
    CONSTRAINT_KINDS, CandidateIn, ClueIn, ClueType, Constraint, Geometry, Position, ToolBox, ToolRequest,
    ToolResult, ToolStatus,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::briefing::Refs;
use crate::pictures::{Picture, SUBJECT};
use crate::text::{clip, one_line};
use crate::video;

/// Something the model answered that was left out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Dropped {
    /// `clue`, `constraint`, `place`, `tool_call`, `skill`, …
    pub what: String,
    /// The start of it, as the model wrote it.
    pub item: String,
    pub why: String,
}

/// The notes of one round.
#[derive(Debug, Default)]
pub struct Notes(pub Vec<Dropped>);

impl Notes {
    pub(crate) fn drop(&mut self, what: &str, item: &str, why: impl Into<String>) {
        self.0.push(Dropped { what: what.to_owned(), item: one_line(item, 120), why: why.into() });
    }
}

pub(crate) fn string<'a>(item: &'a Value, key: &str) -> &'a str {
    item.get(key).and_then(Value::as_str).unwrap_or("").trim()
}

fn number(item: &Value, key: &str) -> Option<f64> {
    let value = item.get(key)?;
    value.as_f64().or_else(|| value.as_str()?.trim().parse().ok()).filter(|v| v.is_finite())
}

pub(crate) fn array<'a>(item: &'a Value, key: &str) -> &'a [Value] {
    item.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// A confidence the model gave, or 0.5 with a note: a 90 is not taken for certainty.
pub(crate) fn confidence(item: &Value, what: &str, name: &str, notes: &mut Notes) -> f64 {
    match number(item, "confidence") {
        Some(v) if (0.0..=1.0).contains(&v) => v,
        _ => {
            notes.drop(what, name, "the confidence isn't between 0 and 1; taken as 0.5");
            0.5
        }
    }
}

// ---------- scene tags and skills ----------

/// The tags on the closed list, each once.
pub fn scene_tags(given: &[Value], notes: &mut Notes) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tag in given {
        let text = tag.as_str().unwrap_or("").trim().to_lowercase();
        if !is_scene_tag(&text) {
            notes.drop("scene_tag", &tag.to_string(), "not a scene tag");
        } else if !out.contains(&text) {
            out.push(text);
        }
    }
    out
}

/// A skill by its id, or by `id@version`.
pub fn find_skill<'a>(skills: &'a [SkillInfo], given: &str) -> Option<&'a SkillInfo> {
    let id = given.split('@').next().unwrap_or("").trim();
    skills.iter().find(|s| s.id == id)
}

/// The ids of listed skills, each once.
pub fn skill_ids(given: &[Value], catalogue: &[SkillInfo], notes: &mut Notes) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in given {
        match id.as_str().and_then(|id| find_skill(catalogue, id)) {
            None => notes.drop("skill", &id.to_string(), "no such skill"),
            Some(skill) if !out.contains(&skill.id) => out.push(skill.id.clone()),
            Some(_) => {}
        }
    }
    out
}

/// A reference file a round asks to read in the next one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reference {
    pub skill: String,
    pub name: String,
}

/// The files loaded skills declare, each once.
pub fn references(given: &[Value], loaded: &[SkillInfo], notes: &mut Notes) -> Vec<Reference> {
    let mut out: Vec<Reference> = Vec::new();
    for item in given {
        let name = string(item, "name");
        let wanted = name.strip_prefix("references/").unwrap_or(name);
        let Some(skill) = find_skill(loaded, string(item, "skill")) else {
            notes.drop("reference", &item.to_string(), "not a loaded skill");
            continue;
        };
        let declared =
            skill.references.iter().find(|r| r.strip_prefix("references/").unwrap_or(r.as_str()) == wanted);
        let Some(declared) = declared else {
            notes.drop("reference", &item.to_string(), "the skill has no such file");
            continue;
        };
        let reference = Reference { skill: skill.id.clone(), name: declared.clone() };
        if !out.contains(&reference) {
            out.push(reference);
        }
    }
    out
}

// ---------- constraints ----------

/// The codes models write that ISO doesn't use for the country they mean.
pub(crate) fn iso(code: &str) -> String {
    match code.trim().to_uppercase().as_str() {
        "UK" => "GB".to_owned(),
        "EL" => "GR".to_owned(),
        other => other.to_owned(),
    }
}

/// One constraint of the vocabulary (13 §5.4), or why it isn't one. The value comes as JSON in a
/// string; a bare word or a list without brackets is understood too.
pub fn constraint(item: &Value) -> Result<Constraint, String> {
    let kind = string(item, "kind").to_lowercase();
    if !CONSTRAINT_KINDS.contains(&kind.as_str()) {
        return Err("not a constraint kind".to_owned());
    }
    let mut value = match item.get("value") {
        Some(Value::String(text)) => {
            serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.trim().to_owned()))
        }
        Some(other) => other.clone(),
        None => return Err("no value".to_owned()),
    };
    match kind.as_str() {
        "country_in" | "country_not_in" => {
            let codes: Vec<String> = match &value {
                Value::String(text) => {
                    text.split([',', ' ', ';']).filter(|c| !c.is_empty()).map(iso).collect()
                }
                Value::Array(items) => items.iter().map(|c| iso(c.as_str().unwrap_or(""))).collect(),
                _ => Vec::new(),
            };
            // Leaving one out would narrow the set to something the model didn't say.
            if let Some(bad) = codes.iter().find(|c| !is_iso_alpha2(c)) {
                return Err(format!("{:?} is not an ISO 3166-1 alpha-2 code", one_line(bad, 20)));
            }
            value = json!(codes);
        }
        "driving_side" => value = json!(value.as_str().unwrap_or("").to_lowercase()),
        _ => {}
    }
    serde_json::from_value(json!({"kind": kind, "value": value})).map_err(|e| one_line(&e.to_string(), 200))
}

// ---------- clues ----------

/// A clue that a place names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    pub id: String,
    pub summary: String,
    /// Whoever read the clue said that many other places show the same.
    pub common: bool,
}

/// Where a clue's `value` keeps how many other places show the same: [`ELSEWHERE`].
const ELSEWHERE_KEY: &str = "elsewhere";
/// What a clue may say about other places, the last one being too common to single any out.
pub(crate) const ELSEWHERE: [&str; 3] = ["nowhere", "few", MANY];
const MANY: &str = "many";
/// From this radius on, a candidate is as wide as what a common clue says, which may then support it.
const WIDE_M: f64 = 50_000.0;

/// Whether a clue with this `value` was called common.
pub(crate) fn common(value: &Map<String, Value>) -> bool {
    value.get(ELSEWHERE_KEY).and_then(Value::as_str) == Some(MANY)
}

/// The new clues of a round, and what the model called them.
#[derive(Debug, Default)]
pub struct Clues {
    pub add: Vec<ClueIn>,
    /// The model's name for each clue in `add`.
    pub names: Vec<String>,
    /// Names of clues the investigation already has.
    pub known: BTreeMap<String, Named>,
}

impl Clues {
    /// The model's names, once the clues in `add` have their `ids`.
    pub fn named(&self, ids: &[String]) -> BTreeMap<String, Named> {
        let new = self.names.iter().zip(ids).zip(&self.add);
        let new = new.map(|((name, id), clue)| {
            (
                name.clone(),
                Named { id: id.clone(), summary: clue.summary.clone(), common: common(&clue.value) },
            )
        });
        self.known.clone().into_iter().chain(new).collect()
    }
}

fn same_text(a: &str, b: &str) -> bool {
    let key = |s: &str| {
        s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<String>()
    };
    key(a) == key(b)
}

/// Reads the round's clues. `loaded` are the skills whose text the model was shown.
pub fn clues(
    given: &[Value],
    refs: &Refs<'_>,
    pictures: &[Picture],
    loaded: &[SkillInfo],
    max: usize,
    notes: &mut Notes,
) -> Clues {
    let mut out = Clues::default();
    for item in given {
        let name = string(item, "ref").to_lowercase();
        let summary = clip(string(item, "summary"), 500);
        let shown = if summary.is_empty() { item.to_string() } else { summary.clone() };
        let type_text = string(item, "type").to_lowercase();
        let Ok(clue_type) = type_text.parse::<ClueType>() else {
            notes.drop("clue", &shown, format!("{:?} is not a clue type", one_line(&type_text, 40)));
            continue;
        };
        if summary.is_empty() {
            notes.drop("clue", &shown, "no summary");
            continue;
        }
        let same = |t: &str, s: &str| t == clue_type.as_str() && same_text(s, &summary);
        if let Some(old) = refs.state.clues.iter().find(|c| same(&c.clue_type, &c.summary)) {
            if old.status == "rejected" {
                notes.drop("clue", &shown, "the operator rejected this clue");
            } else {
                notes.drop("clue", &shown, "already listed");
                out.known.insert(
                    name,
                    Named { id: old.id.clone(), summary: old.summary.clone(), common: common(&old.value) },
                );
            }
            continue;
        }
        if out.add.iter().any(|c| same(c.clue_type.as_str(), &c.summary)) {
            notes.drop("clue", &shown, "twice in one answer");
            continue;
        }
        if out.add.len() >= max {
            notes.drop("clue", &shown, format!("more than {max} clues in one round"));
            continue;
        }

        let mut clue = ClueIn::new(clue_type);
        clue.confidence = confidence(item, "clue", &shown, notes);
        for pair in array(item, "reading").iter().take(20) {
            let (key, value) = (string(pair, "key"), string(pair, "value"));
            if !key.is_empty() && !value.is_empty() {
                clue.value.insert(clip(key, 60), json!(clip(value, 1000)));
            }
        }
        let elsewhere = string(item, ELSEWHERE_KEY).to_lowercase();
        if ELSEWHERE.contains(&elsewhere.as_str()) {
            clue.value.insert(ELSEWHERE_KEY.to_owned(), json!(elsewhere));
        }
        for given in array(item, "constraints") {
            match constraint(given) {
                Ok(_) if clue.constraints.len() >= 20 => {
                    notes.drop("constraint", &given.to_string(), "more than 20 constraints on one clue");
                }
                Ok(c) if !clue.constraints.contains(&c) => clue.constraints.push(c),
                Ok(_) => {}
                Err(why) => notes.drop("constraint", &given.to_string(), why),
            }
        }
        let skill = string(item, "skill");
        if !skill.is_empty() {
            match find_skill(loaded, skill) {
                Some(info) => clue.skill = Some(info.reference.clone()),
                None => notes.drop("skill", skill, format!("not a loaded skill; clue kept: {shown}")),
            }
        }
        place_on_picture(item, pictures, &mut clue, &shown, notes);
        clue.summary = summary;
        out.add.push(clue);
        out.names.push(name);
    }
    out
}

/// Sets the clue's box (on the subject, or on the frame of a video) and the picture it was read from.
fn place_on_picture(item: &Value, pictures: &[Picture], clue: &mut ClueIn, shown: &str, notes: &mut Notes) {
    let (given, label) = (array(item, "box"), string(item, "picture"));
    if label.is_empty() {
        if !given.is_empty() {
            notes.drop("box", shown, "no picture named; clue kept without a box");
        }
        return;
    }
    let Some(picture) = pictures.iter().find(|p| p.label.eq_ignore_ascii_case(label)) else {
        notes.drop("box", shown, format!("no picture {:?} was shown; clue kept", one_line(label, 40)));
        return;
    };
    if let Some(frame) = &picture.frame {
        clue.frame_sha256 = Some(frame.sha256.clone());
        clue.value.insert(video::AT.to_owned(), json!(frame.at_s));
    }
    if picture.label != SUBJECT && clue.frame_sha256.as_ref() != Some(&picture.sha256) {
        clue.evidence_sha256 = Some(picture.sha256.clone());
    }
    if given.is_empty() {
        return;
    }
    let numbers: Vec<f64> = given.iter().filter_map(Value::as_f64).collect();
    match picture.fractions(&numbers).filter(|_| numbers.len() == given.len()) {
        None => notes.drop("box", shown, "not a box in the picture; clue kept without it"),
        Some(b) => {
            let full = pictures.iter().find(|p| p.label == SUBJECT).map(|p| p.full);
            clue.bbox = picture.on_subject(b, full);
        }
    }
}

// ---------- candidates ----------

/// The distance between two points, in metres, on a sphere.
pub fn distance_m(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (lat1, lat2) = (a.0.to_radians(), b.0.to_radians());
    let (dlat, dlon) = ((b.0 - a.0).to_radians(), (b.1 - a.1).to_radians());
    let h = (dlat / 2.0).sin().powi(2) + lat1.cos() * lat2.cos() * (dlon / 2.0).sin().powi(2);
    2.0 * 6_371_008.8 * h.sqrt().min(1.0).asin()
}

/// Point and radius of a listed candidate; `None` for an area.
fn spot(c: &heimdall_geoint_types::CandidateView) -> Option<((f64, f64), f64)> {
    let at = c.geom.get("coordinates")?.as_array()?;
    Some(((at.get(1)?.as_f64()?, at.first()?.as_f64()?), c.radius_m?))
}

/// The same place at much the same precision.
fn same_place(a: ((f64, f64), f64), b: ((f64, f64), f64)) -> bool {
    let (small, large) = (a.1.min(b.1), a.1.max(b.1));
    large <= 2.0 * small && distance_m(a.0, b.0) <= (0.1 * small).max(50.0)
}

/// The reasoning, with the clues that fit the place and many others.
fn with_fits(reasoning: &str, fits: &[Named]) -> String {
    let said: Vec<String> =
        fits.iter().filter(|c| !c.summary.is_empty()).map(|c| one_line(&c.summary, 200)).collect();
    if said.is_empty() {
        return clip(reasoning, 4000);
    }
    let also = clip(&format!("Also fits, as many other places would: {}.", said.join("; ")), 1000);
    clip(format!("{}\n{also}", clip(reasoning, 2990)).trim(), 4000)
}

/// Reads candidate places. `clue` finds the clue a name stands for; `cap` is the most a candidate's
/// confidence may be.
///
/// The solver counts every clue in `supports`, so a few general ones would lift a guess at one spot over
/// a well-founded region. Clues the model says many places fit (`fits`) are therefore kept out of it, and
/// are only named in the reasoning. The same goes for a clue that was called common when it was read
/// ([`common`]), wherever the model puts it now, unless the candidate is as wide as such a clue.
pub fn places(
    given: &[Value],
    refs: &Refs<'_>,
    clue: &dyn Fn(&str) -> Option<Named>,
    cap: f64,
    max: usize,
    notes: &mut Notes,
) -> Vec<CandidateIn> {
    let mut out: Vec<CandidateIn> = Vec::new();
    let mut spots: Vec<((f64, f64), f64)> = Vec::new();
    for item in given {
        let label = clip(string(item, "label"), 300);
        let shown = if label.is_empty() { item.to_string() } else { label.clone() };
        let (Some(lat), Some(lon)) = (number(item, "lat"), number(item, "lon")) else {
            notes.drop("place", &shown, "no coordinates");
            continue;
        };
        let Ok(position) = Position::new(lon, lat) else {
            notes.drop("place", &shown, format!("{lat}, {lon} is not on the globe"));
            continue;
        };
        let radius = number(item, "radius_m").unwrap_or(0.0);
        if radius <= 0.0 || radius > 5_000_000.0 {
            notes.drop("place", &shown, "no usable radius_m");
            continue;
        }
        let mut names = |key: &str| -> Vec<Named> {
            let mut found: Vec<Named> = Vec::new();
            for name in array(item, key) {
                match name.as_str().and_then(clue) {
                    Some(c) if !found.contains(&c) && found.len() < 100 => found.push(c),
                    Some(_) => {}
                    None => notes.drop(
                        "clue_ref",
                        &name.to_string(),
                        format!("no such clue, in {key} of {shown}"),
                    ),
                }
            }
            found
        };
        let (supports, mut fits, contradicts) = (names("supports"), names("fits"), names("contradicts"));
        if radius < WIDE_M {
            for c in supports.iter().filter(|c| c.common) {
                if !fits.contains(c) {
                    notes.drop(
                        "support",
                        &shown,
                        format!("many places show this: {}", one_line(&c.summary, 120)),
                    );
                    fits.push(c.clone());
                }
            }
        }
        let ids = |given: &[Named], but: &[&[Named]]| -> Vec<String> {
            let left = given.iter().filter(|c| !but.iter().any(|b| b.contains(c)));
            left.map(|c| c.id.clone()).collect()
        };
        let contradicts = ids(&contradicts, &[&supports]);
        let supports = ids(&supports, &[&fits]);

        let here = ((lat, lon), radius);
        let twin =
            refs.state.candidates.iter().find(|c| spot(c).is_some_and(|there| same_place(here, there)));
        if let Some(old) = twin {
            if old.status == "rejected" {
                notes.drop("place", &shown, "the operator rejected this place");
                continue;
            }
            let known: BTreeSet<&String> = old.supports.iter().collect();
            if supports.iter().all(|id| known.contains(id)) {
                notes.drop("place", &shown, "already listed");
                continue;
            }
        }
        if spots.iter().any(|there| same_place(here, *there)) {
            notes.drop("place", &shown, "twice in one answer");
            continue;
        }
        if out.len() >= max {
            notes.drop("place", &shown, format!("more than {max} places in one round"));
            continue;
        }
        spots.push(here);
        out.push(CandidateIn {
            geom: Geometry::Point { coordinates: position },
            radius_m: Some(radius),
            confidence: confidence(item, "place", &shown, notes).min(cap),
            label,
            supports,
            contradicts,
            reasoning: with_fits(string(item, "reasoning"), &fits),
        });
    }
    out
}

// ---------- tool calls ----------

/// What tool calls are checked against.
pub struct Tools<'a> {
    pub toolbox: &'a ToolBox,
    pub labels: &'a BTreeMap<String, String>,
    pub pictures: &'a [Picture],
    /// Every result the trail still has.
    pub results: &'a [ToolResult],
    pub max: usize,
    /// How often one recording may be written down, the opening round's run included.
    pub transcripts: usize,
    /// Set when the subject is a video: its hash, which no tool for pictures takes.
    pub video: Option<&'a str>,
}

/// Writes hashes for labels wherever a hash is wanted, at any depth.
fn resolve_labels(value: &mut Value, key: &str, labels: &BTreeMap<String, String>) -> Result<(), String> {
    match value {
        Value::Object(map) => map.iter_mut().try_for_each(|(k, v)| resolve_labels(v, k, labels)),
        Value::Array(items) => items.iter_mut().try_for_each(|v| resolve_labels(v, key, labels)),
        Value::String(text) if key.ends_with("sha256") => {
            let known = labels.iter().find(|(label, sha)| label.eq_ignore_ascii_case(text) || *sha == text);
            let Some((_, sha)) = known else {
                return Err(format!("no picture or file {:?} in this investigation", one_line(text, 80)));
            };
            sha.clone_into(text);
            Ok(())
        }
        _ => Ok(()),
    }
}

/// `media_crop` counts in the evidence item's pixels, the model in those of the copy it saw.
fn scale_crop(input: &mut Map<String, Value>, pictures: &[Picture]) -> Result<(), String> {
    let sha = input.get("image_sha256").and_then(Value::as_str).unwrap_or("");
    let Some(picture) = pictures.iter().find(|p| p.sha256 == sha) else {
        return Err("the picture to crop wasn't shown this round".to_owned());
    };
    let n = |key: &str| input.get(key).and_then(Value::as_f64);
    let (Some(x), Some(y), Some(w), Some(h)) = (n("x"), n("y"), n("width"), n("height")) else {
        return Err("x, y, width and height are needed".to_owned());
    };
    let Some([x, y, w, h]) = picture.crop_box(x, y, w, h) else {
        return Err("the crop is outside the picture".to_owned());
    };
    for (key, value) in [("x", x), ("y", y), ("width", w), ("height", h)] {
        input.insert(key.to_owned(), json!(value));
    }
    Ok(())
}

/// The calls the round may ask for. The runtime checks each again (13 §4.2); what is dropped here
/// is what it would refuse for certain, or what the investigation already has the answer to.
pub fn tool_calls(given: &[Value], t: &Tools<'_>, notes: &mut Notes) -> Vec<ToolRequest> {
    let left = usize::try_from(t.toolbox.tool_calls_left).unwrap_or(0);
    let mut out: Vec<ToolRequest> = Vec::new();
    for item in given {
        let tool = string(item, "tool");
        let shown = format!("{tool} {}", string(item, "input"));
        if !t.toolbox.tools.iter().any(|offer| offer.tool == tool) {
            notes.drop("tool_call", &shown, "not a tool on offer");
            continue;
        }
        if t.toolbox.rounds_left <= 0 {
            notes.drop("tool_call", &shown, "no round left to read the result");
            continue;
        }
        let input = match item.get("input") {
            Some(Value::String(text)) => serde_json::from_str(text).unwrap_or(Value::Null),
            Some(other) => other.clone(),
            None => Value::Null,
        };
        let Value::Object(input) = input else {
            notes.drop("tool_call", &shown, "the input is not a JSON object");
            continue;
        };
        let mut input = Value::Object(input);
        if let Err(why) = resolve_labels(&mut input, "", t.labels) {
            notes.drop("tool_call", &shown, why);
            continue;
        }
        let Value::Object(mut input) = input else { continue };
        if t.video.is_some() && input.get("image_sha256").and_then(Value::as_str) == t.video {
            notes.drop("tool_call", &shown, "the subject is a video; open a frame of it and use that");
            continue;
        }
        if tool == "media_crop"
            && let Err(why) = scale_crop(&mut input, t.pictures)
        {
            notes.drop("tool_call", &shown, why);
            continue;
        }
        let before = t
            .results
            .iter()
            .find(|r| r.tool == tool && r.input == input && r.status == ToolStatus::Succeeded);
        if let Some(before) = before {
            notes.drop("tool_call", &shown, format!("already run as call {}", before.call_id));
            continue;
        }
        if out.iter().any(|c| c.tool == tool && c.input == input) {
            notes.drop("tool_call", &shown, "twice in one answer");
            continue;
        }
        if tool == video::TRANSCRIBE {
            // Another language or a translation is a new input, but the same sound.
            let media = input.get("media_sha256").and_then(Value::as_str).unwrap_or("");
            let asked = out.iter().filter(|c| c.tool == tool && video::is_of(&c.input, media)).count();
            if video::transcripts(t.results, media) + asked >= t.transcripts {
                let why = format!("this recording may be written down {} times at most", t.transcripts);
                notes.drop("tool_call", &shown, why);
                continue;
            }
        }
        if out.len() >= t.max.min(left) {
            let why =
                if left < t.max { "the tool-call budget is used up" } else { "too many calls in one round" };
            notes.drop("tool_call", &shown, why);
            continue;
        }
        out.push(ToolRequest { tool: tool.to_owned(), input, reason: clip(string(item, "reason"), 1000) });
    }
    out
}
