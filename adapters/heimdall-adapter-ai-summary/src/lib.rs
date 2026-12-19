//! `ai_summary` (M2.10, card A20; AI-003, AI-002): a summary of what a case has established so far,
//! on demand. Port of `backend/heimdall/adapters/ai_summary/`.
//!
//! The case's live graph and notes (`ctx.read_case`: AI proposals and retracted values left out)
//! become a numbered case file (`case_kit::briefing`). The case's LLM (`ctx.llm`, under its
//! `llm_policy`) reads it with the versioned prompt `case_summary` and returns sections of points,
//! each citing the facts and notes behind it. A point whose citations the case file doesn't hold is
//! dropped, so every point kept traces to its statements and their evidence items (AI-002). The
//! summary is the run's result ([`CaseSummary`]); it states nothing in the graph.

pub mod summary;

use std::collections::BTreeMap;
use std::sync::LazyLock;

use async_trait::async_trait;
use heimdall_adapter_sdk::case_kit::{CaseInput, briefing, context, room};
use heimdall_adapter_sdk::pystr;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterMeta, ReadCase, RunContext, RunSummary, emit_result, structured,
};
use serde_json::{Value, json};

pub use summary::{CaseSummary, DraftPoint, DraftSection, SummaryDraft, SummaryPoint, SummarySection, build};

/// The manifest, as the reference's `adapter.toml` (a copy of it; the catalogue's parity test
/// checks it against the reference's).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("ai_summary's adapter.toml is valid")
});

/// The prompt file the model reads (`case_summary.vN.md`).
pub const PROMPT: &str = "case_summary";

/// What the catalogue holds.
pub fn adapter() -> AiSummary {
    AiSummary
}

/// The reference raises an exception it doesn't catch: the runner records it as `InternalError`
/// with this message, which is what a panic in an adapter task stands for (`heimdall-jobs`).
#[allow(clippy::panic)]
fn crash(message: String) -> ! {
    panic!("{message}")
}

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// Python's truth value of a config value.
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

/// `int(text)` for a string: whitespace around (Unicode's White_Space, which `int()` skips; not the
/// wider `str.strip` set), a sign, digits (any `\d`) with single
/// underscores between them. None where `int()` raises `ValueError`.
fn int_text(text: &str) -> Option<i128> {
    let stripped = text.trim_matches(char::is_whitespace);
    let (negative, unsigned) = match stripped.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, stripped.strip_prefix('+').unwrap_or(stripped)),
    };
    if unsigned.is_empty() || unsigned.starts_with('_') || unsigned.ends_with('_') || unsigned.contains("__")
    {
        return None;
    }
    let digits: String = unsigned.chars().filter(|c| *c != '_').collect();
    let value = i128::from(pystr::parse_digits(&digits)?);
    Some(if negative { -value } else { value })
}

/// `int(value)` for a config value, as an `i64` (Python's ints have no bound: beyond 64 bits is a
/// crash here). Anything `int()` refuses is the reference's unexpected exception.
pub fn py_int(value: &Value) -> i64 {
    let wide: i128 = match value {
        Value::Bool(b) => i128::from(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i128::from(i)
            } else if let Some(u) = n.as_u64() {
                i128::from(u)
            } else {
                let f = n.as_f64().unwrap_or(f64::NAN);
                if f.is_nan() {
                    crash("ValueError: cannot convert float NaN to integer".to_owned());
                }
                if f.is_infinite() {
                    crash("OverflowError: cannot convert float infinity to integer".to_owned());
                }
                // `int()` truncates toward zero; past i128 the 64-bit check below fails anyway.
                #[allow(clippy::cast_possible_truncation)]
                let whole = f.trunc() as i128;
                whole
            }
        }
        Value::String(text) => int_text(text).unwrap_or_else(|| {
            crash(format!("ValueError: invalid literal for int() with base 10: {}", pystr::repr(text)))
        }),
        other => crash(format!(
            "TypeError: int() argument must be a string, a bytes-like object or a real number, not '{}'",
            type_name(other)
        )),
    };
    i64::try_from(wide).unwrap_or_else(|_| crash(format!("OverflowError: {wide} is beyond 64 bits")))
}

