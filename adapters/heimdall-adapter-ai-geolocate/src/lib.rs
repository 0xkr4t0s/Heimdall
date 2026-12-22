//! `ai_geolocate`: the geolocation agent (MG.7b; GEO-011, GEO-013, GEO-014; docs/13 §4).
//!
//! One run is one round, as the agent runtime starts it: input `{investigation_id, round}`. A round
//! reads the investigation (`ctx.read_geoint`), shows the case's vision model the picture and what
//! the tools returned, and writes what the model answers as proposals (`ctx.geoint`). It ends with
//! the tool calls it wants or with why it is done (`finish_round`); the runtime does the rest.
//!
//! - **Triage** (the investigation's first round, prompt `geolocate_triage`) names the scene, picks
//!   skills from the catalogue and gives first guesses, added as low-confidence candidates.
//! - **Later rounds** (prompt `geolocate_round`) get the state, the results since the last round and
//!   the loaded skills, and return clues with constraints, candidates and tool calls.
//!
//! The model decides nothing by itself: the solver ranks and eliminates, the runtime checks and
//! gates every call, the operator accepts, rejects and confirms. What the model answers outside the
//! closed lists is dropped, logged and kept in the round's trail step ([`check`]).
//!
//! The model call comes before the round's own writes, so a retried run repeats nothing; a run that
//! was lost after writing its step only ends the round again.

pub mod briefing;
pub mod check;
pub mod facts;
pub mod input;
pub mod pictures;
pub mod reply;
pub mod text;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use async_trait::async_trait;
use heimdall_adapter_sdk::context::{SkillInfo, SkillReason};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterMeta, LlmImage, RunContext, RunSummary, emit_result, structured,
};
use heimdall_geoint_types::{CandidateIn, GeointState, StepKind, StepView, ToolBox, ToolRequest, ToolResult};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::briefing::Refs;
use crate::check::{Dropped, Notes, Reference};
use crate::pictures::Picture;
use crate::text::{clip, defuse, one_line};
pub use input::RoundInput;
pub use reply::{RoundReply, TriageReply};

/// The manifest.
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("ai_geolocate's adapter.toml is valid")
});

/// How many trail steps a round reads: every step of a run within the default budget.
const MAX_STEPS: i64 = 1000;
/// Notes kept in the trail step and the log line.
const MAX_NOTES: usize = 50;
/// Characters a local model's context keeps free for the system prompt and its answer, and for each
/// picture.
const PROMPT_ROOM: usize = 12_000;
const PICTURE_ROOM: usize = 5_000;

/// What the catalogue holds.
pub fn adapter() -> AiGeolocate {
    AiGeolocate
}

/// The adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct AiGeolocate;

/// What one round reports.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct GeolocateRound {
    pub round: i64,
    pub triage: bool,
    pub clues: usize,
    pub candidates: usize,
    pub tool_calls: usize,
    /// The skills the model was given, `id@version`.
    pub skills: Vec<String>,
    /// Why the agent is done, if it is.
    pub done: Option<String>,
    /// How much of the answer was left out.
    pub dropped: usize,
}

struct Limits {
    images: usize,
    skills: usize,
    chars: usize,
    reference_chars: usize,
    clues: usize,
    candidates: usize,
    tool_calls: usize,
    triage_confidence: f64,
}

fn setting(ctx: &dyn RunContext, key: &str) -> Result<i64, AdapterError> {
    // An environment override is a string (HEIMDALL_ADAPTER__AI_GEOLOCATE__MAX_IMAGES=4).
    let value = ctx.config().get(key);
    value
        .and_then(|v| v.as_i64().or_else(|| v.as_str()?.trim().parse().ok()))
        .filter(|n| *n >= 0)
        .ok_or_else(|| AdapterError::not_configured(format!("ai_geolocate: {key} is not a whole number")))
}

impl Limits {
    fn read(ctx: &dyn RunContext) -> Result<Self, AdapterError> {
        let size = |key: &str| setting(ctx, key).map(|n| usize::try_from(n).unwrap_or(usize::MAX));
        let share = ctx.config().get("triage_confidence");
        let share = share.and_then(|v| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()));
        Ok(Self {
            images: size("max_images")?.max(1),
            skills: size("max_skills")?,
            chars: size("max_chars")?,
            reference_chars: size("reference_chars")?,
            clues: size("max_clues")?,
            candidates: size("max_candidates")?,
            tool_calls: size("max_tool_calls")?.min(heimdall_geoint_types::MAX_CALLS_PER_ROUND),
            triage_confidence: share.filter(|v| (0.0..=1.0).contains(v)).ok_or_else(|| {
                AdapterError::not_configured("ai_geolocate: triage_confidence is not between 0 and 1")
            })?,
        })
    }
}

