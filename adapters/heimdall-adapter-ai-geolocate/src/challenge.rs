//! The challenge pass (GEO-024, 13 §4.5): before the shortlist goes to the operator, one more model
//! call is asked only what speaks against the best candidate. When that costs it the lead, the one that
//! would take its place is asked about too, so nobody wins only for not having been questioned.
//!
//! It runs in the round that ends the investigation: the round said it is done, or it is the budget's
//! last. What it finds is kept as a `runtime` step (`event: "challenge"`) whose `solver` part lowers
//! the candidate's score by a fixed amount per contradiction, so the ranking stays the solver's. The
//! model says how serious a contradiction is, never what the score should be. A challenge that fails
//! is kept as a step with its `error`, and the round ends all the same.

use std::collections::BTreeMap;

use heimdall_adapter_sdk::{AdapterError, LlmImage, RunContext, structured_with_sound};
use heimdall_core::canonical::sha256_hex;
use heimdall_geoint_types::{CandidateView, GeointState, StepKind, StepView, ToolBox, ToolResult};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::briefing::{self, Refs};
use crate::check::{self, Notes};
use crate::pictures::{self, Picture};
use crate::reply::ChallengeReply;
use crate::text::{clip, defuse, one_line, thinking};
use crate::video::Video;
use crate::{Limits, Room, session};

/// How serious a contradiction can be, and what it takes off the score. The score's other parts are
/// about 0 to 1 each, so one decisive contradiction outweighs what one firm clue adds.
pub const SEVERITIES: [(&str, f64); 3] = [("weak", 0.1), ("strong", 0.3), ("decisive", 0.8)];
/// The most all of them take off together (the solver's `max_challenge` is the same).
const MAX_PENALTY: f64 = 1.0;
/// Challenges in one round at most. The solver keeps a questioned leader ahead of a candidate that is
/// still unquestioned after them (13 §4.1).
const MAX_CHALLENGES: usize = 3;
/// Contradictions kept of one answer.
const MAX_CONTRADICTIONS: usize = 20;

/// One thing that speaks against the candidate.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Contradiction {
    pub text: String,
    pub clue_ids: Vec<String>,
    /// The picture that shows it.
    pub evidence_sha256: Option<String>,
    pub severity: &'static str,
}

impl Contradiction {
    fn weight(&self) -> f64 {
        SEVERITIES.iter().find(|(name, _)| *name == self.severity).map_or(0.0, |(_, w)| *w)
    }
}

/// Whether the shortlist is final once this round ends.
pub fn is_last(done: Option<&str>, toolbox: &ToolBox) -> bool {
    done.is_some() || toolbox.rounds_left <= 0
}

/// The candidate with the best score that nobody has decided on. It isn't always the one ranked first:
/// the solver holds that place for a questioned leader until this one was questioned too.
fn top(state: &GeointState) -> Option<(usize, &CandidateView)> {
    let open = state.candidates.iter().enumerate().filter(|(_, c)| c.status == "proposed");
    let score = |c: &CandidateView| c.score.unwrap_or(f64::NEG_INFINITY);
    open.filter(|(_, c)| c.rank.is_some())
        .min_by(|(_, a), (_, b)| score(b).total_cmp(&score(a)).then(a.rank.cmp(&b.rank)))
}

/// What a challenge of `c` rests on: a second one of the same candidate and clues says nothing new.
fn basis(state: &GeointState, c: &CandidateView) -> String {
    let clues: Vec<Value> = state.clues.iter().map(|k| json!([k.id, k.status])).collect();
    sha256_hex(json!([c.id, c.supports, c.contradicts, clues]).to_string())
}

pub(crate) fn is_challenge(step: &StepView) -> bool {
    step.kind == "runtime" && step.payload.get("event").and_then(Value::as_str) == Some("challenge")
}

fn in_round(step: &StepView, round: i64) -> bool {
    step.payload.get("round").and_then(Value::as_i64) == Some(round)
}

/// Whether this round, or an earlier one on the same basis, already challenged the candidate.
fn asked(state: &GeointState, round: i64, candidate: &str, basis: &str) -> bool {
    let is = |s: &StepView, key: &str, value: &str| s.payload.get(key).and_then(Value::as_str) == Some(value);
    state.steps.iter().filter(|s| is_challenge(s)).any(|s| {
        (in_round(s, round) && is(s, "candidate_id", candidate))
            || (is(s, "basis", basis) && !s.payload.contains_key("error"))
    })
}

