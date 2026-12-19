//! `ai_suggest` (M2.10, AI-004, AI-002; card A21): the next adapter runs worth starting in a case.
//! Port of `backend/heimdall/adapters/ai_suggest/`.
//!
//! The runs on offer are the case's pivots (GRAPH-007) that are enabled and haven't run in the case
//! yet (`ctx.read_case` with pivots): the model only chooses among them and says why, citing the
//! facts behind each choice. It can't invent a run: a choice the case file doesn't offer is dropped.
//! Each suggestion carries the adapter and the job input that starts it, so the operator launches it
//! in one click (`POST /cases/{id}/jobs` as is). With nothing on offer, the model isn't asked.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

use async_trait::async_trait;
use heimdall_adapter_sdk::case_kit::{self, Briefing, CaseCitation, CaseInput, MAX_REF};
use heimdall_adapter_sdk::context::{ReadCase, StructuredOutput, structured};
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterMeta, RunContext, RunSummary, emit_result, pystr};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// The manifest, as the reference's `adapter.toml` (a copy of it; the catalogue's parity test
/// checks it against the reference's).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("ai_suggest's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> AiSuggest {
    AiSuggest
}

/// Characters of a suggestion's `why` kept.
pub const MAX_WHY: usize = 1000;
/// Entries of `dropped` kept.
pub const MAX_DROPPED: usize = 50;

// ---------- the model's output (structured output, ADR-0010) ----------

/// One choice of the model: a run reference (`P3`), why, and the fact references behind it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftSuggestion {
    pub option: String,
    pub why: String,
    pub facts: Vec<String>,
}

/// The model's answer to `suggest_pivots`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuggestionDraft {
    pub suggestions: Vec<DraftSuggestion>,
}

impl StructuredOutput for SuggestionDraft {
    const NAME: &'static str = "SuggestionDraft";

    fn json_schema() -> Value {
        json!({
            "$defs": {
                "DraftSuggestion": {
                    "properties": {
                        "option": {"title": "Option", "type": "string"},
                        "why": {"title": "Why", "type": "string"},
                        "facts": {"items": {"type": "string"}, "title": "Facts", "type": "array"}
                    },
                    "required": ["option", "why", "facts"],
                    "title": "DraftSuggestion",
                    "type": "object"
                }
            },
            "properties": {
                "suggestions": {
                    "items": {"$ref": "#/$defs/DraftSuggestion"},
                    "title": "Suggestions",
                    "type": "array"
                }
            },
            "required": ["suggestions"],
            "title": "SuggestionDraft",
            "type": "object"
        })
    }
}

// ---------- the result ----------

/// A run worth starting, with the job input that starts it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Suggestion {
    pub adapter: String,
    pub title: String,
    pub kind: String,
    pub value: String,
    /// The job input that starts it.
    pub input: Map<String, Value>,
    pub entity_id: String,
    pub caption: Option<String>,
    pub noisy: bool,
    pub why: String,
    pub citations: Vec<CaseCitation>,
}

/// The result (`PivotSuggestions`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PivotSuggestions {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub prompt: Option<String>,
    pub focus: String,
    /// Runs on offer the model chose from.
    pub options: usize,
    pub entities: usize,
    pub entities_total: i64,
    pub notes: usize,
    pub notes_total: i64,
    pub truncated: bool,
    pub suggestions: Vec<Suggestion>,
    pub dropped: Vec<String>,
}

// ---------- config values, read as the reference reads them ----------

/// A config value: what `cfg[name]` holds. A missing key is the reference's uncaught `KeyError`.
fn cfg<'a>(config: &'a Map<String, Value>, name: &str) -> &'a Value {
    config.get(name).unwrap_or_else(|| panic!("KeyError: '{name}'"))
}

/// Python's truth value of a JSON value.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// `int(value)` for a config value; what Python refuses is its uncaught error. Ints beyond an i64
/// are refused here (Python has no bound).
pub fn py_int(value: &Value) -> i64 {
    match value {
        Value::Bool(b) => i64::from(*b),
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => i,
            #[allow(clippy::cast_possible_truncation)] // checked to fit just before
            (None, Some(f)) if f.is_finite() && f.abs() < 9.2e18 => f.trunc() as i64,
            _ => panic!("OverflowError: int too large for this port: {n}"),
        },
        Value::String(text) => parse_int(text).unwrap_or_else(|| {
            panic!("ValueError: invalid literal for int() with base 10: {}", pystr::repr(text))
        }),
        other => panic!("TypeError: int() argument must be a string or a number, not {other}"),
    }
}

