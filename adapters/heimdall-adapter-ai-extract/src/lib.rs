//! `ai_extract` (M2.7, AI-001, AI-002; card A19): people, organisations, accounts, domains and the
//! links between them in the text of an evidence item, as proposals the operator accepts, edits or
//! rejects. Port of `backend/heimdall/adapters/ai_extract/`.
//!
//! The text is the item's own (the same text global search indexes, [`text::searchable_text`]):
//! OCR output, transcripts, a captured page's visible text, an uploaded or note text. It goes to
//! the case's LLM (`ctx.llm`, which applies the case's `llm_policy`) in chunks, with the versioned
//! prompt `extract_entities`. Every value must quote the passage it comes from; a value whose quote
//! isn't in the text is dropped, and each kept one is stored with its passage's offsets in the text
//! and the model and prompt version (AI-002). The statements are `ai` proposals: nothing reaches
//! the graph until the operator accepts it.
//!
//! [`text`] and [`html`] are copies of `heimdall-evidence`'s search-text reader, which an adapter
//! crate may not depend on (02 §5.1); a test keeps them equal to the originals.

pub mod html;
pub mod parse;
pub mod pycase;
mod pystr;
pub mod text;

use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use async_trait::async_trait;
use heimdall_adapter_sdk::context::{Citation, EmitOptions, structured};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, ErrorClass, InputError, RunContext, RunSummary,
    emit_result,
};
use heimdall_ftm::Props;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub use parse::{Extraction, Plan, Planned, chunks, describe_source, locate, plan, supports};

/// The manifest, as the reference's `adapter.toml` (a copy of it; the catalogue's parity test
/// checks it against the reference's).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("ai_extract's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> AiExtract {
    AiExtract
}

// ---------- the job input ----------

/// The job input (`ExtractInput`): a text item of the case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractInput {
    /// 64 lowercase hex digits.
    pub evidence_sha256: String,
}

const SHA_PATTERN: &str = "^[0-9a-f]{64}$";

impl AdapterInput for ExtractInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of ExtractInput",
            )]);
        };
        let field = "evidence_sha256";
        match object.get(field) {
            None => Err(vec![InputError::at(field, "Field required")]),
            Some(Value::String(sha)) => {
                let ok = sha.len() == 64 && sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
                if ok {
                    Ok(Self { evidence_sha256: sha.clone() })
                } else {
                    Err(vec![InputError::at(field, format!("String should match pattern '{SHA_PATTERN}'"))])
                }
            }
            Some(_) => Err(vec![InputError::at(field, "Input should be a valid string")]),
        }
    }

    fn dump(&self) -> Option<Value> {
        Some(json!({"evidence_sha256": self.evidence_sha256}))
    }

    fn json_schema() -> Value {
        json!({
            "properties": {
                "evidence_sha256": {
                    "description": "A text item of this case: OCR text, a transcript, a page capture or a note",
                    "pattern": SHA_PATTERN,
                    "title": "Text",
                    "type": "string"
                }
            },
            "required": ["evidence_sha256"],
            "title": "ExtractInput",
            "type": "object"
        })
    }
}

// ---------- the result ----------

/// One proposed entity, for the job view; the proposal shows the rest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractedItem {
    pub entity_id: String,
    pub entity_schema: String,
    /// The first name-like value.
    pub caption_hint: String,
    pub values: i64,
}

/// The result (`ExtractionResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractionResult {
    pub evidence_sha256: String,
    pub model: Option<String>,
    pub prompt: Option<String>,
    pub chunks: usize,
    /// Of the text that was read.
    pub chars: usize,
    /// The text was longer than `chunk_chars * max_chunks`.
    pub truncated: bool,
    pub entities: Vec<ExtractedItem>,
    /// Values and entities left out, and why.
    pub dropped: Vec<String>,
}

const NAME_PROPS: [&str; 5] = ["name", "username", "ipAddress", "full", "title"];

// ---------- config values, read as the reference reads them ----------

/// An exception the reference doesn't catch (a config value `int()` refuses, an evidence file that
/// can't be read): the run fails with its text, as the reference's does.
fn crash(message: String) -> ! {
    panic!("{message}")
}

/// `cfg[name]`: a missing key is the reference's uncaught `KeyError`.
fn cfg<'a>(config: &'a Map<String, Value>, name: &str) -> &'a Value {
    config.get(name).unwrap_or_else(|| crash(format!("KeyError: '{name}'")))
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

/// `int(value)` for a config value; what Python refuses is its uncaught error. Numbers beyond an
/// i64 are refused here (Python has no bound).
pub fn py_int(value: &Value) -> i64 {
    fn not(kind: &str) -> ! {
        crash(format!(
            "TypeError: int() argument must be a string, a bytes-like object or a real number, not '{kind}'"
        ))
    }
    match value {
        Value::Bool(b) => i64::from(*b),
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => i,
            #[allow(clippy::cast_possible_truncation)] // checked to fit just before
            (None, Some(f)) if f.is_finite() && f.abs() < 9.2e18 => f.trunc() as i64,
            _ => crash(format!("OverflowError: int too large for this port: {n}")),
        },
        Value::String(text) => parse_int(text).unwrap_or_else(|| {
            crash(format!(
                "ValueError: invalid literal for int() with base 10: {}",
                heimdall_adapter_sdk::pystr::repr(text)
            ))
        }),
        Value::Null => not("NoneType"),
        Value::Array(_) => not("list"),
        Value::Object(_) => not("dict"),
    }
}

