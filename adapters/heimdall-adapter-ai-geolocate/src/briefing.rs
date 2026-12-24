//! What a round tells the model: the investigation, the tool results, the tools and the skills, as
//! text. Clues and candidates get short names (`C1`, `K1`, in the order they were added, so a name
//! keeps its meaning from round to round), evidence its picture label.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use heimdall_adapter_sdk::context::SkillInfo;
use heimdall_geoint_types::{
    CandidateView, ClueView, GeointState, StepView, ToolApproval, ToolBox, ToolResult, ToolStatus,
};
use serde_json::{Map, Value};

use crate::check::{Named, common};
use crate::pages;
use crate::pictures::{self, Picture};
use crate::text::{clip, defuse, one_line};
use crate::video::{TranscriptLimits, Video};

/// An investigation with short names for its clues and candidates.
#[derive(Debug, Clone, Copy)]
pub struct Refs<'a> {
    pub state: &'a GeointState,
}

impl Refs<'_> {
    /// The listed clue `C<n>`. A clue the operator rejected supports nothing.
    pub fn clue(&self, name: &str) -> Option<Named> {
        let n: usize = name.trim().trim_matches(['[', ']']).strip_prefix(['C', 'c'])?.parse().ok()?;
        let clue = self.state.clues.get(n.checked_sub(1)?)?;
        (clue.status != "rejected").then(|| Named {
            id: clue.id.clone(),
            summary: clue.summary.clone(),
            common: common(&clue.value),
        })
    }

    /// `text` with ids written as short names.
    pub(crate) fn named(&self, text: &str) -> String {
        let clues = self.state.clues.iter().enumerate().map(|(i, c)| (&c.id, format!("C{}", i + 1)));
        let places = self.state.candidates.iter().enumerate().map(|(i, c)| (&c.id, format!("K{}", i + 1)));
        clues.chain(places).filter(|(id, _)| !id.is_empty()).fold(text.to_owned(), |out, (id, name)| {
            if out.contains(id.as_str()) { out.replace(id.as_str(), &name) } else { out }
        })
    }
}