/// Reads the answer's contradictions. One that points at no clue and no picture can only be weak.
fn read(given: &[Value], refs: &Refs<'_>, pictures: &[Picture], notes: &mut Notes) -> Vec<Contradiction> {
    let mut out: Vec<Contradiction> = Vec::new();
    for item in given {
        let text = clip(check::string(item, "text"), 1000);
        if text.is_empty() {
            notes.drop("contradiction", &item.to_string(), "it says nothing");
            continue;
        }
        if out.iter().any(|c| c.text == text) {
            notes.drop("contradiction", &text, "twice in one answer");
            continue;
        }
        if out.len() >= MAX_CONTRADICTIONS {
            notes.drop("contradiction", &text, format!("more than {MAX_CONTRADICTIONS}"));
            continue;
        }
        let mut clue_ids: Vec<String> = Vec::new();
        for name in check::array(item, "clues") {
            match name.as_str().and_then(|n| refs.clue(n)).map(|c| c.id) {
                Some(id) if !clue_ids.contains(&id) => clue_ids.push(id),
                Some(_) => {}
                None => notes.drop("clue_ref", &name.to_string(), format!("no such clue, in {text}")),
            }
        }
        clue_ids.truncate(100);
        let label = check::string(item, "picture");
        let picture = pictures.iter().find(|p| p.label.eq_ignore_ascii_case(label));
        if picture.is_none() && !label.is_empty() {
            notes.drop("picture", label, format!("no such picture was shown, in {text}"));
        }
        let word = check::string(item, "weight").to_lowercase();
        let mut severity = SEVERITIES.iter().find(|(name, _)| *name == word).map_or_else(
            || {
                notes.drop("severity", &word, format!("not a severity; taken as weak: {text}"));
                "weak"
            },
            |(name, _)| *name,
        );
        if severity != "weak" && clue_ids.is_empty() && picture.is_none() {
            notes.drop("severity", &word, format!("rests on no clue or picture; taken as weak: {text}"));
            severity = "weak";
        }
        out.push(Contradiction {
            text,
            clue_ids,
            evidence_sha256: picture.map(|p| p.sha256.clone()),
            severity,
        });
    }
    out
}