/// `int(text)`: whitespace around (Unicode `White_Space`; unlike `str.strip()`, not U+001C to
/// U+001F), a sign, Unicode decimal digits, single underscores between digits. None where Python
/// raises `ValueError` (and beyond an i64).
fn parse_int(text: &str) -> Option<i64> {
    let text = text.trim();
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let digit = heimdall_adapter_sdk::pystr::digit_value;
    let mut value: i64 = 0;
    let mut previous_digit = false;
    let mut chars = digits.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '_' {
            if !previous_digit || !chars.peek().is_some_and(|next| digit(*next).is_some()) {
                return None;
            }
            previous_digit = false;
            continue;
        }
        value = value.checked_mul(10)?.checked_add(i64::from(digit(c)?))?;
        previous_digit = true;
    }
    previous_digit.then_some(if negative { -value } else { value })
}

/// `int(cfg.get("prompt_version") or 0) or None`: the prompt version, None for the latest.
pub fn prompt_version(config: &Map<String, Value>) -> Option<i64> {
    let version = match config.get("prompt_version") {
        Some(v) if truthy(v) => py_int(v),
        _ => 0,
    };
    (version != 0).then_some(version)
}

fn io_error_type(err: &std::io::Error) -> &'static str {
    match err.kind() {
        std::io::ErrorKind::NotFound => "FileNotFoundError",
        std::io::ErrorKind::PermissionDenied => "PermissionError",
        _ => "OSError",
    }
}

// ---------- the adapter ----------

/// The adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct AiExtract;

