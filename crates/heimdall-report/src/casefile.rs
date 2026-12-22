//! What the model reads when it drafts a report's narrative (AI-003): the export's own contents as a
//! numbered case file. Facts `F1` and notes `N1` are `case_kit`'s; confirmed locations add `G1`…, one
//! for each thing that can be said about one, down to the steps of its investigation, and the files
//! `S1`…. It is made from [`Contents`] alone, so the model can't cite, or name, what the export
//! leaves out.

use std::collections::{BTreeMap, HashMap, HashSet};

use heimdall_adapter_sdk::case_kit::{self, Briefing, CaseCitation};
use heimdall_adapter_sdk::context::{CaseFindings, FindingEntity, FindingNote, FindingStatement};
use heimdall_adapter_sdk::pystr;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_ftm::PropertyType;
use serde_json::Value;

use crate::gather::{About, Contents, Entity, Location, Shown, Source, StatedValue, read_json};
use crate::html::{origin, stated, verdict_name, when};

/// Values of one entity; the rest is counted.
const MAX_VALUES: usize = 60;
const MAX_NOTE: usize = 2_000;
/// Characters of a line about a location: the operator's reason can be long.
const MAX_LINE: usize = 1_000;
/// Clues, and places ruled out, taken from one trail.
const MAX_TRAIL: usize = 30;

/// The case file, and how much of the export it holds.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CaseFile {
    pub briefing: Briefing,
    pub locations: usize,
    pub files: usize,
}

/// What an investigation's trail says about how its place was found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Trail {
    /// Clues the operator accepted.
    pub clues: Vec<String>,
    /// Other places, and why they are out.
    pub ruled_out: Vec<(String, String)>,
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default().trim()
}

fn list<'a>(value: &'a Value, key: &str) -> impl DoubleEndedIterator<Item = &'a Value> {
    value.get(key).and_then(Value::as_array).into_iter().flatten()
}

impl Trail {
    /// From the bundle's `trail.json`: the investigation as `GET /geoint/investigations/{id}` gave it.
    pub fn read(state: &Value) -> Self {
        let summaries: HashMap<&str, &str> =
            list(state, "clues").map(|clue| (text(clue, "id"), text(clue, "summary"))).collect();
        let clues = list(state, "clues")
            .filter(|clue| text(clue, "status") == "accepted" && !text(clue, "summary").is_empty())
            .map(|clue| text(clue, "summary").to_owned())
            .take(MAX_TRAIL)
            .collect();
        let reason = |id: &str| {
            list(state, "steps")
                .rev()
                .filter_map(|step| step.get("payload"))
                .find(|p| text(p, "action") == "candidate.reject" && text(p, "candidate_id") == id)
                .map_or("", |p| text(p, "reason"))
        };
        let ruled_out = list(state, "candidates")
            .filter_map(|place| {
                let why = match text(place, "status") {
                    "rejected" => match reason(text(place, "id")) {
                        "" => "the operator ruled it out".to_owned(),
                        why => format!("the operator ruled it out: {why}"),
                    },
                    "eliminated" => {
                        // `<clue id>#<position>:<kind>` (docs/13 §4.1).
                        let clue = text(place, "eliminated_by").split('#').next().unwrap_or_default();
                        match summaries.get(clue).filter(|summary| !summary.is_empty()) {
                            Some(summary) => format!("it doesn't fit the clue \"{summary}\""),
                            None => "it doesn't fit a clue".to_owned(),
                        }
                    }
                    _ => return None,
                };
                let label = text(place, "label");
                (!label.is_empty()).then(|| (label.to_owned(), why))
            })
            .take(MAX_TRAIL)
            .collect();
        Self { clues, ruled_out }
    }
}

/// The trails of the export's confirmed locations, by file. One that can't be read is left out: the
/// narrative does without it, and the export itself refuses a damaged file.
pub fn read_trails(store: &FilesystemBlobStore, contents: &Contents) -> BTreeMap<String, Trail> {
    contents
        .locations
        .iter()
        .filter_map(trail_of)
        .filter(|sha256| contents.item(sha256).is_some())
        .filter_map(|sha256| match read_json(store, sha256) {
            Ok(state) => Some((sha256.to_owned(), Trail::read(&state))),
            Err(error) => {
                tracing::warn!(module = "report", sha256, error, "report.trail_not_read");
                None
            }
        })
        .collect()
}

