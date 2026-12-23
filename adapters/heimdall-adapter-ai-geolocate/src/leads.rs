//! Open-web leads (GEO-023, 13 §4.4): a place a web page names becomes a candidate, with the page as
//! its evidence.
//!
//! It takes two rounds. In the first the model names the place, the page and the words on it that
//! say so; [`check`] holds the words against the captured page and asks `geo_nominatim` where the
//! place is, as an ordinary tool call. The next round starts with [`settle`]: each place found is
//! added as a candidate marked as a lead, supported by a clue whose evidence is the page. The model
//! never gives a lead's coordinates.

use std::collections::{BTreeMap, BTreeSet};

use heimdall_adapter_sdk::{AdapterError, RunContext};
use heimdall_geoint_types::vocab::is_iso_alpha2;
use heimdall_geoint_types::{
    ClueIn, ClueType, GeointState, StepKind, StepView, ToolRequest, ToolResult, ToolStatus,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::briefing::Refs;
use crate::check::{self, Named, Notes};
use crate::pages::Page;
use crate::text::{clip, one_line};

/// The tool that finds a named place.
pub const GEOCODER: &str = "geo_nominatim";
/// Places kept of one name: more, and the name says little.
const MAX_PLACES: usize = 3;
/// Two answers nearer than this are one place (a town and its station).
const APART_M: f64 = 25_000.0;

/// A lead as a round's step keeps it until its place is found.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lead {
    /// `<round>.<n>`.
    pub id: String,
    /// The place's name, as looked up.
    pub place: String,
    /// The page's canonical URL.
    pub page: String,
    pub title: String,
    /// The words on the page that name the place.
    pub quote: String,
    /// The captured page, or the captured results page that shows the words.
    pub evidence_sha256: String,
    pub reasoning: String,
    pub confidence: f64,
    /// The geocoder's input: its result is found by it.
    pub input: Map<String, Value>,
}

/// The leads of an answer that hold, and the lookups they need.
#[derive(Debug, Default)]
pub struct Checked {
    pub leads: Vec<Lead>,
    pub calls: Vec<ToolRequest>,
}

/// What a round's leads are checked against.
pub struct Against<'a> {
    pub round: i64,
    pub pages: &'a [Page],
    pub steps: &'a [StepView],
    pub results: &'a [ToolResult],
    /// Why no place can be looked up now, if so.
    pub closed: Option<&'a str>,
    /// What the round already asks for.
    pub asked: &'a [ToolRequest],
    /// Lookups the budget still has.
    pub calls_left: usize,
    pub max: usize,
}