/// `int(cfg[key])`.
fn config_int(ctx: &dyn RunContext, key: &str) -> i64 {
    match ctx.config().get(key) {
        Some(value) => py_int(value),
        None => crash(format!("KeyError: {}", pystr::repr(key))),
    }
}

/// `int(cfg.get("prompt_version") or 0) or None`.
fn prompt_version(ctx: &dyn RunContext) -> Option<i64> {
    let version = match ctx.config().get("prompt_version") {
        Some(value) if truthy(value) => py_int(value),
        _ => 0,
    };
    (version != 0).then_some(version)
}

/// The adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct AiSummary;

#[async_trait]
impl Adapter for AiSummary {
    type Input = CaseInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: CaseInput) -> Result<RunSummary, AdapterError> {
        let version = prompt_version(ctx);
        ctx.progress(5.0, "Reading the case").await?;
        let options = ReadCase {
            max_entities: config_int(ctx, "max_entities"),
            max_statements: config_int(ctx, "max_statements"),
            max_notes: config_int(ctx, "max_notes"),
            note_chars: config_int(ctx, "note_chars"),
            pivots: false,
        };
        let findings = ctx.read_case(options).await?;
        // Fails here when the case's policy allows no model; a local model may take less (ADR-0026).
        let max_chars = config_int(ctx, "max_chars");
        let llm = ctx.llm()?;
        let size = room(max_chars, llm.input_chars().await?, &findings, &input.focus);
        // A negative room shows nothing, as 0 does.
        let b = briefing(&findings, usize::try_from(size).unwrap_or(0), false);
        if b.empty() {
            return Err(AdapterError::invalid_input(
                "the case has nothing in its graph or notes to summarise yet",
            ));
        }
        let hosted = llm.hosted().await?;
        ctx.log().info(
            "summary.start",
            &[
                ("entities", json!(b.entities)),
                ("notes", json!(b.notes)),
                ("chars", json!(pystr::len(&b.text))),
                ("hosted", json!(hosted)),
            ],
        );
        ctx.progress(20.0, &format!("Summarising {} entities and {} notes", b.entities, b.notes)).await?;
        let case = context(&findings, &input.focus);
        let values = BTreeMap::from([
            ("briefing".to_owned(), b.text.clone()),
            ("title".to_owned(), case.title),
            ("brief".to_owned(), case.brief),
            ("focus".to_owned(), case.focus),
        ]);
        let reply = structured::<SummaryDraft>(llm, PROMPT, Vec::new(), version, values).await?;
        if ctx.cancelled().is_set() {
            return Ok(RunSummary { message: "cancelled".to_owned(), ..RunSummary::default() });
        }
        let summary = build(
            &reply.data,
            &b,
            &reply.provenance,
            findings.entities_total,
            findings.notes_total,
            &input.focus,
        );
        if !summary.dropped.is_empty() {
            let first: Vec<&String> = summary.dropped.iter().take(5).collect();
            ctx.log().warning(
                "summary.dropped",
                &[("count", json!(summary.dropped.len())), ("first", json!(first))],
            );
        }
        emit_result(ctx, &summary).await?;
        let n = summary.points();
        Ok(RunSummary {
            message: format!("Summary with {n} cited {}", if n == 1 { "point" } else { "points" }),
            results: 1,
            ..RunSummary::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn int_text_reads_as_int_does() {
        assert_eq!(int_text(" 12 "), Some(12));
        assert_eq!(int_text("-1_000"), Some(-1000));
        assert_eq!(int_text("+٣"), Some(3));
        assert_eq!(int_text("1__0"), None);
        assert_eq!(int_text("_1"), None);
        assert_eq!(int_text("1.5"), None);
        assert_eq!(int_text(""), None);
        assert_eq!(int_text("\x1c6"), None);
    }

    #[test]
    fn falsy_versions_are_the_latest() {
        for v in [json!(null), json!(0), json!(0.0), json!(""), json!(false), json!([])] {
            assert!(!truthy(&v), "{v}");
        }
        assert!(truthy(&json!("0")));
    }
}