/// Coordinates as the prompt shows them: about a metre.
fn coordinate(v: f64) -> String {
    format!("{v:.5}").trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn clue_line(n: usize, c: &ClueView) -> String {
    let mut line =
        format!("C{n} [{}, {}] {} {:.2}: {}", c.status, c.origin, c.clue_type, c.confidence, c.summary);
    if !c.value.is_empty() {
        let _ = write!(line, " | reading {}", clip(&Value::Object(c.value.clone()).to_string(), 600));
    }
    if !c.constraints.is_empty() {
        let list: Vec<String> = c
            .constraints
            .iter()
            .map(|k| {
                let value = k.get("value").map(Value::to_string).unwrap_or_default();
                format!("{} {}", k.get("kind").and_then(Value::as_str).unwrap_or("?"), clip(&value, 400))
            })
            .collect();
        let _ = write!(line, " | implies {}", list.join("; "));
    }
    if let Some(skill) = &c.skill {
        let _ = write!(line, " | read with {skill}");
    }
    one_line(&line, 2000)
}

fn place_line(n: usize, c: &CandidateView) -> String {
    let mut line = format!("K{n} [{}, {}] {}", c.status, c.origin, c.label);
    match c.geom.get("coordinates").and_then(Value::as_array) {
        Some(at) if c.geom.get("type").and_then(Value::as_str) == Some("Point") => {
            let n = |i: usize| at.get(i).and_then(Value::as_f64).map(coordinate).unwrap_or_default();
            let _ = write!(line, " | lat {}, lon {}", n(1), n(0));
        }
        _ => line.push_str(" | an area"),
    }
    if let Some(r) = c.radius_m {
        let _ = write!(line, " | within {r:.0} m");
    }
    if let (Some(rank), Some(score)) = (c.rank, c.score) {
        let _ = write!(line, " | rank {rank}, score {score:.2}");
    }
    let _ = write!(line, " | confidence {:.2}", c.confidence);
    if let Some(page) = c.ai_meta.as_ref().and_then(|m| m.get("lead")).and_then(Value::as_str) {
        let _ = write!(line, " | a lead from {}", clip(page, 300));
    }
    if !c.supports.is_empty() {
        let _ = write!(line, " | supported by {}", c.supports.join(", "));
    }
    if !c.contradicts.is_empty() {
        let _ = write!(line, " | contradicted by {}", c.contradicts.join(", "));
    }
    if let Some(by) = &c.eliminated_by {
        let _ = write!(line, " | ruled out by {by}");
    }
    one_line(&line, 1200)
}

fn solver_lines(state: &GeointState) -> Vec<String> {
    let Some(s) = &state.solver else { return Vec::new() };
    let mut out = vec!["Constraint solver:".to_owned(), format!("- {}", one_line(&s.text, 600))];
    if s.space.empty {
        out.push("- the accepted constraints leave nowhere: one of them is wrong".to_owned());
    } else if s.space.constrained {
        if let Some(countries) = s.space.countries.as_ref().filter(|c| c.len() <= 60) {
            out.push(format!("- countries still possible: {}", countries.join(", ")));
        } else if let Some(n) = s.space.country_count {
            out.push(format!("- {n} countries still possible"));
        }
        if let Some(b) = s.space.bbox.as_ref().filter(|b| b.len() == 4) {
            let b: Vec<String> = b.iter().map(|v| coordinate(*v)).collect();
            out.push(format!(
                "- the space left lies within west {}, south {}, east {}, north {}",
                b[0], b[1], b[2], b[3]
            ));
        }
    }
    for c in s.conflicts.iter().take(20) {
        out.push(format!("- conflict: {} and {} can't both hold", c.a, c.b));
    }
    for c in s.constraints.iter().filter(|c| c.role.as_str() == "unresolved").take(20) {
        out.push(format!("- {} ({}) has no effect yet: {}", c.reference, c.kind, one_line(&c.note, 200)));
    }
    out
}

/// The investigator's notes, newest last.
fn notes(steps: &[StepView]) -> Vec<String> {
    let text = |s: &StepView| {
        (s.kind == "operator" && s.payload.get("action").and_then(Value::as_str) == Some("feedback"))
            .then(|| s.payload.get("text").and_then(Value::as_str).map(|t| one_line(t, 4000)))
            .flatten()
    };
    steps.iter().filter_map(text).map(|t| format!("- {t}")).collect()
}

/// What earlier rounds wrote about themselves.
fn history(steps: &[StepView]) -> Vec<String> {
    let mut out = Vec::new();
    for s in steps.iter().filter(|s| matches!(s.kind.as_str(), "triage" | "round")) {
        if let Some(text) = s.payload.get("reasoning").and_then(Value::as_str) {
            let round = s.payload.get("round").and_then(Value::as_i64).unwrap_or(0);
            out.push(format!("- round {round}: {}", one_line(text, 1200)));
        }
    }
    out
}

fn section(out: &mut String, title: &str, lines: &[String]) {
    if !lines.is_empty() {
        let _ = write!(out, "\n{title}\n{}\n", lines.join("\n"));
    }
}

/// The candidates and what the solver makes of them, for a session that has just changed something.
pub fn shortlist(refs: &Refs<'_>) -> String {
    let mut out = String::new();
    let places = refs.state.candidates.iter().enumerate().map(|(i, c)| place_line(i + 1, c));
    section(&mut out, "Candidate places:", &places.collect::<Vec<_>>());
    section(&mut out, "", &solver_lines(refs.state));
    defuse(refs.named(out.trim()).as_str())
}

/// What the `<investigation>` block says about the subject.
#[derive(Debug, Clone, Copy)]
pub enum About<'a> {
    Nothing,
    Picture(&'a Picture),
    /// The video, the pictures shown of it, and the limits on its transcript.
    Video(&'a Video, &'a [Picture], TranscriptLimits),
}

/// The `<investigation>` block. `toolbox` is what a round has left; a session counts otherwise.
pub fn investigation(refs: &Refs<'_>, toolbox: Option<&ToolBox>, about: About<'_>) -> String {
    let state = refs.state;
    let mut out = String::new();
    if !state.investigation.title.trim().is_empty() {
        let _ = writeln!(out, "Title: {}", one_line(&state.investigation.title, 300));
    }
    match about {
        About::Nothing => {}
        About::Picture(p) => {
            let _ = writeln!(out, "Picture {:?}: {} x {} pixels as shown.", p.label, p.shown.0, p.shown.1);
        }
        About::Video(video, shown, limits) => {
            let _ = writeln!(out, "{}", video.about(shown, limits));
        }
    }
    if let Some(toolbox) = toolbox {
        let _ = writeln!(
            out,
            "Left after this round: {} rounds, {} tool calls.",
            toolbox.rounds_left.max(0),
            toolbox.tool_calls_left.max(0)
        );
    }
    section(&mut out, "Operator notes (from the investigator):", &notes(&state.steps));
    let clues: Vec<String> = state.clues.iter().enumerate().map(|(i, c)| clue_line(i + 1, c)).collect();
    section(&mut out, "Clues:", &clues);
    let places: Vec<String> =
        state.candidates.iter().enumerate().map(|(i, c)| place_line(i + 1, c)).collect();
    section(&mut out, "Candidate places:", &places);
    section(&mut out, "", &solver_lines(state));
    section(&mut out, "Earlier rounds:", &history(&state.steps));
    defuse(refs.named(out.trim_end()).as_str())
}

// ---------- tool results ----------

/// `text` with the hashes of known evidence written as labels.
fn labelled(text: &str, labels: &BTreeMap<String, String>) -> String {
    labels.iter().fold(text.to_owned(), |out, (label, sha)| {
        if out.contains(sha.as_str()) { out.replace(sha.as_str(), label) } else { out }
    })
}

fn result_text(r: &ToolResult, subject: &str, shown: &[Picture], max: usize) -> String {
    let mut out = format!(
        "Call {} {} {}: {}",
        r.call_id,
        r.tool,
        clip(&Value::Object(r.input.clone()).to_string(), 800),
        r.status
    );
    if let Some(class) = &r.error_class {
        let _ = write!(out, " ({class})");
    }
    for (name, text) in [("Asked because", &r.reason), ("Detail", &r.detail), ("Summary", &r.summary)] {
        if !text.is_empty() {
            let _ = write!(out, "\n{name}: {}", one_line(text, 1000));
        }
    }
    for e in &r.evidence {
        let label = pictures::label(&e.sha256, subject);
        if let Some(p) = shown.iter().find(|p| p.label == label) {
            let _ = write!(out, "\nPicture {label:?}: {} x {} pixels as shown.", p.shown.0, p.shown.1);
        }
    }
    let mut left = max;
    let web = pages::searches_web(&r.tool);
    for (i, result) in r.results.iter().enumerate() {
        if web && result.contains_key("payload") {
            continue; // in the list of pages
        }
        let body = result.get("payload").map(Value::to_string);
        let body = body.or_else(|| result.get("text").and_then(Value::as_str).map(str::to_owned));
        let Some(body) = body else { continue };
        if left < 100 {
            let _ = write!(out, "\n({} more results not shown)", r.results.len() - i);
            break;
        }
        let body = clip(&body, left);
        left = left.saturating_sub(body.chars().count());
        let _ = write!(out, "\n- {body}");
    }
    let listed = i64::try_from(r.results.len()).unwrap_or(i64::MAX);
    if r.results_total > listed {
        let _ = write!(out, "\n({} results in all; the first {listed} are kept)", r.results_total);
    }
    out
}

/// The `<tool_results>` block: `fresh` in full, the older ones as one line each. `web` is the list of
/// pages the fresh web searches found ([`pages::listing`]).
pub fn results(
    fresh: &[ToolResult],
    older: &[ToolResult],
    subject: &str,
    shown: &[Picture],
    labels: &BTreeMap<String, String>,
    web: Option<String>,
) -> String {
    let mut parts = Vec::new();
    if !fresh.is_empty() {
        parts.push("New since the last round:".to_owned());
        // Each call gets a fair share, and at least enough to say something.
        let each = (60_000 / fresh.len()).max(3_000);
        parts.extend(fresh.iter().map(|r| result_text(r, subject, shown, each)));
    }
    parts.extend(web);
    if !older.is_empty() {
        let line = |r: &ToolResult| {
            let input = clip(&Value::Object(r.input.clone()).to_string(), 300);
            let said = if r.summary.is_empty() { &r.detail } else { &r.summary };
            let status = if r.status == ToolStatus::Succeeded { "" } else { r.status.as_str() };
            one_line(
                &format!("- call {} {} {input}: {status} {}", r.call_id, r.tool, one_line(said, 300)),
                700,
            )
        };
        let lines: Vec<String> = older.iter().map(line).collect();
        parts.push(format!("Earlier calls:\n{}", lines.join("\n")));
    }
    if parts.is_empty() {
        return "(none)".to_owned();
    }
    defuse(&labelled(&parts.join("\n\n"), labels))
}

// ---------- tools ----------

/// What a tool is good for, beyond its title and input schema.
fn hint(tool: &str) -> &'static str {
    match tool {
        "geo_match" => "Compares two pictures by their local features.",
        "geo_nominatim" => "Finds a named place's coordinates, or the address at a point.",
        "geo_overpass" => {
            "Finds OpenStreetMap features in a box or polygon of at most 2,500 km\u{b2}. The solver uses the \
             hits: a candidate inside the searched area with no hit near it is ruled out."
        }
        "geo_overture" => {
            "Finds features near others over a whole country or a large area, such as rail bridges over 100 m \
             that cross a river. Knows roads, railways, water, land use, buildings and common places, not every \
             OpenStreetMap tag. The solver uses the hits as it uses those of geo_overpass."
        }
        "geo_satellite_history" => {
            "Satellite pictures of one place at several dates, 10 m a pixel: shows when large buildings, \
             fields, quarries or shorelines changed, not cars or houses."
        }
        "geo_streetlevel" => "Fetches street-level photos near a point.",
        "geo_streetview" => "Looks around at a point in a street view viewer and returns screenshots.",
        "geo_suncalc" => "Sun position for a place and time, or the times or latitudes a shadow fits.",
        "geo_terrain" => "Draws the skyline seen from a point and can score it against a traced one.",
        "geo_tiles" => "Returns the map or satellite picture around a point.",
        "media_crop" => "Cuts out a part of a picture so you see it larger.",
        "media_metadata" => "Reads a file's metadata: camera, times, stored position.",
        "media_ocr" => "Reads the text in a picture; best on a crop.",
        "media_watch" => {
            "Shows a stretch of a video, start_s to end_s, as one sheet of frames with their times. With frames \
             1 it saves the frame at start_s at full size, to read, crop or search with. With sound true it \
             also draws the sound as a picture; leave it false unless you need that. With clip true, sound \
             false and frames 0 it saves the stretch's sound: you hear it in the next round if you were given \
             a recording in this one."
        }
        "media_transcribe" => "Writes down the speech in a recording and names its language.",
        "web_search" => {
            "Searches the web for words. With read, it also opens the first results and returns their text."
        }
        t if t.starts_with("revimg_") => {
            "Searches the web for pages with this picture or one like it; also takes a crop."
        }
        _ => "",
    }
}

