//! Asking a provider about every corpus document, the way `ai_extract` does, and the report. Port of
//! `heimdall/ai_eval/run.py`.
//!
//! Each document is split with `ai_extract`'s chunk settings and sent with the same prompt, source
//! description and output schema, so the eval measures what the adapter would propose. Calls are
//! paced by `ai_extract`'s rate limit. A document whose call fails after one retry is scored as all
//! missed and fails the gate, so a flaky run can't pass and can't become the baseline.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

use heimdall_adapter_sdk::AdapterMeta;
use heimdall_adapter_sdk::context::StructuredOutput;
use heimdall_adapter_sdk::pyjson::{self, DumpOptions, PyJson, PyStr};
use heimdall_adapters::ai_extract::ADAPTER_TOML;
use heimdall_adapters::ai_extract::parse::{Extraction, chunks};
use heimdall_ai::prompts::{PromptError, Prompts, RenderedPrompt, render};
use heimdall_ai::{AiError, AiErrorClass, LlmProvider, Structured};
use heimdall_core::errors::ErrorClass;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::corpus::Document;
use crate::py;
use crate::score::{self, Counts, DocScore, Ordered, Table, Totals, failed_doc, score_doc, totals};

pub const PROMPT: &str = "extract_entities";
/// Errors a call is tried once more for.
pub const RETRY_ON: [ErrorClass; 3] =
    [ErrorClass::RateLimited, ErrorClass::SourceUnavailable, ErrorClass::Timeout];
pub const RETRY_WAIT_S: f64 = 10.0;

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // the catalogue's own manifest; its tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("ai_extract's adapter.toml is valid")
});