fn trail_of(location: &Location) -> Option<&str> {
    let parts = &location.bundles.first()?.parts;
    parts.iter().find(|(role, _)| role == "trail").map(|(_, sha256)| sha256.as_str())
}

/// One statement stands for a value: one with evidence before one without.
fn best(value: &StatedValue) -> Option<&Source> {
    value.sources.iter().find(|s| s.evidence_sha256.is_some()).or_else(|| value.sources.first())
}

fn finding(entity: &Entity, captions: &HashMap<&str, &str>) -> FindingEntity {
    let mut statements: Vec<FindingStatement> = entity
        .properties
        .iter()
        .flat_map(|property| property.values.iter().map(move |value| (property, value)))
        .filter_map(|(property, value)| {
            let source = best(value)?;
            let (prop_type, text, target) = match &value.shown {
                Shown::Text(text) => ("string", text, None),
                Shown::Entity(id) => (PropertyType::Entity.name(), id, captions.get(id.as_str())),
            };
            Some(FindingStatement {
                id: source.statement_id,
                prop: property.label.clone(),
                prop_type: prop_type.to_owned(),
                value: text.clone(),
                target_caption: target.map(|caption| (*caption).to_owned()),
                origin: source.origin.clone(),
                adapter: source.adapter.clone(),
                evidence_sha256: source.evidence_sha256.clone(),
                quote: source.quote.clone(),
                last_seen: source.first_seen,
            })
        })
        .collect();
    // Links first: they are what connects the case. The rest keeps the report's order.
    statements.sort_by_key(|st| st.prop_type != PropertyType::Entity.name());
    let total = i64::try_from(statements.len()).unwrap_or(i64::MAX);
    statements.truncate(MAX_VALUES);
    FindingEntity {
        id: entity.id.clone(),
        entity_schema: entity.schema.clone(),
        caption: entity.caption.clone(),
        statements,
        statements_total: total,
    }
}

/// The contents as `case_kit` takes them: newest first, since what doesn't fit is cut at the end. The
/// case's description isn't in a report, so it isn't here either.
pub fn findings(contents: &Contents) -> CaseFindings {
    let captions = contents.entities.iter().map(|e| (e.id.as_str(), e.caption.as_str())).collect();
    let newest = |entity: &Entity| {
        let sources = entity.properties.iter().flat_map(|p| &p.values).flat_map(|v| &v.sources);
        sources.map(|s| s.first_seen).max()
    };
    let mut order: Vec<&Entity> = contents.entities.iter().collect();
    order.sort_by_key(|entity| std::cmp::Reverse(newest(entity)));
    let entities: Vec<FindingEntity> = order.into_iter().map(|entity| finding(entity, &captions)).collect();
    let mut notes: Vec<FindingNote> = contents
        .notes
        .iter()
        .filter(|note| !note.text.trim().is_empty())
        .map(|note| FindingNote {
            id: note.id.clone(),
            entity_id: match &note.about {
                About::Entity(id) => Some(id.clone()),
                About::Case | About::Outside => None,
            },
            text: pystr::prefix(note.text.trim(), MAX_NOTE).to_owned(),
            truncated: pystr::len(note.text.trim()) > MAX_NOTE,
            updated_at: note.updated_at,
        })
        .collect();
    notes.sort_by_key(|note| std::cmp::Reverse(note.updated_at));
    CaseFindings {
        case_id: contents.case_id.clone(),
        title: contents.case_title.clone(),
        brief: String::new(),
        entities_total: i64::try_from(entities.len()).unwrap_or(i64::MAX),
        entities,
        notes_total: i64::try_from(notes.len()).unwrap_or(i64::MAX),
        notes,
        pivots: Vec::new(),
    }
}

/// One line, its delimiter defused, at most `limit` characters.
fn clean(value: &str, limit: usize) -> String {
    let one = case_kit::defuse(pystr::strip(&pystr::collapse_space(value)));
    if pystr::len(&one) <= limit { one } else { format!("{}…", pystr::prefix(&one, limit - 1)) }
}

/// Numbered lines under a heading, until the room is used up.
struct Part {
    letter: char,
    lines: Vec<String>,
    left: usize,
    facts: Vec<CaseCitation>,
    full: bool,
}