/// A schema without its display titles, to save room.
fn bare(schema: &Value, names: bool) -> Value {
    match schema {
        Value::Object(map) => {
            let keep = map.iter().filter(|(k, v)| names || k.as_str() != "title" || !v.is_string());
            // Under `properties` the keys are the tool's own names, and one may be `title`.
            let pairs = keep
                .map(|(k, v)| (k.clone(), bare(v, !names && matches!(k.as_str(), "properties" | "$defs"))));
            Value::Object(pairs.collect::<Map<_, _>>())
        }
        Value::Array(items) => Value::Array(items.iter().map(|v| bare(v, false)).collect()),
        other => other.clone(),
    }
}

/// How many calls a round may ask for: `max` a round, and what is left of the budget.
fn calls_allowed(toolbox: &ToolBox, max: usize) -> usize {
    max.min(usize::try_from(toolbox.tool_calls_left).unwrap_or(0))
}

/// The `<tools>` block: only what the runtime offers (13 §6) and how many calls the round may ask for
/// ([`crate::check::tool_calls`] drops the rest), and nothing when no call could run or no round is left
/// to read a result.
pub fn tools(toolbox: &ToolBox, max: usize) -> String {
    let allowed = calls_allowed(toolbox, max);
    if toolbox.tools.is_empty() || allowed == 0 || toolbox.rounds_left <= 0 {
        return "(none)".to_owned();
    }
    let line = |t: &heimdall_geoint_types::ToolOffer| {
        let approval = if t.approval == ToolApproval::Needed { " [needs approval]" } else { "" };
        let schema = bare(&Value::Object(t.input_schema.clone()), false);
        format!(
            "- {}{approval}: {}. {}\n  input schema: {schema}",
            t.tool,
            one_line(&t.title, 200),
            hint(&t.tool)
        )
    };
    let list = toolbox.tools.iter().map(line).collect::<Vec<_>>().join("\n");
    let calls = if allowed == 1 { "call" } else { "calls" };
    defuse(&format!(
        "This round may ask for at most {allowed} {calls}, the one that decides most first. More are dropped.\n{list}"
    ))
}

/// Catalogue lines, as the registry writes them.
pub fn catalogue(skills: &[SkillInfo], without: &[SkillInfo]) -> String {
    let lines: Vec<String> = skills
        .iter()
        .filter(|s| !without.iter().any(|w| w.id == s.id))
        .map(|s| format!("- {}: {}", s.reference, one_line(&s.description, 1024)))
        .collect();
    if lines.is_empty() { "(none)".to_owned() } else { defuse(&lines.join("\n")) }
}