/// What the model was shown and answered, ready for the step, and the most serious thing it found.
async fn ask(
    ctx: &dyn RunContext,
    state: &GeointState,
    toolbox: Option<&ToolBox>,
    results: &[ToolResult],
    limits: &Limits,
    at: usize,
    candidate: &CandidateView,
) -> Result<(Map<String, Value>, &'static str), AdapterError> {
    let subject = state.investigation.subject_sha256.as_str();
    let llm = ctx.llm()?;
    let video = match state.investigation.subject_kind.as_str() {
        "video" => Video::read(ctx, subject, results, limits.listen_s(ctx).await?).await?,
        _ => None,
    };
    let images = limits.images_for(llm.input_chars().await?, video.is_some());
    let pictures = match &video {
        Some(video) => video.gather_for_challenge(ctx, state, results, images).await?,
        None => pictures::gather(ctx, subject, results, images).await?,
    };
    let refs = Refs { state };
    let labels = pictures::labels(subject, results);
    let mut room = Room::of(limits.chars, llm.input_chars().await?, pictures.len());
    let shown: Vec<&str> = pictures.iter().map(|p| p.label.as_str()).collect();
    let name = format!("K{}", at + 1);
    let why = one_line(&candidate.reasoning, 4000);
    let about = format!(
        "{name}: {}\nWhy it was proposed: {}",
        one_line(&candidate.label, 300),
        if why.is_empty() { "(no reason given)" } else { &why }
    );
    // A conversation names the subject by its hash like any picture; here it is `subject`.
    let named = pictures::label(subject, "");
    let ours = |text: String| text.replace(&named, pictures::SUBJECT);
    let investigation =
        ours(briefing::investigation(&refs, toolbox, limits.about(video.as_ref(), &pictures)));
    let values = BTreeMap::from([
        ("candidate".to_owned(), room.take(&ours(defuse(&about)))),
        ("investigation".to_owned(), room.take(&investigation)),
        (
            "results".to_owned(),
            room.take(&briefing::results(&[], results, subject, &pictures, &labels, None)),
        ),
        ("name".to_owned(), name),
        ("pictures".to_owned(), shown.join(", ")),
    ]);
    let version = crate::version(ctx, "challenge_version")?;
    let parts = pictures.iter().map(|p| LlmImage { label: p.label.clone(), data: p.data.clone() }).collect();
    let parts = (parts, video.as_ref().map(Video::sounds).unwrap_or_default());
    let reply =
        structured_with_sound::<ChallengeReply>(llm, "geolocate_challenge", parts, version, values).await?;

    let mut notes = Notes::default();
    let found = read(&reply.data.contradictions, &refs, &pictures, &mut notes);
    if !notes.0.is_empty() {
        ctx.log().warning("geolocate.challenge_dropped", &[("items", json!(notes.0))]);
    }
    let penalty = found.iter().map(Contradiction::weight).sum::<f64>().min(MAX_PENALTY);
    let against: Vec<Value> =
        found.iter().map(|c| json!({"clue_ids": c.clue_ids, "weight": c.weight()})).collect();
    let mut payload: Map<String, Value> = [
        ("assessment", json!(clip(reply.data.assessment.trim(), 4000))),
        ("contradictions", json!(found)),
        ("penalty", json!((penalty * 1e6).round() / 1e6)),
        ("dropped", json!(notes.0)),
        ("ai", json!(reply.provenance)),
        ("solver", json!({"challenges": [{"candidate_id": candidate.id, "contradictions": against}]})),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    if let Some(text) = thinking(&reply.thinking) {
        payload.insert("thinking".to_owned(), json!(text));
    }
    let worst =
        SEVERITIES.iter().rev().map(|(name, _)| *name).find(|s| found.iter().any(|c| c.severity == *s));
    Ok((payload, worst.unwrap_or("weak")))
}

/// Challenges the best candidate, and then each one that takes the lead from it, until the leader was
/// already challenged on the same basis. Returns the first that was. Never fails for the model's sake:
/// the shortlist stands without a challenge.
///
/// `toolbox` is what a round has left. Without one it is a session that asks: what the challenge finds
/// goes back into the conversation, so it gets no text from outside either ([`session::own_words`]),
/// and a finding that isn't weak ends the pass, because the model answers it before anything else.
pub(crate) async fn run(
    ctx: &dyn RunContext,
    investigation_id: &str,
    round: i64,
    toolbox: Option<&ToolBox>,
    limits: &Limits,
) -> Result<Option<String>, AdapterError> {
    if !limits.challenge {
        return Ok(None);
    }
    let mut left = toolbox.cloned();
    let mut done: Vec<String> = Vec::new();
    while left.as_ref().is_none_or(|t| t.input_tokens_left > 0) {
        let state = ctx.read_geoint(investigation_id, crate::MAX_STEPS).await?;
        let Some((at, candidate)) = top(&state) else { break };
        let basis = basis(&state, candidate);
        let so_far = state.steps.iter().filter(|s| is_challenge(s) && in_round(s, round)).count();
        if so_far >= MAX_CHALLENGES
            || done.contains(&candidate.id)
            || asked(&state, round, &candidate.id, &basis)
        {
            break;
        }
        let Some(found) = one(ctx, &state, at, &basis, round, left.as_ref(), limits).await? else { break };
        done.push(candidate.id.clone());
        if left.is_none() && found != "weak" {
            break;
        }
        if left.is_some() {
            left = Some(ctx.geoint()?.tools(investigation_id).await?);
        }
    }
    Ok(done.into_iter().next())
}

/// Challenges one candidate and writes the step. Returns the most serious thing it found (`weak` when
/// it found nothing), or None when the call failed or the run was cancelled.
async fn one(
    ctx: &dyn RunContext,
    state: &GeointState,
    at: usize,
    basis: &str,
    round: i64,
    toolbox: Option<&ToolBox>,
    limits: &Limits,
) -> Result<Option<&'static str>, AdapterError> {
    let candidate = &state.candidates[at];
    let (mut results, fresh) = crate::tool_results(&state.steps);
    results.extend(fresh);
    ctx.progress(75.0, "asking what speaks against the best candidate").await?;
    let answer = if toolbox.is_some() {
        ask(ctx, state, toolbox, &results, limits, at, candidate).await
    } else {
        let (own, results) = session::own_words(state, results);
        ask(ctx, &own, toolbox, &results, limits, at, &own.candidates[at]).await
    };
    if ctx.cancelled().is_set() {
        return Ok(None);
    }
    let (mut payload, worst) = match answer {
        Ok((payload, worst)) => (payload, Some(worst)),
        Err(e) => {
            ctx.log().warning("geolocate.challenge_failed", &[("error", json!(e.message))]);
            (Map::from_iter([("error".to_owned(), json!(one_line(&e.message, 500)))]), None)
        }
    };
    for (key, value) in [
        ("event", json!("challenge")),
        ("round", json!(round)),
        ("candidate_id", json!(candidate.id)),
        ("basis", json!(basis)),
    ] {
        payload.insert(key.to_owned(), value);
    }
    ctx.geoint()?.add_step(&state.investigation.id, StepKind::Runtime, payload).await?;
    Ok(worst)
}
