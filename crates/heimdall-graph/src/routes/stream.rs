//! Entity stream export and import (GRAPH-008), and the imports of a case (GRAPH-010).

use std::fs::File;
use std::io::{self, Read};
use std::sync::Arc;

use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use heimdall_core::canonical::sha256_hex;
use heimdall_http::{PathParams, Problem, QueryParams, Validator};
use heimdall_store::Database;
use heimdall_store::audit::{self, Entry};
use serde::Serialize;
use serde_json::json;
use time::OffsetDateTime;

use super::graph::OPERATOR;
use super::input::{Body, ImportIn};
use super::{Answer, Fail, begin, commit, output, path_param, require_case};
use crate::error::GraphError;
use crate::service::obj;
use crate::imports::{self, Batch, Import, ImportProblem, ImportReport, Load, UndoReport};
use crate::stream::{self, MAX_FILE_BYTES, Vocabulary};

/// Opens the stored file of an evidence item by its hash. The blob store is `heimdall-evidence`'s,
/// which this crate can't depend on (docs/02 §5.1), so the state brings it.
#[derive(Clone)]
pub struct EvidenceFiles(Arc<OpenFile>);

type OpenFile = dyn Fn(&str) -> io::Result<File> + Send + Sync;

impl EvidenceFiles {
    pub fn new(open: impl Fn(&str) -> io::Result<File> + Send + Sync + 'static) -> Self {
        Self(Arc::new(open))
    }

    /// The entity stream in the file, whose bytes must still have the hash the statements will cite.
    fn read(&self, sha256: &str) -> Result<Batch, Fail> {
        let mut data = Vec::new();
        let read = (self.0)(sha256).and_then(|file| file.take(MAX_FILE_BYTES + 1).read_to_end(&mut data));
        if let Err(error) = read {
            tracing::error!(sha256, %error, "graph.import_unreadable");
            return Err(Problem::new(409, "the evidence file can't be read").into());
        }
        if sha256_hex(&data) != sha256 {
            tracing::error!(sha256, "graph.import_hash_mismatch");
            return Err(Problem::new(409, "the evidence file no longer matches its hash").into());
        }
        Ok(stream::read(&data)?)
    }
}

/// `GET /cases/{case_id}/graph/export`: the case as an entity stream.
pub(super) async fn export_graph(State(db): State<Database>, path: PathParams, query: QueryParams) -> Answer {
    let case_id = path_param(&path, "case_id");
    let mut v = Validator::new();
    let vocabulary = v.opt_choice(query.param("vocabulary"), &["heimdall", "ftm"]);
    v.finish()?;
    let vocabulary = vocabulary.as_deref().and_then(Vocabulary::from_name).unwrap_or_default();
    let mut tx = begin(&db).await?;
    require_case(&mut tx, &case_id).await?;
    let out = stream::export(&mut tx, &case_id, vocabulary).await?;
    let details = json!({
        "vocabulary": vocabulary.as_str(),
        "entities": out.entities,
        "left_out": out.left_out,
        "sha256": sha256_hex(&out.jsonl),
    });
    audit::append(&mut tx, Entry::new(OPERATOR, "graph.export").case(&case_id).details(obj(details)))
        .await
        .map_err(GraphError::from)?;
    commit(tx).await?;
    let headers = [
        (header::CONTENT_TYPE.as_str(), "application/json+ftm".to_owned()),
        (header::CONTENT_DISPOSITION.as_str(), format!("attachment; filename=\"{case_id}.ftm.jsonl\"")),
        ("x-heimdall-entities", out.entities.to_string()),
        ("x-heimdall-left-out", out.left_out.to_string()),
    ];
    Ok((StatusCode::OK, headers, out.jsonl).into_response())
}

