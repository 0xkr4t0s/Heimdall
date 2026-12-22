//! Recorded tool calls: what a tool answered for one photo, kept beside the corpus so a later run
//! gets the same answer without the network (docs/13 §10).
//!
//! `fixtures/<id>/<adapter>-<16 hex>.json` holds one call: the adapter, its input as the job stores
//! it, how it ended, its results and the evidence it captured, whose bytes are in
//! `fixtures/<id>/blobs/<sha256>`. The hex is the start of the SHA-256 of the adapter's name and
//! input, so the same call finds its recording and any other input doesn't.
//!
//! Which runs are recorded: every one that reaches outside the machine. Local tools (kind `tool` on
//! the `direct` route: crops, OCR, metadata, sun positions) run for real in every mode, and `ai`
//! runs are what is measured.

use std::collections::BTreeSet;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use heimdall_adapter_sdk::meta::{EgressMeta, RateLimitMeta, RetryMeta};
use heimdall_adapter_sdk::{
    AdapterError, AdapterKind, AdapterMeta, CaptureOptions, DynAdapter, Health, InputError,
    RegisteredAdapter, RunContext, RunSummary, ValidInput,
};
use heimdall_core::canonical::{canonical_json, sha256_hex};
use heimdall_core::errors::ErrorClass;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_store::Database;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::corpus::FIXTURES;

const BLOBS: &str = "blobs";