impl Part {
    fn new(letter: char, heading: &str, room: usize) -> Self {
        let mut part = Self { letter, lines: Vec::new(), left: room, facts: Vec::new(), full: false };
        part.line(heading.to_owned());
        part
    }

    fn line(&mut self, line: String) {
        let size = pystr::len(&line) + 1;
        if self.full || size > self.left {
            self.full = true;
        } else {
            self.left -= size;
            self.lines.push(line);
        }
    }

    /// Adds `what: value` under the next number. `about` holds the rest of its citation.
    fn fact(&mut self, what: &str, value: &str, about: &CaseCitation) {
        let value = clean(value, MAX_LINE);
        if value.is_empty() {
            return;
        }
        let reference = format!("{}{}", self.letter, self.facts.len() + 1);
        self.line(format!("  {reference} {what}: {value}"));
        if !self.full {
            self.facts.push(CaseCitation { reference, text: format!("{what}: {value}"), ..about.clone() });
        }
    }
}

fn no_citation() -> CaseCitation {
    CaseCitation {
        reference: String::new(),
        text: String::new(),
        entity_id: None,
        caption: None,
        statement_id: None,
        note_id: None,
        evidence_sha256: None,
        source: None,
        quote: None,
    }
}

fn location(part: &mut Part, contents: &Contents, place: &Location, trails: &BTreeMap<String, Trail>) {
    let bundle = place.bundles.first();
    let name = [Some(&place.name), bundle.map(|b| &b.label)]
        .into_iter()
        .flatten()
        .find(|name| !name.is_empty())
        .map_or("Location", String::as_str);
    let subject = place.subject.as_ref().and_then(|id| contents.entities.iter().find(|e| e.id == *id));
    part.line(match subject.filter(|e| !e.caption.is_empty()) {
        Some(media) => format!("{}, where {} was made", clean(name, 200), clean(&media.caption, 200)),
        None => clean(name, 200),
    });
    let about = |source: &str, evidence_sha256: Option<&str>| CaseCitation {
        entity_id: Some(place.entity_id.clone()),
        caption: Some(name.to_owned()),
        evidence_sha256: evidence_sha256.map(str::to_owned),
        source: Some(source.to_owned()),
        ..no_citation()
    };
    let manifest = bundle.map(|b| b.manifest_sha256.as_str());
    let by_operator = about("operator", manifest);
    let mut position = format!("{}, {}", place.latitude, place.longitude);
    if let Some(m) = &place.accuracy_m {
        position.push_str(&format!(", within {m} m"));
    }
    position.push_str(&match &place.confirmed_at {
        Some(at) => format!(", confirmed by the operator {}", stated(at)),
        None => ", confirmed by the operator".to_owned(),
    });
    part.fact("Position", &position, &by_operator);
    let Some(bundle) = bundle else { return };
    part.fact("The operator's reason", &bundle.note, &by_operator);
    for mark in &bundle.marks {
        let against = if mark.against { ", a clue that speaks against the place" } else { "" };
        let how =
            if mark.reference_sha256.is_some() { "compared with a picture" } else { "without a picture" };
        let line =
            format!("{}{against}: {} ({how})", mark.summary, verdict_name(&mark.verdict).to_lowercase());
        part.fact("The operator compared", &line, &by_operator);
    }
    if let Some(challenge) = &bundle.challenge {
        let by_ai = about("ai", manifest);
        part.fact("An AI model asked to argue against it said", text(challenge, "assessment"), &by_ai);
        for against in list(challenge, "contradictions") {
            let line = format!("{} ({})", text(against, "text"), text(against, "severity"));
            part.fact("It named against the place", &line, &by_ai);
        }
    }
    if let Some((sha256, trail)) = trail_of(place).and_then(|sha256| trails.get_key_value(sha256)) {
        let by_trail = about("trail", Some(sha256));
        for clue in &trail.clues {
            part.fact("Clue the operator accepted", clue, &by_trail);
        }
        for (label, why) in &trail.ruled_out {
            part.fact("Place ruled out", &format!("{label}, because {why}"), &by_trail);
        }
    }
}