/// Reads the leads of a round's answer. One whose words aren't on its page is made up and dropped.
pub fn check(given: &[Value], a: &Against<'_>, notes: &mut Notes) -> Checked {
    let mut out = Checked::default();
    let before: Vec<Lead> = recorded(a.steps).into_iter().map(|(lead, _)| lead).collect();
    for item in given {
        let place = one_line(check::string(item, "place"), 300);
        let shown = if place.is_empty() { item.to_string() } else { place.clone() };
        if place.is_empty() {
            notes.drop("lead", &shown, "no place named");
            continue;
        }
        if let Some(why) = a.closed {
            notes.drop("lead", &shown, why);
            continue;
        }
        let label = check::string(item, "page").trim_matches(['[', ']']);
        let Some(page) = a.pages.iter().find(|p| p.label.eq_ignore_ascii_case(label)) else {
            notes.drop("lead", &shown, format!("no page {:?} was found", one_line(label, 40)));
            continue;
        };
        let quote = clip(check::string(item, "quote"), 500);
        let Some(evidence) = page.evidence(&quote) else {
            notes.drop("lead", &shown, format!("{} doesn't say {:?}", page.label, one_line(&quote, 80)));
            continue;
        };
        let same = |l: &Lead| l.page == page.canonical_url && l.place.to_lowercase() == place.to_lowercase();
        if before.iter().chain(&out.leads).any(same) {
            notes.drop("lead", &shown, "already followed");
            continue;
        }
        if out.leads.len() >= a.max {
            notes.drop("lead", &shown, format!("more than {} leads in one round", a.max));
            continue;
        }
        let mut input = Map::from_iter([("query".to_owned(), json!(place)), ("limit".to_owned(), json!(3))]);
        let country = check::iso(check::string(item, "country"));
        if is_iso_alpha2(&country) {
            input.insert("country_codes".to_owned(), json!([country.to_lowercase()]));
        } else if !country.is_empty() {
            notes.drop("country", &country, format!("not an ISO 3166-1 alpha-2 code; lead kept: {shown}"));
        }
        let known = a.results.iter().any(|r| answers(r, &input) && r.status == ToolStatus::Succeeded);
        let asked = |c: &ToolRequest| c.tool == GEOCODER && c.input == input;
        if !known && !a.asked.iter().chain(&out.calls).any(asked) {
            if out.calls.len() >= a.calls_left {
                notes.drop("lead", &shown, "the tool-call budget is used up");
                continue;
            }
            let reason = format!("Lead: {:?} names this place ({})", one_line(&page.title, 200), page.url);
            out.calls.push(ToolRequest {
                tool: GEOCODER.to_owned(),
                input: input.clone(),
                reason: clip(&reason, 1000),
            });
        }
        out.leads.push(Lead {
            id: format!("{}.{}", a.round, out.leads.len() + 1),
            page: page.canonical_url.clone(),
            title: one_line(&page.title, 300),
            quote,
            evidence_sha256: evidence.to_owned(),
            reasoning: clip(check::string(item, "reasoning"), 2000),
            confidence: check::confidence(item, "lead", &shown, notes),
            place,
            input,
        });
    }
    out
}

fn answers(r: &ToolResult, input: &Map<String, Value>) -> bool {
    r.tool == GEOCODER && r.input == *input
}

/// Every lead the trail's rounds recorded, with the model that named it.
fn recorded(steps: &[StepView]) -> Vec<(Lead, BTreeMap<String, String>)> {
    let read = |s: &StepView| {
        let ai: BTreeMap<String, String> =
            s.payload.get("ai").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
        let leads = s.payload.get("leads").and_then(Value::as_array).cloned().unwrap_or_default();
        leads
            .into_iter()
            .filter_map(|l| serde_json::from_value(l).ok())
            .map(move |l| (l, ai.clone()))
            .collect()
    };
    steps.iter().filter(|s| s.kind == "round").flat_map(|s| -> Vec<_> { read(s) }).collect()
}

fn is_leads(step: &StepView) -> bool {
    step.kind == "runtime" && step.payload.get("event").and_then(Value::as_str) == Some("leads")
}

fn settled(steps: &[StepView]) -> BTreeSet<String> {
    let of = |s: &StepView| -> Vec<String> {
        let leads = s.payload.get("leads").and_then(Value::as_array).cloned().unwrap_or_default();
        leads.iter().filter_map(|l| l.get("id")?.as_str().map(str::to_owned)).collect()
    };
    steps.iter().filter(|s| is_leads(s)).flat_map(of).collect()
}

/// A place the geocoder answered with.
struct Spot {
    name: String,
    at: (f64, f64),
    radius_m: f64,
}

/// The distance from the place's point to the farthest corner of its box; without one, a guess by
/// how large such a place is (Nominatim's rank: 4 country … 30 building).
fn spot(payload: &Map<String, Value>) -> Option<Spot> {
    let n = |key: &str| payload.get(key).and_then(Value::as_f64);
    let at = (n("lat")?, n("lon")?);
    let bbox: Vec<f64> = payload
        .get("bbox")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_f64)
        .collect();
    let radius = match bbox[..] {
        [w, s, e, n] => [(s, w), (s, e), (n, w), (n, e)]
            .into_iter()
            .map(|corner| check::distance_m(at, corner))
            .fold(0.0, f64::max),
        _ => match payload.get("place_rank").and_then(Value::as_i64).unwrap_or(16) {
            i64::MIN..=4 => 1_000_000.0,
            5..=8 => 200_000.0,
            9..=12 => 50_000.0,
            13..=16 => 10_000.0,
            17..=25 => 2_000.0,
            _ => 200.0,
        },
    };
    let name = payload.get("display_name").and_then(Value::as_str).unwrap_or("").to_owned();
    Some(Spot { name, at, radius_m: radius.clamp(100.0, 5_000_000.0) })
}