/// One recorded call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recording {
    pub adapter: String,
    pub adapter_version: String,
    pub recorded_at: String,
    pub input: Value,
    /// Set for a call the tool refused; everything else that fails isn't recorded.
    pub refused: Option<String>,
    pub summary: String,
    pub tool_version: Option<String>,
    pub results: Vec<RecordedResult>,
    pub evidence: Vec<RecordedEvidence>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordedResult {
    pub kind: String,
    pub payload: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordedEvidence {
    pub sha256: String,
    pub origin: String,
    pub source_url: Option<String>,
    pub derived_from: Option<String>,
    pub transform: Option<Map<String, Value>>,
    pub original_name: Option<String>,
}

/// A recording that can't be read or written.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("recorded call {path}: {why}")]
pub struct RecordingError {
    pub path: String,
    pub why: String,
}

fn failed(path: &Path, why: impl std::fmt::Display) -> RecordingError {
    RecordingError { path: path.display().to_string(), why: why.to_string() }
}

/// Whether a run of this adapter is recorded and replayed.
pub fn recordable(meta: &AdapterMeta) -> bool {
    let local = meta.kind == AdapterKind::Tool && meta.egress.default_route == "direct";
    meta.kind != AdapterKind::Ai && !local
}

/// The recordings of one photo.
#[derive(Debug, Clone)]
pub struct Recordings {
    dir: PathBuf,
}

impl Recordings {
    pub fn of(corpus: &Path, id: &str) -> Self {
        Self { dir: corpus.join(FIXTURES).join(id) }
    }

    fn path(&self, adapter: &str, input: &Value) -> PathBuf {
        let digest = sha256_hex(canonical_json(&json!([adapter, input])));
        self.dir.join(format!("{adapter}-{}.json", &digest[..16]))
    }

    /// The recording of this call, if there is one.
    pub fn find(&self, adapter: &str, input: &Value) -> Result<Option<Recording>, RecordingError> {
        let path = self.path(adapter, input);
        let text = match std::fs::read(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(failed(&path, e)),
        };
        let recording: Recording = serde_json::from_slice(&text).map_err(|e| failed(&path, e))?;
        if recording.adapter != adapter || recording.input != *input {
            return Err(failed(&path, "it is of another call"));
        }
        Ok(Some(recording))
    }

    /// Writes a recording and the bytes of its evidence, the call's file last, so an interrupted
    /// run leaves no recording that lacks them.
    pub fn save(&self, recording: &Recording, store: &FilesystemBlobStore) -> Result<(), RecordingError> {
        let blobs = self.dir.join(BLOBS);
        let folder = if recording.evidence.is_empty() { &self.dir } else { &blobs };
        std::fs::create_dir_all(folder).map_err(|e| failed(folder, e))?;
        for item in &recording.evidence {
            let to = blobs.join(&item.sha256);
            let mut bytes = Vec::new();
            let read = store.open(&item.sha256).map_err(|e| failed(&to, e))?.read_to_end(&mut bytes);
            read.and_then(|_| std::fs::write(&to, &bytes)).map_err(|e| failed(&to, e))?;
        }
        let path = self.path(&recording.adapter, &recording.input);
        let text = serde_json::to_string_pretty(recording).map_err(|e| failed(&path, e))? + "\n";
        std::fs::write(&path, text).map_err(|e| failed(&path, e))
    }

    fn blob(&self, sha256: &str) -> Result<Vec<u8>, RecordingError> {
        let path = self.dir.join(BLOBS).join(sha256);
        let bytes = std::fs::read(&path).map_err(|e| failed(&path, e))?;
        if sha256_hex(&bytes) != sha256 {
            return Err(failed(&path, "its bytes don't match its name"));
        }
        Ok(bytes)
    }
}

/// The adapters with at least one recording anywhere in the corpus.
pub fn recorded_adapters(corpus: &Path) -> BTreeSet<String> {
    let list = |dir: &Path| std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
    list(&corpus.join(FIXTURES))
        .flat_map(|photo| list(&photo).collect::<Vec<_>>())
        .filter_map(|p| Some(p.file_name()?.to_str()?.strip_suffix(".json")?.rsplit_once('-')?.0.to_owned()))
        .collect()
}

/// What run `run_id` did, as a recording; none for one that failed in a way that says more about
/// the moment than about the call (a timeout, a blocked source, a missing key).
pub async fn of_run(db: &Database, run_id: &str) -> Result<Option<Recording>, sqlx::Error> {
    let mut conn = db.acquire().await?;
    let run = sqlx::query!(
        "SELECT adapter, adapter_version, input, status, error_class, error_message, tool_version
         FROM jobs.adapter_run WHERE id = $1",
        run_id
    )
    .fetch_one(&mut *conn)
    .await?;
    let refused = run.error_class.as_deref() == Some(ErrorClass::InvalidInput.as_str());
    if run.status != "succeeded" && !(run.status == "failed" && refused) {
        return Ok(None);
    }
    let summary = sqlx::query_scalar!(
        "SELECT payload->>'summary' FROM jobs.run_event
         WHERE run_id = $1 AND type = 'run_status' AND payload->>'status' = 'succeeded'
         ORDER BY id DESC LIMIT 1",
        run_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .flatten();
    let results = sqlx::query_as!(
        RecordedResult,
        "SELECT kind, payload FROM jobs.run_result WHERE run_id = $1 ORDER BY id",
        run_id
    )
    .fetch_all(&mut *conn)
    .await?;
    // By the run's own capture events: a file the case already had keeps the run that brought it.
    let evidence = sqlx::query!(
        "SELECT i.sha256, i.origin, i.source_url, i.derived_from_sha256, i.transform, i.original_name
         FROM jobs.run_event e
         JOIN evidence.item i ON i.sha256 = e.payload->>'sha256' AND i.case_id = e.payload->>'case_id'
         WHERE e.run_id = $1 AND e.type = 'evidence' ORDER BY e.id",
        run_id
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|r| RecordedEvidence {
        sha256: r.sha256,
        origin: r.origin,
        source_url: r.source_url,
        derived_from: r.derived_from_sha256,
        transform: r.transform.and_then(|t| if let Value::Object(map) = t { Some(map) } else { None }),
        original_name: r.original_name,
    })
    .collect();
    Ok(Some(Recording {
        adapter: run.adapter,
        adapter_version: run.adapter_version,
        recorded_at: crate::run::now_iso(),
        input: run.input,
        refused: refused.then(|| run.error_message.unwrap_or_default()),
        summary: summary.unwrap_or_default(),
        tool_version: run.tool_version,
        results,
        evidence,
    }))
}

/// Stands in for an adapter: it takes the same input and answers from a recording, or says that
/// there is none. It needs no browser, route, key or token of the source's rate limit.
pub struct Replay {
    meta: AdapterMeta,
    inner: Arc<dyn DynAdapter>,
    answer: Option<(Recordings, Recording)>,
}

impl Replay {
    /// Answers from `answer`; without one every call fails as not recorded.
    pub fn new(real: &RegisteredAdapter, answer: Option<(Recordings, Recording)>) -> Self {
        let real = &real.adapter;
        let mut meta = real.meta().clone();
        meta.kind = AdapterKind::Api;
        meta.queue = None;
        meta.source_key = format!("replay_{}", meta.source_key);
        meta.rate_limit = RateLimitMeta { rate: 1000.0, per_seconds: 1.0, burst: 1000, concurrency: 1000 };
        meta.egress = EgressMeta { default_route: "direct".to_owned() };
        meta.retry = RetryMeta::default();
        Self { meta, inner: real.clone(), answer }
    }

    /// The same, on offer whether or not the variables the adapter needs are set.
    #[must_use]
    pub fn without_requirements(mut self) -> Self {
        self.meta.requires.clear();
        self
    }
}

#[async_trait]
impl DynAdapter for Replay {
    fn meta(&self) -> &AdapterMeta {
        &self.meta
    }

    fn input_schema(&self) -> Value {
        self.inner.input_schema()
    }

    fn validate_input(&self, raw: &Value) -> Result<ValidInput, Vec<InputError>> {
        self.inner.validate_input(raw)
    }

    fn noisy(&self, input: &ValidInput) -> bool {
        self.inner.noisy(input)
    }

    fn browser_of(&self, _input: &ValidInput) -> Option<String> {
        None
    }

    fn dump_input(&self, input: &ValidInput) -> Option<Value> {
        self.inner.dump_input(input)
    }

    async fn run(&self, ctx: &dyn RunContext, _input: ValidInput) -> Result<RunSummary, AdapterError> {
        let Some((recordings, recording)) = &self.answer else {
            return Err(AdapterError::source_unavailable("no answer: this call was not recorded"));
        };
        for item in &recording.evidence {
            let bytes =
                recordings.blob(&item.sha256).map_err(|e| AdapterError::parse_error(e.to_string()))?;
            let options = CaptureOptions {
                mime: None,
                source_url: item.source_url.clone(),
                derived_from: item.derived_from.clone(),
                transform: item.transform.clone(),
                origin: Some(item.origin.clone()),
                original_name: item.original_name.clone(),
            };
            ctx.capture(bytes.into(), options).await?;
        }
        for result in &recording.results {
            ctx.result_of(&result.kind, result.payload.clone()).await?;
        }
        if let Some(why) = &recording.refused {
            return Err(AdapterError::invalid_input(why.clone()));
        }
        Ok(RunSummary {
            message: recording.summary.clone(),
            results: i64::try_from(recording.results.len()).unwrap_or(i64::MAX),
            evidence: i64::try_from(recording.evidence.len()).unwrap_or(i64::MAX),
            tool_version: recording.tool_version.clone(),
        })
    }

    async fn healthcheck(&self, _ctx: &dyn RunContext) -> Health {
        Health::ok()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn recording(input: Value) -> Recording {
        Recording {
            adapter: "geo_nominatim".to_owned(),
            adapter_version: "1.0.0".to_owned(),
            recorded_at: String::new(),
            input,
            refused: None,
            summary: "1 place".to_owned(),
            tool_version: None,
            results: vec![RecordedResult { kind: "Place".to_owned(), payload: json!({"lat": 1.5}) }],
            evidence: Vec::new(),
        }
    }

    #[test]
    fn geo021_a_recording_answers_its_own_call_only() {
        let dir = tempfile::tempdir().unwrap();
        let store = FilesystemBlobStore::new(dir.path().join("evidence")).unwrap();
        let blob = store.put_bytes(b"answer").unwrap().sha256;
        let recordings = Recordings::of(dir.path(), "p001");
        let mut saved = recording(json!({"query": "x", "limit": 3}));
        saved.evidence.push(RecordedEvidence {
            sha256: blob.clone(),
            origin: "api".to_owned(),
            source_url: None,
            derived_from: None,
            transform: None,
            original_name: None,
        });
        recordings.save(&saved, &store).unwrap();
        // Key order doesn't matter, anything else does.
        let find = |name: &str, input: Value| recordings.find(name, &input).unwrap();
        assert_eq!(find("geo_nominatim", json!({"limit": 3, "query": "x"})), Some(saved));
        assert_eq!(find("geo_nominatim", json!({"limit": 4, "query": "x"})), None);
        assert_eq!(find("web_search", json!({"limit": 3, "query": "x"})), None);
        assert_eq!(Recordings::of(dir.path(), "p002").find("geo_nominatim", &json!({})).unwrap(), None);
        assert_eq!(recordings.blob(&blob).unwrap(), b"answer");
        assert_eq!(recorded_adapters(dir.path()), BTreeSet::from(["geo_nominatim".to_owned()]));

        std::fs::write(dir.path().join("fixtures/p001/blobs").join(&blob), b"edited").unwrap();
        assert!(recordings.blob(&blob).is_err());
    }

    #[test]
    fn geo021_a_recording_of_another_call_under_this_name_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let recordings = Recordings::of(dir.path(), "p001");
        let path = recordings.path("geo_nominatim", &json!({"query": "x"}));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, serde_json::to_string(&recording(json!({"query": "y"}))).unwrap()).unwrap();
        assert!(recordings.find("geo_nominatim", &json!({"query": "x"})).is_err());
    }

    #[test]
    fn geo021_local_tools_and_the_model_are_not_recorded() {
        let registry = heimdall_adapters::registry(&[]).unwrap();
        let recorded = |name: &str| recordable(registry.get(name).unwrap().adapter.meta());
        for name in
            ["geo_nominatim", "geo_overpass", "geo_tiles", "geo_terrain", "web_search", "revimg_yandex"]
        {
            assert!(recorded(name), "{name}");
        }
        for name in ["ai_geolocate", "media_crop", "media_ocr", "media_metadata", "geo_suncalc"] {
            assert!(!recorded(name), "{name}");
        }
    }
}
