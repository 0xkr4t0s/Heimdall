//! `demo_geolocate`: a scripted geolocation agent (MG.7a; 13 §4, §6; card A18). Port of
//! `backend/heimdall/adapters/demo_geolocate/`.
//!
//! One run is one round, as the agent runtime starts it: input `{investigation_id, round}`. It plays
//! the round's entry of its script the way a real agent round works: read the investigation and the
//! last round's tool results (`ctx.read_geoint`), look at the tools on offer (`ctx.geoint().tools`),
//! write a trail step, clues and candidates, report tokens, and end the round with tool calls or
//! `done` (`finish_round`). It calls no model and nothing outside. Point the runtime at it with
//! `HEIMDALL_GEOINT__AGENT_ADAPTER=demo_geolocate`.

pub mod script;

use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, InputError, RunContext, RunSummary, emit_result,
};
use heimdall_geoint_types::{StepKind, ToolRequest, Usage, lax, tool_results};
use serde::Serialize;
use serde_json::{Map, Value, json};

pub use script::{RoundScript, default_script, fill, parse_script};

/// The manifest, as the reference's `adapter.toml` (a copy of it; the catalogue's parity test
/// checks it against the reference's).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("demo_geolocate's adapter.toml is valid")
});

/// The provenance of what a scripted round writes (`AI`).
pub fn ai() -> BTreeMap<String, String> {
    [("provider", "script"), ("model", "demo_geolocate"), ("prompt", "demo_script.v1")]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

/// How many trail steps a round reads (`read_geoint`'s default).
const MAX_STEPS: i64 = 200;

/// What the catalogue holds: the adapter, reading its script from the `script` config.
pub fn adapter() -> DemoGeolocate {
    DemoGeolocate::default()
}

const ID_PATTERN_MSG: &str = "String should match pattern '^[0-9A-HJKMNP-TV-Z]{26}$'";

/// What the agent runtime gives every round (`RoundInput`, 13 §4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoundInput {
    /// A ULID.
    pub investigation_id: String,
    /// 1 or more.
    pub round: i64,
}

fn is_ulid(text: &str) -> bool {
    text.chars().count() == 26
        && text
            .chars()
            .all(|c| c.is_ascii_digit() || (c.is_ascii_uppercase() && !matches!(c, 'I' | 'L' | 'O' | 'U')))
}

impl AdapterInput for RoundInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of RoundInput",
            )]);
        };
        let mut errors = Vec::new();
        let investigation_id = match object.get("investigation_id") {
            None => {
                errors.push(InputError::at("investigation_id", "Field required"));
                None
            }
            Some(Value::String(text)) if is_ulid(text) => Some(text.clone()),
            Some(Value::String(_)) => {
                errors.push(InputError::at("investigation_id", ID_PATTERN_MSG));
                None
            }
            Some(_) => {
                errors.push(InputError::at("investigation_id", "Input should be a valid string"));
                None
            }
        };
        let round = match object.get("round") {
            None => {
                errors.push(InputError::at("round", "Field required"));
                None
            }
            Some(value) => match lax::int(value) {
                Ok(n) if n >= 1 => Some(n),
                Ok(_) => {
                    errors.push(InputError::at("round", "Input should be greater than or equal to 1"));
                    None
                }
                Err(msg) => {
                    errors.push(InputError::at("round", msg));
                    None
                }
            },
        };
        match (investigation_id, round) {
            (Some(investigation_id), Some(round)) if errors.is_empty() => {
                Ok(Self { investigation_id, round })
            }
            _ => Err(errors),
        }
    }

    fn dump(&self) -> Option<Value> {
        Some(json!({"investigation_id": self.investigation_id, "round": self.round}))
    }

    fn json_schema() -> Value {
        json!({
            "description": "What the agent runtime gives every round (13 \u{a7}4).",
            "properties": {
                "investigation_id": {
                    "pattern": "^[0-9A-HJKMNP-TV-Z]{26}$",
                    "title": "Investigation Id",
                    "type": "string",
                },
                "round": {"minimum": 1, "title": "Round", "type": "integer"},
            },
            "required": ["investigation_id", "round"],
            "title": "RoundInput",
            "type": "object",
        })
    }
}

/// What one round reports (`DemoRound`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DemoRound {
    pub round: i64,
    pub clues: i64,
    pub candidates: i64,
    pub tool_calls: i64,
    pub done: Option<String>,
}

fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// The adapter. `script` set is what the reference's `DemoGeolocate(script)` is (tests); unset,
/// each run reads the `script` config.
#[derive(Debug, Clone, Default)]
pub struct DemoGeolocate {
    script: Option<Vec<RoundScript>>,
}

impl DemoGeolocate {
    /// The adapter playing `script` whatever the config says.
    pub fn with_script(script: Vec<RoundScript>) -> Self {
        Self { script: Some(script) }
    }
}