/// `int(text)`: whitespace around, a sign, Unicode decimal digits, single underscores between
/// digits. None where Python raises `ValueError` (and beyond an i64).
fn parse_int(text: &str) -> Option<i64> {
    let text = pystr::strip(text);
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let mut value: i64 = 0;
    let mut previous_digit = false;
    let mut any = false;
    let mut chars = digits.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '_' {
            if !previous_digit || !chars.peek().is_some_and(|n| pystr::digit_value(*n).is_some()) {
                return None;
            }
            previous_digit = false;
            continue;
        }
        let d = pystr::digit_value(c)?;
        value = value.checked_mul(10)?.checked_add(i64::from(d))?;
        previous_digit = true;
        any = true;
    }
    if !any {
        return None;
    }
    Some(if negative { -value } else { value })
}

/// `int(cfg.get("prompt_version") or 0) or None`: the prompt version, None for the latest.
pub fn prompt_version(config: &Map<String, Value>) -> Option<i64> {
    let version = match config.get("prompt_version") {
        Some(v) if truthy(v) => py_int(v),
        _ => 0,
    };
    (version != 0).then_some(version)
}

// ---------- the adapter ----------

/// The adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct AiSuggest;

#[async_trait]
impl Adapter for AiSuggest {
    type Input = CaseInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: CaseInput) -> Result<RunSummary, AdapterError> {
        let config = ctx.config();
        let version = prompt_version(config);
        let limit = py_int(cfg(config, "max_suggestions"));
        ctx.progress(5.0, "Reading the case").await?;
        let read = ReadCase {
            max_entities: py_int(cfg(config, "max_entities")),
            max_statements: py_int(cfg(config, "max_statements")),
            max_notes: py_int(cfg(config, "max_notes")),
            note_chars: py_int(cfg(config, "note_chars")),
            pivots: true,
        };
        let findings = ctx.read_case(read).await?;
        // Fails here when the case's policy allows no model; a local model may take less (ADR-0026).
        let max_chars = py_int(cfg(config, "max_chars"));
        let llm = ctx.llm()?;
        let size = case_kit::room(max_chars, llm.input_chars().await?, &findings, &input.focus);
        let b = case_kit::briefing(&findings, usize::try_from(size).unwrap_or(0), true);
        let mut result = PivotSuggestions {
            provider: None,
            model: None,
            prompt: None,
            focus: pystr::strip(&input.focus).to_owned(),
            options: b.options.len(),
            entities: b.entities,
            entities_total: findings.entities_total,
            notes: b.notes,
            notes_total: findings.notes_total,
            truncated: b.truncated,
            suggestions: Vec::new(),
            dropped: Vec::new(),
        };
        if b.options.is_empty() {
            emit_result(ctx, &result).await?;
            return Ok(RunSummary {
                message: "Nothing left to suggest: every pivot has run or is off".to_owned(),
                results: 1,
                ..RunSummary::default()
            });
        }
        let hosted = llm.hosted().await?;
        ctx.log().info(
            "suggest.start",
            &[
                ("options", json!(b.options.len())),
                ("entities", json!(b.entities)),
                ("hosted", json!(hosted)),
            ],
        );
        ctx.progress(20.0, &format!("Weighing {} possible runs", b.options.len())).await?;
        let context = case_kit::context(&findings, &input.focus);
        let values = BTreeMap::from([
            ("briefing".to_owned(), b.text.clone()),
            ("max_suggestions".to_owned(), limit.to_string()),
            ("title".to_owned(), context.title),
            ("brief".to_owned(), context.brief),
            ("focus".to_owned(), context.focus),
        ]);
        let reply = structured::<SuggestionDraft>(llm, "suggest_pivots", Vec::new(), version, values).await?;
        if ctx.cancelled().is_set() {
            return Ok(RunSummary { message: "cancelled".to_owned(), ..RunSummary::default() });
        }
        let (suggestions, dropped) = choose(&reply.data, &b, limit);
        if !dropped.is_empty() {
            let first: Vec<&String> = dropped.iter().take(5).collect();
            ctx.log().warning("suggest.dropped", &[("count", json!(dropped.len())), ("first", json!(first))]);
        }
        let n = suggestions.len();
        result.provider = reply.provenance.get("provider").cloned();
        result.model = reply.provenance.get("model").cloned();
        result.prompt = reply.provenance.get("prompt").cloned();
        result.suggestions = suggestions;
        result.dropped = dropped;
        emit_result(ctx, &result).await?;
        Ok(RunSummary {
            message: format!("{n} next {} suggested", if n == 1 { "step" } else { "steps" }),
            results: 1,
            ..RunSummary::default()
        })
    }
}