/// The answer's places that aren't the same place twice, at most [`MAX_PLACES`].
fn spots(result: &ToolResult) -> Vec<Spot> {
    let mut out: Vec<Spot> = Vec::new();
    for s in result.results.iter().filter_map(|r| spot(r.get("payload")?.as_object()?)) {
        let near = |o: &Spot| check::distance_m(o.at, s.at) <= o.radius_m.max(s.radius_m).max(APART_M);
        if out.len() < MAX_PLACES && !out.iter().any(near) {
            out.push(s);
        }
    }
    out
}

/// The clue that says a page names a place, as the investigation has it.
fn clue_of<'a>(state: &'a GeointState, lead: &Lead) -> Option<&'a heimdall_geoint_types::ClueView> {
    let is = |c: &&heimdall_geoint_types::ClueView, key: &str, text: &str| {
        c.value.get(key).and_then(Value::as_str) == Some(text)
    };
    state.clues.iter().find(|c| is(c, "page", &lead.page) && is(c, "place", &lead.place))
}

fn clue(lead: &Lead, cap: f64) -> ClueIn {
    let mut clue = ClueIn::new(ClueType::Other);
    let title = if lead.title.is_empty() { &lead.page } else { &lead.title };
    clue.summary = clip(&format!("Web page {:?} names {}", one_line(title, 200), lead.place), 500);
    for (key, value) in [("page", &lead.page), ("place", &lead.place), ("quote", &lead.quote)] {
        clue.value.insert(key.to_owned(), json!(value));
    }
    clue.confidence = lead.confidence.min(cap);
    clue.evidence_sha256 = Some(lead.evidence_sha256.clone());
    clue
}

/// What became of leads that share a lookup.
#[derive(Debug, Default)]
pub(crate) struct Settled {
    /// One entry per lead, for the trail.
    pub told: Vec<Value>,
    pub clue_ids: Vec<String>,
    pub candidate_ids: Vec<String>,
}

impl Settled {
    fn tell(&mut self, leads: &[Lead], outcome: &str, ids: &[String]) {
        self.told.extend(leads.iter().map(|l| {
            json!({"id": l.id, "place": l.place, "page": l.page, "title": l.title,
                   "outcome": outcome, "candidate_ids": ids})
        }));
    }

    pub(crate) fn step(self, round: i64) -> Map<String, Value> {
        let payload = [
            ("event", json!("leads")),
            ("round", json!(round)),
            ("leads", json!(self.told)),
            ("clue_ids", json!(self.clue_ids)),
            ("candidate_ids", json!(self.candidate_ids)),
        ];
        payload.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
    }
}