fn config_int(name: &str) -> i64 {
    META.config.get(name).and_then(serde_json::Value::as_i64).unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunConfig {
    /// None: the latest `extract_entities.vN.md`.
    pub prompt_version: Option<i64>,
    pub chunk_chars: i64,
    pub max_chunks: i64,
    pub interval_s: f64,
}

impl Default for RunConfig {
    /// `ai_extract`'s chunk settings and rate limit.
    fn default() -> Self {
        Self {
            prompt_version: None,
            chunk_chars: config_int("chunk_chars"),
            max_chunks: config_int("max_chunks"),
            interval_s: META.rate_limit.per_seconds / META.rate_limit.rate,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub prompt: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub ran_at: String,
    pub documents: usize,
    pub metrics: Ordered<f64>,
    pub support: Ordered<i64>,
    /// `corpus::fingerprint` of what was run.
    pub corpus: Option<String>,
    pub docs: Vec<DocScore>,
}

fn text(value: &str) -> PyJson {
    PyJson::str(value)
}

fn int(value: i64) -> PyJson {
    PyJson::Int(value.to_string())
}

fn opt(value: Option<&str>) -> PyJson {
    value.map_or(PyJson::Null, text)
}

fn dict(pairs: Vec<(&str, PyJson)>) -> PyJson {
    PyJson::Dict(pairs.into_iter().map(|(k, v)| (PyStr::new(k), v)).collect())
}

fn strings(values: &[String]) -> PyJson {
    PyJson::List(values.iter().map(|v| text(v)).collect())
}

fn counts_json(c: &Counts) -> PyJson {
    dict(vec![("tp", int(c.tp)), ("fp", int(c.fp)), ("found", int(c.found)), ("fn", int(c.fn_))])
}

fn table_json(table: &Table) -> PyJson {
    PyJson::Dict(table.iter().map(|(k, c)| (PyStr::new(k.as_str()), counts_json(c))).collect())
}

/// `asdict(score)`.
pub fn doc_json(s: &DocScore) -> PyJson {
    dict(vec![
        ("doc", text(&s.doc)),
        ("entities", table_json(&s.entities)),
        ("relations", table_json(&s.relations)),
        ("citations_valid", int(s.citations_valid)),
        ("citations_total", int(s.citations_total)),
        ("missed", strings(&s.missed)),
        ("spurious", strings(&s.spurious)),
        ("bad_citations", strings(&s.bad_citations)),
        ("error", opt(s.error.as_deref())),
    ])
}

impl Report {
    pub fn errors(&self) -> usize {
        self.docs.iter().filter(|d| d.error.is_some()).count()
    }

    pub fn totals(&self) -> Totals {
        Totals { metrics: self.metrics.clone(), support: self.support.clone() }
    }

    /// `asdict(report)`; without `docs` when `with_docs` is false.
    fn as_json(&self, with_docs: bool) -> PyJson {
        let mut pairs = vec![
            ("prompt", text(&self.prompt)),
            ("provider", opt(self.provider.as_deref())),
            ("model", opt(self.model.as_deref())),
            ("ran_at", text(&self.ran_at)),
            ("documents", PyJson::Int(self.documents.to_string())),
            (
                "metrics",
                PyJson::Dict(
                    self.metrics.iter().map(|(k, v)| (PyStr::new(k.as_str()), PyJson::Float(*v))).collect(),
                ),
            ),
            (
                "support",
                PyJson::Dict(self.support.iter().map(|(k, v)| (PyStr::new(k.as_str()), int(*v))).collect()),
            ),
            ("corpus", opt(self.corpus.as_deref())),
        ];
        if with_docs {
            pairs.push(("docs", PyJson::List(self.docs.iter().map(doc_json).collect())));
        }
        dict(pairs)
    }

    /// `json.dumps(asdict(report), indent=2, ensure_ascii=False) + "\n"`.
    pub fn to_json(&self) -> String {
        let options = DumpOptions { indent: Some(2), ensure_ascii: false, ..DumpOptions::default() };
        pyjson::dumps(&self.as_json(true), &options) + "\n"
    }
}

/// What a stored baseline was measured with: `prompt`, `provider`, `model`, `ran_at`, `documents`
/// and `corpus` as the file has them (None where it has no such key).
pub type About = BTreeMap<&'static str, Option<PyJson>>;

/// A stored baseline that couldn't be read: `str()` of what Python raises. `Value` is the
/// `ValueError` (`<path> is not a baseline: ...`) and `Os` an `OSError`, both of which the command
/// reports; `Type` is a baseline whose numbers aren't numbers, which the reference only trips over
/// later (a traceback).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BaselineError {
    #[error("{0}")]
    Value(String),
    #[error("{0}")]
    Os(String),
    #[error("{0}")]
    Type(String),
}

fn subscript_error(data: &PyJson) -> String {
    match data {
        PyJson::List(_) => "list indices must be integers or slices, not str".to_owned(),
        PyJson::Str(_) => "string indices must be integers, not 'str'".to_owned(),
        other => format!("'{}' object is not subscriptable", other.type_name()),
    }
}

/// `dict(value)`, for a dict or a list of key-value pairs.
fn to_dict(value: &PyJson) -> Result<Vec<(PyJson, PyJson)>, String> {
    match value {
        PyJson::Dict(pairs) => Ok(pairs.iter().map(|(k, v)| (PyJson::Str(k.clone()), v.clone())).collect()),
        PyJson::List(items) => {
            let mut out: Vec<(PyJson, PyJson)> = Vec::new();
            for (n, item) in items.iter().enumerate() {
                let pair = match item {
                    PyJson::List(_) | PyJson::Str(_) | PyJson::Dict(_) => item.iterate()?,
                    _ => {
                        return Err(format!(
                            "cannot convert dictionary update sequence element #{n} to a sequence"
                        ));
                    }
                };
                if pair.len() != 2 {
                    return Err(format!(
                        "dictionary update sequence element #{n} has length {}; 2 is required",
                        pair.len()
                    ));
                }
                let key = pair[0].clone();
                if matches!(key, PyJson::List(_) | PyJson::Dict(_)) {
                    return Err(format!("unhashable type: '{}'", key.type_name()));
                }
                match out.iter_mut().find(|(k, _)| *k == key) {
                    Some(slot) => slot.1 = pair[1].clone(),
                    None => out.push((key, pair[1].clone())),
                }
            }
            Ok(out)
        }
        PyJson::Str(_) => {
            let chars = value.iterate()?;
            match chars.first() {
                None => Ok(Vec::new()),
                Some(_) => {
                    Err("dictionary update sequence element #0 has length 1; 2 is required".to_owned())
                }
            }
        }
        other => Err(format!("'{}' object is not iterable", other.type_name())),
    }
}

fn number(value: &PyJson) -> Option<f64> {
    match value {
        PyJson::Bool(b) => Some(f64::from(u8::from(*b))),
        PyJson::Int(digits) => digits.parse::<f64>().ok(),
        PyJson::Float(f) => Some(*f),
        _ => None,
    }
}

fn text_keys<V>(
    pairs: Vec<(PyJson, PyJson)>,
    read: impl Fn(&PyJson) -> Option<V>,
) -> Result<Ordered<V>, String> {
    pairs
        .into_iter()
        .map(|(k, v)| match (k.as_str(), read(&v)) {
            (Some(k), Some(v)) => Ok((k.to_owned(), v)),
            _ => Err(format!("a baseline entry {}: {} is not a name and a number", k.py_repr(), v.py_repr())),
        })
        .collect()
}

/// The stored baseline's metrics, and what it was measured with; None when there is none yet.
pub fn read_baseline(path: &Path) -> Result<Option<(Totals, About)>, BaselineError> {
    if !path.is_file() {
        return Ok(None);
    }
    let not_a_baseline =
        |why: String| BaselineError::Value(format!("{} is not a baseline: {why}", py::path_str(path)));
    let bytes = std::fs::read(path).map_err(|e| BaselineError::Os(py::os_error(&e, path)))?;
    let content = py::decode_utf8(&bytes).map_err(not_a_baseline)?;
    let data = pyjson::loads_str(content).map_err(|e| {
        if e.is_value_error() { not_a_baseline(e.to_string()) } else { BaselineError::Type(e.to_string()) }
    })?;
    let field = |name: &str| -> Result<Vec<(PyJson, PyJson)>, BaselineError> {
        let value = match &data {
            PyJson::Dict(_) => data.get(name).ok_or_else(|| not_a_baseline(py_repr_key(name)))?,
            other => return Err(not_a_baseline(subscript_error(other))),
        };
        to_dict(value).map_err(not_a_baseline)
    };
    let metrics = field("metrics")?;
    let support = field("support")?;
    let metrics = text_keys(metrics, number).map_err(BaselineError::Type)?;
    let support = text_keys(support, |v| match v {
        PyJson::Bool(b) => Some(i64::from(*b)),
        PyJson::Int(digits) => digits.parse::<i64>().ok(),
        PyJson::Float(f) if f.fract() == 0.0 && f.abs() < 9.0e15 => Some(*f as i64),
        _ => None,
    })
    .map_err(BaselineError::Type)?;
    let about: About = ["prompt", "provider", "model", "ran_at", "documents", "corpus"]
        .into_iter()
        .map(|k| (k, data.get(k).cloned()))
        .collect();
    Ok(Some((Totals { metrics, support }, about)))
}

/// `str(KeyError(name))`.
fn py_repr_key(name: &str) -> String {
    py::py_repr(name)
}

/// Only the totals and what produced them; the per-document detail stays in the run's report.
/// `json.dumps(data, indent=2, sort_keys=True) + "\n"`.
pub fn write_baseline(report: &Report, path: &Path) -> Result<(), BaselineError> {
    let options = DumpOptions { indent: Some(2), sort_keys: true, ..DumpOptions::default() };
    let content = pyjson::dumps(&report.as_json(false), &options) + "\n";
    std::fs::write(path, content).map_err(|e| BaselineError::Os(py::os_error(&e, path)))
}

/// What stops a run before any document is scored.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EvalError {
    /// The prompt can't be loaded (Python lets this escape: a traceback).
    #[error("{0}")]
    Prompt(#[from] PromptError),
}

/// `datetime.now(UTC).isoformat(timespec="seconds")`.
pub fn now_iso() -> String {
    let now = OffsetDateTime::now_utc().replace_nanosecond(0).unwrap_or_else(|_| OffsetDateTime::now_utc());
    let text = now.format(&Rfc3339).unwrap_or_default();
    text.strip_suffix('Z').map_or(text.clone(), |t| format!("{t}+00:00"))
}

/// `asyncio.sleep(seconds)`.
async fn sleep(seconds: f64) {
    if seconds.is_infinite() && seconds > 0.0 {
        std::future::pending::<()>().await;
    }
    if let Ok(d) = Duration::try_from_secs_f64(seconds)
        && !d.is_zero()
    {
        tokio::time::sleep(d).await;
    }
}

/// `prompts.load(PROMPT, version)` for a version given as Python's int.
fn load_prompt(version: Option<i64>) -> Result<heimdall_ai::prompts::Prompt, PromptError> {
    let prompts = Prompts::shipped();
    match version {
        Some(v) if v < 0 => {
            Err(PromptError::Invalid(format!("prompt {} has no version {v}", py::py_repr(PROMPT))))
        }
        Some(v) => prompts.load(PROMPT, Some(v.unsigned_abs())),
        None => prompts.load(PROMPT, None),
    }
}

/// Ask `provider` about every document and score the answers. `progress` gets one line per
/// document.
pub async fn evaluate(
    provider: &dyn LlmProvider,
    docs: &[Document],
    config: &RunConfig,
    mut progress: Option<&mut dyn FnMut(&str)>,
) -> Result<Report, EvalError> {
    let prompt = load_prompt(config.prompt_version)?;
    let schema = Extraction::json_schema();
    let mut provenance: Option<(String, String)> = None;
    let mut scores: Vec<DocScore> = Vec::new();
    let mut calls = 0usize;

    for (n, doc) in docs.iter().enumerate() {
        let source = doc.source();
        let mut extractions: Vec<score::Answer> = Vec::new();
        let mut failure: Option<AiError> = None;
        for (offset, piece) in chunks(&doc.text, config.chunk_chars, config.max_chunks) {
            let values =
                BTreeMap::from([("source".to_owned(), source.clone()), ("text".to_owned(), piece.clone())]);
            let rendered = render(&prompt, &values)?;
            match ask(provider, &rendered, &schema, config, &mut calls).await {
                Ok(out) => {
                    provenance =
                        Some((out.provenance.provider.as_str().to_owned(), out.provenance.model.clone()));
                    extractions.push((offset, piece, out.data));
                }
                Err(e) => {
                    failure = Some(e);
                    break;
                }
            }
        }
        let score = match failure {
            None => score_doc(doc, &extractions),
            Some(e) => failed_doc(doc, format!("{}: {}", e.error_class(), e.message)),
        };
        if let Some(progress) = progress.as_deref_mut() {
            let tail = score.error.as_ref().map(|e| format!(": {e}")).unwrap_or_default();
            progress(&format!("[{}/{}] {}{tail}", n + 1, docs.len(), doc.name()));
        }
        scores.push(score);
    }
    let t = totals(&scores);
    let (provider_name, model) = provenance.unzip();
    Ok(Report {
        prompt: prompt.id(),
        provider: provider_name,
        model,
        ran_at: now_iso(),
        documents: docs.len(),
        metrics: t.metrics,
        support: t.support,
        corpus: None,
        docs: scores,
    })
}

/// One call, tried once more after a wait for the errors in [`RETRY_ON`]. Every call but the
/// run's first waits `interval_s` first.
async fn ask(
    provider: &dyn LlmProvider,
    rendered: &RenderedPrompt,
    schema: &serde_json::Value,
    config: &RunConfig,
    calls: &mut usize,
) -> Result<Structured<Extraction>, AiError> {
    for attempt in [1, 2] {
        if *calls != 0 {
            sleep(if attempt == 1 { config.interval_s } else { RETRY_WAIT_S }).await;
        }
        *calls += 1;
        match heimdall_ai::structured::<Extraction>(provider, rendered, Extraction::NAME, schema, None).await
        {
            Ok(out) => return Ok(out),
            Err(e)
                if attempt == 1 && matches!(e.class, AiErrorClass::Adapter(c) if RETRY_ON.contains(&c)) => {}
            Err(e) => return Err(e),
        }
    }
    unreachable!("the second attempt returns")
}