/// `POST /cases/{case_id}/graph/import`: an evidence file of the case read as an entity stream and
/// stated as the operator's. One transaction: all of it or nothing.
pub(super) async fn import_graph(
    State(db): State<Database>,
    State(files): State<EvidenceFiles>,
    path: PathParams,
    body: Body,
) -> Answer {
    let case_id = path_param(&path, "case_id");
    let mut v = Validator::new();
    let input = ImportIn::read(&mut v, &body);
    v.finish()?;
    let Some(ImportIn { evidence_sha256, source }) = input else {
        return Err(Problem::invalid(Vec::new()).into());
    };
    let mut tx = begin(&db).await?;
    require_case(&mut tx, &case_id).await?;
    let size = sqlx::query_scalar!(
        "SELECT size FROM evidence.item WHERE sha256 = $1 AND case_id = $2 AND deleted_at IS NULL",
        evidence_sha256,
        case_id,
    )
    .fetch_optional(&mut *tx)
    .await?;
    // The file is read outside a transaction; `import` checks the item again inside its own.
    drop(tx);
    let Some(size) = size else { return Err(Problem::new(404, "evidence not found").into()) };
    if u64::try_from(size).unwrap_or(0) > MAX_FILE_BYTES {
        let detail = format!("an import reads files up to {} MB", MAX_FILE_BYTES / (1024 * 1024));
        return Err(Problem::new(413, detail).into());
    }
    let sha256 = evidence_sha256.clone();
    let stream = tokio::task::spawn_blocking(move || files.read(&sha256)).await.map_err(|error| {
        tracing::error!(%error, "graph.import_failed");
        Fail::Internal
    })??;
    let mut tx = begin(&db).await?;
    let what = Load { kind: stream::KIND, evidence_sha256: &evidence_sha256, source: source.as_deref() };
    let import = imports::load(&mut tx, &case_id, stream, what).await?;
    commit(tx).await?;
    Ok(output::json(StatusCode::OK, &ImportOut::of(&import)))
}

/// An import with what it did; `problems` only when it is asked for alone.
#[derive(Serialize)]
struct ImportOut<'a> {
    id: &'a str,
    case_id: &'a str,
    kind: &'a str,
    evidence_sha256: &'a str,
    file_name: Option<&'a str>,
    source: Option<&'a str>,
    #[serde(serialize_with = "output::time")]
    created_at: OffsetDateTime,
    #[serde(serialize_with = "output::opt_time")]
    undone_at: Option<OffsetDateTime>,
    undone: Option<&'a UndoReport>,
    lines: usize,
    created: usize,
    updated: usize,
    unchanged: usize,
    skipped: usize,
    statements: i64,
    merged: usize,
    suggested: usize,
    suggestions_left_out: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    problems: Option<&'a [ImportProblem]>,
    problems_total: usize,
}

impl<'a> ImportOut<'a> {
    fn of(import: &'a Import) -> Self {
        Self { problems: Some(&import.report.problems), ..Self::listed(import) }
    }

    fn listed(import: &'a Import) -> Self {
        let ImportReport {
            lines,
            created,
            updated,
            unchanged,
            skipped,
            statements,
            merged,
            suggested,
            suggestions_left_out,
            problems: _,
            problems_total,
        } = import.report;
        Self {
            id: &import.id,
            case_id: &import.case_id,
            kind: &import.kind,
            evidence_sha256: &import.evidence_sha256,
            file_name: import.file_name.as_deref(),
            source: import.source.as_deref(),
            created_at: import.created_at,
            undone_at: import.undone_at,
            undone: import.undone.as_ref(),
            lines,
            created,
            updated,
            unchanged,
            skipped,
            statements,
            merged,
            suggested,
            suggestions_left_out,
            problems: None,
            problems_total,
        }
    }
}

#[derive(Serialize)]
struct ImportList<'a> {
    items: Vec<ImportOut<'a>>,
}

/// `GET /cases/{case_id}/imports`: the case's imports, newest first (GRAPH-010).
pub(super) async fn list_imports(State(db): State<Database>, path: PathParams) -> Answer {
    let case_id = path_param(&path, "case_id");
    let mut tx = begin(&db).await?;
    require_case(&mut tx, &case_id).await?;
    let imports = imports::list(&mut tx, &case_id).await?;
    commit(tx).await?;
    let items = imports.iter().map(ImportOut::listed).collect();
    Ok(output::json(StatusCode::OK, &ImportList { items }))
}

/// `GET /imports/{import_id}`: one import, with the problems it reported.
pub(super) async fn get_import(State(db): State<Database>, path: PathParams) -> Answer {
    let mut tx = begin(&db).await?;
    let import = imports::get(&mut tx, &path_param(&path, "import_id")).await?;
    commit(tx).await?;
    Ok(output::json(StatusCode::OK, &ImportOut::of(&import)))
}

/// `POST /imports/{import_id}/undo`: take an import back (GRAPH-010).
pub(super) async fn undo_import(State(db): State<Database>, path: PathParams) -> Answer {
    let mut tx = begin(&db).await?;
    let import = imports::undo(&mut tx, &path_param(&path, "import_id"), OPERATOR).await?;
    commit(tx).await?;
    Ok(output::json(StatusCode::OK, &ImportOut::of(&import)))
}