/// Adds the places `result` found for `leads`, which all asked for it.
pub(crate) async fn add(
    ctx: &dyn RunContext,
    investigation_id: &str,
    state: &GeointState,
    leads: Vec<Lead>,
    ai: BTreeMap<String, String>,
    result: &ToolResult,
    cap: f64,
) -> Result<Settled, AdapterError> {
    let g = ctx.geoint()?;
    let mut out = Settled::default();
    if result.status != ToolStatus::Succeeded {
        out.tell(&leads, &format!("the lookup was {}: {}", result.status, result.detail), &[]);
        return Ok(out);
    }
    let found = spots(result);
    if found.is_empty() {
        out.tell(&leads, "no such place found", &[]);
        return Ok(out);
    }
    let (gone, leads): (Vec<Lead>, Vec<Lead>) =
        leads.into_iter().partition(|l| clue_of(state, l).is_some_and(|c| c.status == "rejected"));
    out.tell(&gone, "the operator rejected this lead", &[]);
    let Some(best) = leads.iter().max_by(|a, b| a.confidence.total_cmp(&b.confidence)).cloned() else {
        return Ok(out);
    };

    // The clues' ids are known only once they are added, and that waits until a place is new.
    let known = |name: &str| {
        let lead = leads.iter().find(|l| l.id == name)?;
        let id = clue_of(state, lead).map_or_else(|| format!("lead {}", lead.id), |c| c.id.clone());
        Some(Named { id, summary: String::new(), common: false })
    };
    #[allow(clippy::cast_precision_loss)] // at most MAX_PLACES
    let share = best.confidence.min(cap) / found.len() as f64;
    let several = if found.len() > 1 {
        format!(" The name fits {} places; this is one of them.", found.len())
    } else {
        String::new()
    };
    let given: Vec<Value> = found
        .iter()
        .map(|s| {
            let why = format!(
                "Web lead: {:?} ({}) says {:?}. {}{several}",
                best.title, best.page, best.quote, best.reasoning
            );
            json!({"label": if s.name.is_empty() { &best.place } else { &s.name },
                   "lat": s.at.0, "lon": s.at.1, "radius_m": s.radius_m.round(), "confidence": share,
                   "supports": leads.iter().map(|l| &l.id).collect::<Vec<_>>(), "reasoning": why})
        })
        .collect();
    let mut notes = Notes::default();
    let mut places = check::places(&given, &Refs { state }, &known, 1.0, MAX_PLACES, &mut notes);
    if places.is_empty() {
        let why = notes.0.first().map_or("nothing to add", |d| d.why.as_str());
        out.tell(&leads, why, &[]);
        return Ok(out);
    }
    let new: Vec<&Lead> = leads.iter().filter(|l| clue_of(state, l).is_none()).collect();
    if !new.is_empty() {
        let ids = g.add_clues(investigation_id, new.iter().map(|l| clue(l, cap)).collect(), &ai).await?;
        let named: BTreeMap<String, &String> =
            new.iter().map(|l| format!("lead {}", l.id)).zip(&ids).collect();
        for id in places.iter_mut().flat_map(|p| p.supports.iter_mut()) {
            if let Some(real) = named.get(id.as_str()) {
                (*real).clone_into(id);
            }
        }
        out.clue_ids.extend(ids);
    }
    let mut meta = ai;
    meta.insert("lead".to_owned(), best.page.clone());
    meta.insert("lead_title".to_owned(), best.title.clone());
    meta.insert("lead_evidence".to_owned(), best.evidence_sha256.clone());
    let ids = g.add_candidates(investigation_id, places, &meta).await?;
    out.tell(&leads, "added", &ids);
    out.candidate_ids.extend(ids);
    Ok(out)
}

/// Adds the places found for earlier leads. True when there were leads to settle.
///
/// Leads that name the same place stand behind one candidate. A run that was lost halfway finds its
/// clues and candidates again instead of adding them twice.
pub async fn settle(
    ctx: &dyn RunContext,
    investigation_id: &str,
    round: i64,
    state: &GeointState,
    results: &[ToolResult],
    cap: f64,
) -> Result<bool, AdapterError> {
    let done = settled(&state.steps);
    let mut groups: Vec<(Vec<Lead>, BTreeMap<String, String>, &ToolResult)> = Vec::new();
    for (lead, ai) in recorded(&state.steps).into_iter().filter(|(l, _)| !done.contains(&l.id)) {
        if let Some(group) = groups.iter_mut().find(|(leads, _, _)| leads[0].input == lead.input) {
            group.0.push(lead);
            continue;
        }
        let of = || results.iter().rev().filter(|r| answers(r, &lead.input));
        let result = of().find(|r| r.status == ToolStatus::Succeeded).or_else(|| of().next());
        if let Some(result) = result {
            groups.push((vec![lead], ai, result));
        }
    }
    if groups.is_empty() {
        return Ok(false);
    }

    let mut out = Settled::default();
    for (leads, ai, result) in groups {
        let one = add(ctx, investigation_id, state, leads, ai, result, cap).await?;
        out.told.extend(one.told);
        out.clue_ids.extend(one.clue_ids);
        out.candidate_ids.extend(one.candidate_ids);
    }
    ctx.geoint()?.add_step(investigation_id, StepKind::Runtime, out.step(round)).await?;
    Ok(true)
}