fn version(ctx: &dyn RunContext, key: &str) -> Result<Option<i64>, AdapterError> {
    Ok(Some(setting(ctx, key)?).filter(|n| *n > 0))
}

/// The text a round may still give the model.
struct Room(usize);

impl Room {
    /// `text`, cut to what is left.
    fn take(&mut self, text: &str) -> String {
        let cut = if text.chars().count() > self.0 {
            format!("{}\n(cut: the rest did not fit)", clip(text, self.0))
        } else {
            text.to_owned()
        };
        self.0 = self.0.saturating_sub(text.chars().count());
        cut
    }

    /// `text` whole, or `None` when it doesn't fit.
    fn whole(&mut self, text: String) -> Option<String> {
        let n = text.chars().count();
        (n <= self.0).then(|| {
            self.0 -= n;
            text
        })
    }
}

fn is_round(step: &StepView) -> bool {
    matches!(step.kind.as_str(), "triage" | "round")
}

/// The trail's tool results, split at the last round's own step: older ones, and those the model
/// hasn't seen. The runtime's `tool_result` steps only, not the copies [`facts`] adds.
fn tool_results(steps: &[StepView]) -> (Vec<ToolResult>, Vec<ToolResult>) {
    let seen = steps.iter().rposition(is_round).map_or(0, |i| i + 1);
    let read = |steps: &[StepView]| -> Vec<ToolResult> {
        let own = steps.iter().filter(|s| s.kind == "tool_result" && !s.payload.contains_key("solver"));
        own.filter_map(|s| serde_json::from_value(Value::Object(s.payload.clone())).ok()).collect()
    };
    (read(&steps[..seen]), read(&steps[seen..]))
}

/// A list a round's step kept in its payload.
fn kept<T: serde::de::DeserializeOwned>(step: &StepView, key: &str) -> Vec<T> {
    step.payload.get(key).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default()
}

/// One round, once everything it reads is there.
struct Round<'a> {
    ctx: &'a dyn RunContext,
    input: &'a RoundInput,
    state: &'a GeointState,
    toolbox: &'a ToolBox,
    pictures: &'a [Picture],
    older: &'a [ToolResult],
    fresh: &'a [ToolResult],
    limits: &'a Limits,
}

/// What a round decided, ready for its step and `finish_round`.
#[derive(Default)]
struct Outcome {
    reasoning: String,
    extra: Map<String, Value>,
    clues: Vec<String>,
    candidates: Vec<String>,
    calls: Vec<ToolRequest>,
    loaded: Vec<String>,
    done: Option<String>,
    notes: Vec<Dropped>,
    ai: BTreeMap<String, String>,
}