#[async_trait]
impl Adapter for AiExtract {
    type Input = ExtractInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: ExtractInput) -> Result<RunSummary, AdapterError> {
        let config = ctx.config();
        let size = py_int(cfg(config, "chunk_chars"));
        let limit = py_int(cfg(config, "max_chunks"));
        let version = prompt_version(config);
        let short: String = input.evidence_sha256.chars().take(12).collect();
        let Some(item) = ctx.read_evidence(&input.evidence_sha256).await? else {
            return Err(AdapterError::invalid_input(format!("no evidence {short}… in this case")));
        };
        let data = tokio::fs::read(&item.path)
            .await
            .unwrap_or_else(|err| crash(format!("{}: {err}", io_error_type(&err))));
        let mime = item.reference.mime.as_str();
        let Some(text) = text::searchable_text(mime, &data) else {
            return Err(AdapterError::invalid_input(format!(
                "evidence {short}… ({mime}) has no text to read"
            )));
        };

        let llm = ctx.llm()?;
        let hosted = llm.hosted().await?; // fails here when the case's policy allows no model
        let pieces = chunks(&text, size, limit);
        let read: usize = pieces.iter().map(|(_, piece)| piece.chars().count()).sum();
        let source =
            describe_source(mime, &item.origin, item.source_url.as_deref(), item.original_name.as_deref());
        ctx.log().info(
            "extract.start",
            &[("chunks", json!(pieces.len())), ("chars", json!(read)), ("hosted", json!(hosted))],
        );

        let mut extractions: Vec<(usize, &str, Extraction)> = Vec::new();
        let mut provenance: Option<BTreeMap<String, String>> = None;
        for (i, (offset, piece)) in pieces.iter().enumerate() {
            if ctx.cancelled().is_set() {
                return Ok(RunSummary { message: "cancelled".to_owned(), ..RunSummary::default() });
            }
            #[allow(clippy::cast_precision_loss)] // a handful of chunks
            let pct = 5.0 + (80 * i) as f64 / pieces.len() as f64;
            ctx.progress(pct, &format!("Reading part {} of {}", i + 1, pieces.len())).await?;
            let values =
                BTreeMap::from([("source".to_owned(), source.clone()), ("text".to_owned(), piece.clone())]);
            let reply =
                structured::<Extraction>(llm, "extract_entities", Vec::new(), version, values).await?;
            if provenance.as_ref().is_none_or(BTreeMap::is_empty) {
                provenance = Some(reply.provenance);
            }
            extractions.push((*offset, piece.as_str(), reply.data));
        }

        let borrowed: Vec<(usize, &str, &Extraction)> =
            extractions.iter().map(|(offset, piece, data)| (*offset, *piece, data)).collect();
        let planned = plan(&borrowed);
        let mut dropped = planned.dropped;
        let mut ids: HashMap<&str, String> = HashMap::new();
        let mut items: Vec<ExtractedItem> = Vec::new();
        ctx.progress(90.0, "Saving proposals").await?;
        for p in &planned.entities {
            let mut props = Props::new();
            let mut citations: BTreeMap<String, BTreeMap<String, Citation>> = BTreeMap::new();
            for (prop, values) in p.props.iter().filter(|(_, values)| !values.is_empty()) {
                props.set(prop, values.iter().cloned());
            }
            for (prop, by_value) in p.citations.iter() {
                let by_value = by_value.iter().map(|(value, c)| (value.to_owned(), c.clone())).collect();
                citations.insert(prop.to_owned(), by_value);
            }
            let label = p.label();
            for (prop, targets) in p.links.iter() {
                // A target whose own emit failed has no ID: its links go too.
                let mut kept: Vec<String> = Vec::new();
                let mut by_id: BTreeMap<String, Citation> = BTreeMap::new();
                for target in targets {
                    let Some(id) = ids.get(target.as_str()) else {
                        dropped.push(format!(
                            "{label}.{prop}: link to {}, which was not proposed",
                            parse::label_of(target)
                        ));
                        continue;
                    };
                    kept.push(id.clone());
                    if let Some(c) = p.link_citations.get(prop).and_then(|by_target| by_target.get(target)) {
                        by_id.insert(id.clone(), c.clone());
                    }
                }
                if !kept.is_empty() {
                    props.set(prop, kept);
                    citations.insert(prop.to_owned(), by_id);
                }
            }
            if props.is_empty() {
                dropped.push(format!("{label}: nothing left to state"));
                continue;
            }
            let total: usize = props.iter().map(|(_, values)| values.len()).sum();
            let options = EmitOptions {
                evidence: Some(item.reference.clone()),
                ai: provenance.clone(),
                citations: Some(citations),
                skip_invalid: true,
                ..EmitOptions::default()
            };
            let emitted = match ctx.emit_entity(&p.schema, &props, options).await {
                Ok(emitted) => emitted,
                Err(e) if e.class == ErrorClass::ParseError => {
                    // The reference's `on_invalid` has heard of each value the schema can't hold by
                    // the time the emit fails; a failed emit returns none of that here, so the
                    // values are cleaned once more to name them.
                    let mut report = |message: String| dropped.push(format!("{label}: {message}"));
                    let _ = heimdall_ftm::clean_props(&p.schema, &props, Some(&mut report));
                    dropped.push(format!("{label}: {}", e.message));
                    continue;
                }
                Err(e) => return Err(e),
            };
            // `skipped` also names values the graph already holds, which aren't proposed again.
            let skipped = emitted.skipped.len();
            dropped.extend(emitted.skipped.iter().map(|message| format!("{label}: {message}")));
            ids.insert(p.reference.as_str(), emitted.id.clone());
            let hint = NAME_PROPS
                .iter()
                .find_map(|k| p.props.get(k).and_then(|values| values.first()))
                .unwrap_or(&p.schema);
            items.push(ExtractedItem {
                entity_id: emitted.id,
                entity_schema: p.schema.clone(),
                caption_hint: hint.clone(),
                values: i64::try_from(total).unwrap_or(i64::MAX) - i64::try_from(skipped).unwrap_or(i64::MAX),
            });
        }
        if !dropped.is_empty() {
            let first: Vec<&String> = dropped.iter().take(5).collect();
            ctx.log().warning("extract.dropped", &[("count", json!(dropped.len())), ("first", json!(first))]);
        }
        let n = items.len();
        let result = ExtractionResult {
            evidence_sha256: item.reference.sha256.to_string(),
            model: provenance.as_ref().and_then(|p| p.get("model").cloned()),
            prompt: provenance.as_ref().and_then(|p| p.get("prompt").cloned()),
            chunks: pieces.len(),
            chars: read,
            truncated: read < text.chars().count(),
            entities: items,
            dropped,
        };
        emit_result(ctx, &result).await?;
        Ok(RunSummary {
            message: format!("{n} {} proposed for review", if n == 1 { "entity" } else { "entities" }),
            results: 1,
            ..RunSummary::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use heimdall_adapter_sdk::context::result_kind;

    use super::*;

    #[test]
    fn the_manifest_reads() {
        assert_eq!(Adapter::meta(&adapter()).name, "ai_extract");
        assert_eq!(result_kind::<ExtractionResult>(), "ExtractionResult");
    }

    /// An adapter crate may not depend on `heimdall-evidence` (02 §5.1), so the search-text reader
    /// is carried as a copy. The copy must stay the original: a change there is made here too.
    #[test]
    fn the_text_reader_is_the_evidence_crates() {
        assert_eq!(include_str!("text.rs"), include_str!("../../../crates/heimdall-evidence/src/text.rs"));
        assert_eq!(include_str!("html.rs"), include_str!("../../../crates/heimdall-evidence/src/html.rs"));
        assert_eq!(
            include_str!("../data/html5_entities.json"),
            include_str!("../../../crates/heimdall-evidence/data/html5_entities.json")
        );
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
        assert_eq!(parse_int("\u{a0}٣\u{2003}"), Some(3));
        assert_eq!(parse_int("\u{1c}8"), None);
        assert_eq!(parse_int("1__0"), None);
        assert_eq!(parse_int("_1"), None);
        assert_eq!(parse_int("1_"), None);
        assert_eq!(parse_int("1.0"), None);
        assert_eq!(parse_int("-"), None);
    }
}