/// `choose`: the model's choices that name a run on offer, best first, each once, at most `limit`;
/// and what was dropped (at most [`MAX_DROPPED`] entries), with why.
pub fn choose(draft: &SuggestionDraft, b: &Briefing, limit: i64) -> (Vec<Suggestion>, Vec<String>) {
    let mut out: Vec<Suggestion> = Vec::new();
    let mut dropped: Vec<String> = Vec::new();
    let mut taken: HashSet<String> = HashSet::new();
    // `{c.entity_id: c.caption for c in b.facts.values() if c.entity_id}`: the last fact wins.
    let mut captions: HashMap<&str, Option<&str>> = HashMap::new();
    for c in &b.facts {
        if let Some(id) = c.entity_id.as_deref().filter(|id| !id.is_empty()) {
            captions.insert(id, c.caption.as_deref());
        }
    }
    for s in &draft.suggestions {
        let reference = pystr::strip_chars(pystr::strip(&s.option), "[]").to_uppercase();
        let Some(option) = b.option(&reference) else {
            dropped.push(format!("{}: not a run on offer", case_kit::short(&s.option, MAX_REF)));
            continue;
        };
        if taken.contains(&reference) {
            continue;
        }
        if i64::try_from(out.len()).unwrap_or(i64::MAX) >= limit {
            dropped.push(format!("{reference}: more than {limit} suggestions"));
            continue;
        }
        let (citations, unknown) = case_kit::cite(b, &s.facts);
        if !unknown.is_empty() {
            dropped.push(format!("{reference}: unknown references {} left out", unknown.join(", ")));
        }
        out.push(Suggestion {
            adapter: option.adapter.clone(),
            title: option.title.clone(),
            kind: option.kind.clone(),
            value: option.value.clone(),
            input: option.input.clone(),
            entity_id: option.entity_id.clone(),
            caption: captions.get(option.entity_id.as_str()).copied().flatten().map(str::to_owned),
            noisy: option.noisy,
            why: pystr::prefix(pystr::strip(&s.why), MAX_WHY).to_owned(),
            citations,
        });
        taken.insert(reference);
    }
    dropped.truncate(MAX_DROPPED);
    (out, dropped)
}

#[cfg(test)]
mod tests {
    use heimdall_adapter_sdk::context::result_kind;

    use super::*;

    #[test]
    fn the_manifest_reads() {
        assert_eq!(adapter().meta().name, "ai_suggest");
        assert_eq!(result_kind::<PivotSuggestions>(), "PivotSuggestions");
    }

    #[test]
    fn prompt_version_is_none_for_falsy_and_zero() {
        for (raw, want) in [
            (json!(0), None),
            (json!(""), None),
            (json!("0"), None),
            (json!(null), None),
            (json!(false), None),
            (json!(2), Some(2)),
            (json!(" 3 "), Some(3)),
            (json!(1.9), Some(1)),
        ] {
            let config = Map::from_iter([("prompt_version".to_owned(), raw.clone())]);
            assert_eq!(prompt_version(&config), want, "{raw}");
        }
        assert_eq!(prompt_version(&Map::new()), None);
    }

    #[test]
    fn ints_read_as_python_reads_them() {
        assert_eq!(parse_int(" -1_0 "), Some(-10));
        assert_eq!(parse_int("٣"), Some(3));
        assert_eq!(parse_int("1__0"), None);
        assert_eq!(parse_int("_1"), None);
        assert_eq!(parse_int("1.0"), None);
    }
}