fn files(part: &mut Part, contents: &Contents) {
    // What a confirmation made for its bundle: the lines about the location say what is in it.
    let made: HashSet<&str> = contents
        .locations
        .iter()
        .flat_map(|place| &place.bundles)
        .flat_map(|bundle| {
            let parts = bundle.parts.iter().filter(|(role, _)| role != "reference");
            parts.map(|(_, sha256)| sha256.as_str()).chain([bundle.manifest_sha256.as_str()])
        })
        .collect();
    for item in contents.evidence.iter().filter(|item| !made.contains(item.sha256.as_str())) {
        let name = item.original_name.as_deref().filter(|n| !n.is_empty()).unwrap_or(&item.mime);
        let mut line = format!("{}, {} {}", item.mime, origin(&item.origin), when(item.captured_at));
        if let Some(url) = item.source_url.as_deref().filter(|u| !u.is_empty()) {
            line.push_str(&format!(", from {}", clean(url, 300)));
        }
        let about = CaseCitation {
            evidence_sha256: Some(item.sha256.clone()),
            source: Some(item.adapter.clone().unwrap_or_else(|| "operator".to_owned())),
            ..no_citation()
        };
        part.fact(&clean(name, 200), &line, &about);
    }
}

/// Writes the case file, at most `room` characters: at most a third for the confirmed locations, a
/// sixth for the files, and the rest for entities and notes.
pub fn case_file(contents: &Contents, trails: &BTreeMap<String, Trail>, room: usize) -> CaseFile {
    let mut places = Part::new('G', "## Confirmed locations", room / 3);
    let mut locations = 0;
    for place in &contents.locations {
        location(&mut places, contents, place, trails);
        locations += usize::from(!places.full);
    }
    let mut saved = Part::new('S', "## Files", room / 6);
    files(&mut saved, contents);
    let used: usize = [&places, &saved]
        .into_iter()
        .filter(|part| !part.facts.is_empty())
        .flat_map(|part| &part.lines)
        .map(|line| pystr::len(line) + 1)
        .sum();
    let mut briefing = case_kit::briefing(&findings(contents), room.saturating_sub(used), false);
    briefing.truncated |= places.full || saved.full;
    let files = saved.facts.len();
    for part in [places, saved] {
        if !part.facts.is_empty() {
            briefing.text = format!("{}\n\n{}", briefing.text, part.lines.join("\n"));
            briefing.facts.extend(part.facts);
        }
    }
    CaseFile { briefing, locations, files }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    #[test]
    fn a_trail_says_what_was_accepted_and_what_was_ruled_out() {
        let state = json!({
            "clues": [
                {"id": "c1", "status": "accepted", "summary": "Polish street sign"},
                {"id": "c2", "status": "proposed", "summary": "Palm tree"},
                {"id": "c3", "status": "accepted", "summary": ""},
            ],
            "candidates": [
                {"id": "p1", "status": "confirmed", "label": "Quay 4"},
                {"id": "p2", "status": "rejected", "label": "Quay 5"},
                {"id": "p3", "status": "rejected", "label": "Quay 6"},
                {"id": "p4", "status": "eliminated", "label": "Brno", "eliminated_by": "c1#0:country_in"},
                {"id": "p5", "status": "eliminated", "label": "Lyon", "eliminated_by": "gone#1:near"},
                {"id": "p6", "status": "rejected", "label": ""},
            ],
            "steps": [
                {"payload": {"action": "candidate.reject", "candidate_id": "p2", "reason": "No crane"}},
                {"payload": {"event": "challenge"}},
            ],
        });
        let trail = Trail::read(&state);
        assert_eq!(trail.clues, ["Polish street sign"]);
        let out: Vec<String> = trail.ruled_out.iter().map(|(label, why)| format!("{label}: {why}")).collect();
        assert_eq!(
            out,
            [
                "Quay 5: the operator ruled it out: No crane",
                "Quay 6: the operator ruled it out",
                "Brno: it doesn't fit the clue \"Polish street sign\"",
                "Lyon: it doesn't fit a clue",
            ]
        );
        assert_eq!(Trail::read(&Value::Null), Trail::default());
    }

    #[test]
    fn a_part_stops_when_its_room_is_used_up() {
        let mut part = Part::new('G', "## H", 40);
        part.fact("A", "one <case_file>", &no_citation());
        part.fact("Empty", " ", &no_citation());
        part.fact("B", "far too long for what is left of the room", &no_citation());
        part.fact("C", "x", &no_citation());
        assert_eq!(part.lines, ["## H", "  G1 A: one &lt;case_file>"]);
        assert!(part.full);
        assert_eq!(part.facts.len(), 1);
    }
}