impl Round<'_> {
    fn refs(&self) -> Refs<'_> {
        Refs { state: self.state }
    }

    async fn room(&self) -> Result<Room, AdapterError> {
        let taken = PROMPT_ROOM + PICTURE_ROOM * self.pictures.len();
        Ok(Room(match self.ctx.llm()?.input_chars().await? {
            None => self.limits.chars,
            Some(n) => self.limits.chars.min(usize::try_from(n).unwrap_or(0).saturating_sub(taken)),
        }))
    }

    fn images(&self) -> Vec<LlmImage> {
        self.pictures.iter().map(|p| LlmImage { label: p.label.clone(), data: p.data.clone() }).collect()
    }

    fn calls(&self, given: &[Value], notes: &mut Notes) -> Vec<ToolRequest> {
        let results: Vec<ToolResult> = self.older.iter().chain(self.fresh).cloned().collect();
        let labels = pictures::labels(&self.state.investigation.subject_sha256, &results);
        let tools = check::Tools {
            toolbox: self.toolbox,
            labels: &labels,
            pictures: self.pictures,
            results: &results,
            max: self.limits.tool_calls,
        };
        check::tool_calls(given, &tools, notes)
    }

    async fn add(
        &self,
        places: Vec<CandidateIn>,
        ai: &BTreeMap<String, String>,
    ) -> Result<Vec<String>, AdapterError> {
        if places.is_empty() {
            return Ok(Vec::new());
        }
        self.ctx.geoint()?.add_candidates(&self.input.investigation_id, places, ai).await
    }

    /// The first round. `None` when the run was cancelled meanwhile.
    async fn triage(&self) -> Result<Option<Outcome>, AdapterError> {
        let catalogue = self.ctx.skills()?.catalogue().await?;
        let mut room = self.room().await?;
        let subject = self.pictures.first();
        let values = BTreeMap::from([
            (
                "investigation".to_owned(),
                room.take(&briefing::investigation(&self.refs(), self.toolbox, subject)),
            ),
            ("tools".to_owned(), room.take(&briefing::tools(self.toolbox))),
            ("catalogue".to_owned(), room.take(&briefing::catalogue(&catalogue, &[]))),
        ]);
        let version = version(self.ctx, "triage_version")?;
        let reply =
            structured::<TriageReply>(self.ctx.llm()?, "geolocate_triage", self.images(), version, values)
                .await?;
        if self.ctx.cancelled().is_set() {
            return Ok(None);
        }
        let mut notes = Notes::default();
        let data = &reply.data;
        let tags = check::scene_tags(&data.scene_tags, &mut notes);
        let skills = check::skill_ids(&data.skills, &catalogue, &mut notes);
        let guesses = check::places(
            &data.guesses,
            &self.refs(),
            &|_| None,
            self.limits.triage_confidence,
            self.limits.candidates,
            &mut notes,
        );
        let calls = self.calls(&data.tool_calls, &mut notes);
        let candidates = self.add(guesses, &reply.provenance).await?;
        let extra = [("scene_tags".to_owned(), json!(tags)), ("skills".to_owned(), json!(skills))];
        Ok(Some(Outcome {
            reasoning: clip(data.assessment.trim(), 4000),
            extra: extra.into_iter().collect(),
            candidates,
            calls,
            notes: notes.0,
            ai: reply.provenance,
            ..Outcome::default()
        }))
    }

    /// The skills this round loads, best first, with their text; and the text of the reference files
    /// the last round asked for.
    async fn skills(&self, room: &mut Room) -> Result<(Vec<SkillInfo>, String), AdapterError> {
        let skills = self.ctx.skills()?;
        let rounds: Vec<&StepView> = self.state.steps.iter().filter(|s| is_round(s)).collect();
        let tags: Vec<String> = rounds.iter().flat_map(|s| kept::<String>(s, "scene_tags")).collect();
        // The newest request first: a round asks for a skill because it needs it now.
        let asked: Vec<String> = rounds.iter().rev().flat_map(|s| kept::<String>(s, "skills")).collect();
        let space = self.state.solver.as_ref().map(|s| &s.space).filter(|s| s.constrained && !s.empty);
        let countries = space.and_then(|s| s.countries.as_deref()).filter(|c| !c.is_empty());
        let mut choices = skills.select(&tags, &asked, countries).await?;
        choices.sort_by_key(|c| c.downweighted && c.reason != SkillReason::Requested);

        let (mut loaded, mut text) = (Vec::new(), Vec::new());
        for choice in choices.into_iter().take(self.limits.skills) {
            let mut body = defuse(skills.render(&choice.skill.id).await?.trim());
            if choice.downweighted {
                body.push_str("\n\n(For street view captures only, and this picture isn't tagged as one: give what it says little weight.)");
            }
            if !choice.skill.references.is_empty() {
                body.push_str(&format!("\n\nReference files: {}", choice.skill.references.join(", ")));
            }
            if let Some(body) = room.whole(body) {
                text.push(body);
                loaded.push(choice.skill);
            }
        }
        let wanted: Vec<Reference> = rounds.last().map(|s| kept(s, "references")).unwrap_or_default();
        for r in wanted {
            match skills.reference(&r.skill, &r.name).await {
                Ok(file) => {
                    let file = clip(&defuse(&file), self.limits.reference_chars);
                    text.push(room.take(&format!("## Reference {}, {}\n\n{file}", r.skill, r.name)));
                }
                Err(e) => self.ctx.log().warning(
                    "geolocate.reference_skipped",
                    &[("skill", json!(r.skill)), ("name", json!(r.name)), ("error", json!(e.message))],
                ),
            }
        }
        let text = if text.is_empty() { "(none)".to_owned() } else { text.join("\n\n") };
        Ok((loaded, text))
    }

    /// A later round. `None` when the run was cancelled meanwhile.
    async fn observe(&self) -> Result<Option<Outcome>, AdapterError> {
        let refs = self.refs();
        let subject_sha = self.state.investigation.subject_sha256.as_str();
        let results: Vec<ToolResult> = self.older.iter().chain(self.fresh).cloned().collect();
        let labels = pictures::labels(subject_sha, &results);
        let catalogue = self.ctx.skills()?.catalogue().await?;
        let mut room = self.room().await?;
        let investigation = room.take(&briefing::investigation(&refs, self.toolbox, self.pictures.first()));
        let tools = room.take(&briefing::tools(self.toolbox));
        let found =
            room.take(&briefing::results(self.fresh, self.older, subject_sha, self.pictures, &labels));
        let (loaded, skills) = self.skills(&mut room).await?;
        let more = room.take(&briefing::catalogue(&catalogue, &loaded));
        let shown: Vec<&str> = self.pictures.iter().map(|p| p.label.as_str()).collect();
        let values = BTreeMap::from([
            ("investigation".to_owned(), investigation),
            ("results".to_owned(), found),
            ("skills".to_owned(), skills),
            ("catalogue".to_owned(), more),
            ("tools".to_owned(), tools),
            ("round".to_owned(), self.input.round.to_string()),
            ("pictures".to_owned(), shown.join(", ")),
        ]);
        let version = version(self.ctx, "round_version")?;
        let reply =
            structured::<RoundReply>(self.ctx.llm()?, "geolocate_round", self.images(), version, values)
                .await?;
        if self.ctx.cancelled().is_set() {
            return Ok(None);
        }

        let mut notes = Notes::default();
        let data = &reply.data;
        let g = self.ctx.geoint()?;
        let id = self.input.investigation_id.as_str();
        let clues = check::clues(&data.clues, &refs, self.pictures, &loaded, self.limits.clues, &mut notes);
        let clue_ids = if clues.add.is_empty() {
            Vec::new()
        } else {
            g.add_clues(id, clues.add, &reply.provenance).await?
        };
        let mut named = clues.known;
        named.extend(clues.names.into_iter().zip(clue_ids.iter().cloned()));
        let clue_id =
            |name: &str| refs.clue(name).or_else(|| named.get(&name.trim().to_lowercase()).cloned());
        let places = check::places(&data.places, &refs, &clue_id, 1.0, self.limits.candidates, &mut notes);
        let calls = self.calls(&data.tool_calls, &mut notes);
        let skills = check::skill_ids(&data.skills, &catalogue, &mut notes);
        let references = check::references(&data.references, &loaded, &mut notes);
        let candidates = self.add(places, &reply.provenance).await?;

        let new_skill = skills.iter().any(|s| !loaded.iter().any(|l| l.id == *s));
        let nothing_new = clue_ids.is_empty() && candidates.is_empty() && !new_skill && references.is_empty();
        let done = if !calls.is_empty() {
            None // it asked for results, so there is a round left to read them
        } else if data.work_done {
            let why = one_line(&data.work_done_reason, 500);
            Some(if why.is_empty() { "the agent has nothing left to try".to_owned() } else { why })
        } else if nothing_new {
            Some("the round found nothing new and asked for nothing".to_owned())
        } else {
            None
        };
        let extra = [("skills".to_owned(), json!(skills)), ("references".to_owned(), json!(references))];
        Ok(Some(Outcome {
            reasoning: clip(data.assessment.trim(), 4000),
            extra: extra.into_iter().collect(),
            clues: clue_ids,
            candidates,
            calls,
            loaded: loaded.into_iter().map(|s| s.reference).collect(),
            done,
            notes: notes.0,
            ai: reply.provenance,
        }))
    }

    /// Writes the round's step and ends the round.
    async fn finish(&self, triage: bool, out: Outcome) -> Result<GeolocateRound, AdapterError> {
        let (g, id) = (self.ctx.geoint()?, self.input.investigation_id.as_str());
        if !out.notes.is_empty() {
            let shown: Vec<&Dropped> = out.notes.iter().take(MAX_NOTES).collect();
            self.ctx.log().warning(
                "geolocate.dropped",
                &[
                    ("round", json!(self.input.round)),
                    ("count", json!(out.notes.len())),
                    ("items", json!(shown)),
                ],
            );
        }
        if !out.loaded.is_empty() {
            g.update(id, None, Some(out.loaded.clone()), None).await?;
        }
        let mut payload = out.extra;
        for (key, value) in [
            ("round", json!(self.input.round)),
            ("reasoning", json!(out.reasoning)),
            ("clue_ids", json!(out.clues)),
            ("candidate_ids", json!(out.candidates)),
            ("skills_loaded", json!(out.loaded)),
            ("tool_calls", json!(out.calls)),
            ("done", json!(out.done)),
            ("dropped", json!(out.notes.iter().take(MAX_NOTES).collect::<Vec<_>>())),
            ("ai", json!(out.ai)),
        ] {
            payload.insert(key.to_owned(), value);
        }
        g.add_step(id, if triage { StepKind::Triage } else { StepKind::Round }, payload).await?;
        let result = GeolocateRound {
            round: self.input.round,
            triage,
            clues: out.clues.len(),
            candidates: out.candidates.len(),
            tool_calls: out.calls.len(),
            skills: out.loaded,
            done: out.done.clone(),
            dropped: out.notes.len(),
        };
        g.finish_round(id, out.calls, out.done).await?;
        Ok(result)
    }
}