#[async_trait]
impl Adapter for DemoGeolocate {
    type Input = RoundInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: RoundInput) -> Result<RunSummary, AdapterError> {
        let script = match &self.script {
            Some(script) => script.clone(),
            None => parse_script(ctx.config().get("script"))?,
        };
        let inv = input.investigation_id.as_str();
        let g = ctx.geoint()?;
        let state = ctx.read_geoint(inv, MAX_STEPS).await?;
        let tool_box = g.tools(inv).await?;
        let previous = match tool_results(&state.steps, Some(input.round - 1)) {
            Ok(previous) => previous,
            // A payload that isn't a ToolResult raises pydantic's ValidationError, which the
            // reference doesn't catch.
            Err(e) => panic!("ValidationError: 1 validation error for ToolResult: {e}"),
        };
        let kind = if input.round == 1 { StepKind::Triage } else { StepKind::Round };
        let step = |note: &str| {
            let mut payload = Map::new();
            payload.insert("n".to_owned(), json!(input.round));
            payload.insert("note".to_owned(), json!(note));
            payload.insert(
                "tools_on_offer".to_owned(),
                Value::Array(tool_box.tools.iter().map(|t| json!(t.tool)).collect()),
            );
            payload.insert(
                "tool_results".to_owned(),
                Value::Array(
                    previous
                        .iter()
                        .map(|r| json!({"call_id": r.call_id, "tool": r.tool, "status": r.status.as_str()}))
                        .collect(),
                ),
            );
            payload
        };
        let round_index = usize::try_from(input.round - 1).unwrap_or(usize::MAX);
        let Some(r) = script.get(round_index) else {
            let why = "the script has no more rounds";
            g.add_step(inv, kind, step(why)).await?;
            g.finish_round(inv, Vec::new(), Some(why.to_owned())).await?;
            emit_result(
                ctx,
                &DemoRound { round: input.round, done: Some(why.to_owned()), ..DemoRound::default() },
            )
            .await?;
            return Ok(RunSummary {
                message: format!("round {}: {why}", input.round),
                results: 1,
                ..RunSummary::default()
            });
        };
        g.add_step(inv, kind, step(&r.note)).await?;
        // `if r.fail:` — an empty message fails nothing.
        if let Some(fail) = &r.fail
            && !fail.is_empty()
        {
            return Err(AdapterError::parse_error(fail.clone()));
        }
        let clue_ids =
            if r.clues.is_empty() { Vec::new() } else { g.add_clues(inv, r.clues.clone(), &ai()).await? };
        if !r.candidates.is_empty() {
            let candidates = r
                .candidates
                .iter()
                .map(|c| {
                    let mut c = c.clone();
                    if c.supports == [script::CLUES] {
                        c.supports.clone_from(&clue_ids);
                    }
                    c
                })
                .collect();
            g.add_candidates(inv, candidates, &ai()).await?;
        }
        if r.input_tokens != 0 {
            let used = Usage { input_tokens: r.input_tokens, ..Usage::default() };
            g.update(inv, None, None, Some(used)).await?;
        }
        if r.wait_s != 0.0 {
            // `asyncio.wait_for(ctx.cancelled.wait(), timeout=wait_s)`, its timeout suppressed.
            let _ = tokio::time::timeout(Duration::from_secs_f64(r.wait_s), ctx.cancelled().wait()).await;
        }
        if ctx.cancelled().is_set() {
            return Ok(RunSummary {
                message: format!("round {}: cancelled", input.round),
                ..RunSummary::default()
            });
        }
        let last_evidence =
            previous.iter().rev().find_map(|res| res.evidence.iter().next_back()).map(|e| e.sha256.clone());
        let subject = state.investigation.subject_sha256.as_str();
        let calls = r
            .tools
            .iter()
            .map(|t| {
                let input = match fill(&Value::Object(t.input.clone()), subject, last_evidence.as_deref())? {
                    Value::Object(map) => map,
                    _ => Map::new(),
                };
                Ok(ToolRequest { tool: t.tool.clone(), input, reason: t.reason.clone() })
            })
            .collect::<Result<Vec<_>, AdapterError>>()?;
        let n = calls.len();
        g.finish_round(inv, calls, r.done.clone()).await?;
        let out = DemoRound {
            round: input.round,
            clues: count(r.clues.len()),
            candidates: count(r.candidates.len()),
            tool_calls: count(n),
            done: r.done.clone(),
        };
        emit_result(ctx, &out).await?;
        Ok(RunSummary {
            message: format!("round {}: {n} tool calls", input.round),
            results: 1,
            ..RunSummary::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_reads() {
        assert_eq!(Adapter::meta(&adapter()).name, "demo_geolocate");
    }

    #[test]
    fn ulids_are_crockford_upper_case() {
        assert!(is_ulid("01ARZ3NDEKTSV4RRFFQ69G5FAV"));
        assert!(!is_ulid("01ARZ3NDEKTSV4RRFFQ69G5FAI"));
        assert!(!is_ulid("01arz3ndektsv4rrffq69g5fav"));
        assert!(!is_ulid("01ARZ3NDEKTSV4RRFFQ69G5FA"));
    }
}