/// Gives the solver the feature searches it hasn't had yet. True when there were any.
async fn hand_over(ctx: &dyn RunContext, id: &str, state: &GeointState) -> Result<bool, AdapterError> {
    let given: BTreeSet<&str> = state
        .steps
        .iter()
        .filter(|s| s.kind == "tool_result" && s.payload.contains_key("solver"))
        .filter_map(|s| s.payload.get("call_id").and_then(Value::as_str))
        .collect();
    let (older, fresh) = tool_results(&state.steps);
    let mut any = false;
    for result in older.iter().chain(&fresh).filter(|r| !given.contains(r.call_id.as_str())) {
        if let Some(facts) = facts::of(ctx, result).await? {
            ctx.geoint()?.add_step(id, StepKind::ToolResult, facts::step(result, &facts)).await?;
            any = true;
        }
    }
    Ok(any)
}

fn cancelled(round: i64) -> RunSummary {
    RunSummary { message: format!("round {round}: cancelled"), ..RunSummary::default() }
}

fn count(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

#[async_trait]
impl Adapter for AiGeolocate {
    type Input = RoundInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: RoundInput) -> Result<RunSummary, AdapterError> {
        let limits = Limits::read(ctx)?;
        let (g, id) = (ctx.geoint()?, input.investigation_id.as_str());
        let mut state = ctx.read_geoint(id, MAX_STEPS).await?;

        // This round already said what it wants, in a run that was lost before it could end it.
        let own = |s: &&StepView| {
            is_round(s) && s.payload.get("round").and_then(Value::as_i64) == Some(input.round)
        };
        if let Some(step) = state.steps.iter().rev().find(own) {
            let done = step.payload.get("done").and_then(Value::as_str).map(str::to_owned);
            g.finish_round(id, kept(step, "tool_calls"), done).await?;
            let message = format!("round {}: ended again as recorded", input.round);
            return Ok(RunSummary { message, ..RunSummary::default() });
        }

        // The case's AI policy comes first: with no model allowed this fails before anything is read.
        if !ctx.llm()?.vision().await? {
            return Err(AdapterError::not_configured(
                "the case's model can't look at pictures; geolocation needs a vision model",
            ));
        }
        if state.investigation.subject_kind == "video" {
            return Err(AdapterError::invalid_input(
                "the agent reads pictures: open an investigation on one of the video's keyframes",
            ));
        }
        if hand_over(ctx, id, &state).await? {
            state = ctx.read_geoint(id, MAX_STEPS).await?;
        }
        let toolbox = g.tools(id).await?;
        let (older, fresh) = tool_results(&state.steps);
        // A local model's context holds few pictures; the subject always stays.
        let images = match ctx.llm()?.input_chars().await? {
            None => limits.images,
            Some(n) => limits.images.min(usize::try_from(n).unwrap_or(0) / (2 * PICTURE_ROOM)).max(1),
        };
        ctx.progress(5.0, "reading the pictures").await?;
        let pictures = pictures::gather(ctx, &state.investigation.subject_sha256, &fresh, images).await?;
        if ctx.cancelled().is_set() {
            return Ok(cancelled(input.round));
        }

        let round = Round {
            ctx,
            input: &input,
            state: &state,
            toolbox: &toolbox,
            pictures: &pictures,
            older: &older,
            fresh: &fresh,
            limits: &limits,
        };
        let triage = !state.steps.iter().any(is_round);
        ctx.progress(15.0, &format!("asking the model about {}", count(pictures.len(), "picture"))).await?;
        let outcome = if triage { round.triage().await? } else { round.observe().await? };
        let Some(outcome) = outcome else { return Ok(cancelled(input.round)) };
        let result = round.finish(triage, outcome).await?;
        emit_result(ctx, &result).await?;
        ctx.progress(100.0, "round finished").await?;
        let message = format!(
            "round {}: {}, {}, {}{}",
            result.round,
            count(result.clues, "clue"),
            count(result.candidates, "candidate"),
            count(result.tool_calls, "tool call"),
            if result.done.is_some() { ", done" } else { "" },
        );
        Ok(RunSummary { message, results: 1, ..RunSummary::default() })
    }
}
