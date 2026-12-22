//! The routes of spreadsheets (docs/07 §2). [`router`] is mounted by `heimdall-api` under `/api`, behind
//! its operator sign-in layer, security headers and fallbacks. Reading and previewing are `POST`s that
//! change nothing, because a mapping is too long for a URL.

use std::collections::{BTreeMap, BTreeSet};

use ::time::OffsetDateTime;
use axum::Router;
use axum::extract::{FromRef, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use heimdall_graph::GraphError;
use heimdall_graph::imports::{self, ImportProblem, Load};
use heimdall_graph::routes::output::{self, time};
use heimdall_graph::routes::{EvidenceFiles, import_out, importable};
use heimdall_http::body::Json;
use heimdall_http::problem::no_content;
use heimdall_http::{PathParams, Problem};
use heimdall_store::Database;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::TableError;
use crate::fill::{Filled, LeftOut, fill};
use crate::mapping::{Mapping, ValueFrom};
use crate::profile::{Column, Profile};
use crate::propose::propose;
use crate::saved::{self, Patch, Saved};
use crate::table::{Format, MAX_COLUMNS, Note, Reading, Sheet, Table};

/// The [`Load::kind`] of a table.
pub const KIND: &str = "table";
/// Entities of each type a preview shows.
const SHOWN: usize = 10;
const MAX_NAME: usize = 200;
const MAX_SOURCE: usize = 100;

/// The routes, for a state that holds the [`Database`] (the runtime role's pool) and the case's evidence
/// files.
pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Database: FromRef<S>,
    EvidenceFiles: FromRef<S>,
{
    Router::new()
        .route("/cases/{case_id}/tables/read", post(read_table))
        .route("/cases/{case_id}/tables/preview", post(preview_table))
        .route("/cases/{case_id}/tables/import", post(import_table))
        .route("/table-mappings", get(list_mappings).post(create_mapping))
        .route("/table-mappings/{mapping_id}", get(get_mapping).patch(update_mapping).delete(delete_mapping))
}

/// These routes' part of the API's OpenAPI document (paths and schemas).
pub fn openapi() -> Value {
    serde_json::from_str(include_str!("../data/openapi.json")).unwrap_or(Value::Null)
}

// --- errors ---------------------------------------------------------------------------------------

enum Fail {
    Problem(Problem),
    Internal,
}

impl From<TableError> for Fail {
    fn from(error: TableError) -> Self {
        match error {
            TableError::Invalid(errors) => Self::Problem(Problem::invalid(errors)),
            TableError::Refused { status, detail } => Self::Problem(Problem::new(status, detail)),
            other => {
                tracing::error!(module = "tables", error = %other, "tables.route_failed");
                Self::Internal
            }
        }
    }
}

impl From<GraphError> for Fail {
    fn from(error: GraphError) -> Self {
        TableError::from(error).into()
    }
}

impl From<sqlx::Error> for Fail {
    fn from(error: sqlx::Error) -> Self {
        TableError::from(error).into()
    }
}

impl From<Problem> for Fail {
    fn from(problem: Problem) -> Self {
        Self::Problem(problem)
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        match self {
            Self::Problem(problem) => problem.into_response(),
            Self::Internal => (
                StatusCode::INTERNAL_SERVER_ERROR,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                "Internal Server Error",
            )
                .into_response(),
        }
    }
}

type Answer = Result<Response, Fail>;

fn param(path: &PathParams, name: &str) -> String {
    path.get(name).unwrap_or_default().to_owned()
}

/// Work on a whole file, off the threads that answer requests.
async fn aside<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Fail> + Send + 'static,
) -> Result<T, Fail> {
    tokio::task::spawn_blocking(work).await.map_err(|error| {
        tracing::error!(module = "tables", %error, "tables.read_failed");
        Fail::Internal
    })?
}

// --- reading --------------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadIn {
    evidence_sha256: String,
    #[serde(default)]
    reading: Reading,
}

#[derive(Serialize)]
struct TableOut {
    evidence_sha256: String,
    format: Format,
    sheets: Vec<Sheet>,
    /// How it was read, everything worked out.
    reading: Reading,
    columns: Vec<Column>,
    /// Rows below the header.
    rows: usize,
    first_rows: Vec<RowOut>,
    notes: Vec<Note>,
    /// A first mapping; none when the columns don't say what the rows are about.
    proposed: Option<Mapping>,
    /// Saved mappings that fit.
    saved: Vec<FittingOut>,
}

#[derive(Serialize)]
struct RowOut {
    line: u32,
    /// As many as there are columns; none where a cell is empty.
    cells: Vec<Option<String>>,
}

#[derive(Serialize)]
struct FittingOut {
    /// It was saved for a table with exactly these columns.
    same_columns: bool,
    #[serde(flatten)]
    saved: SavedOut,
}

/// A file of the case as a table: how it was read, its columns and what they hold (GRAPH-009).
async fn read_table(
    State(db): State<Database>,
    State(files): State<EvidenceFiles>,
    path: PathParams,
    Json(body): Json<ReadIn>,
) -> Answer {
    importable(&db, &param(&path, "case_id"), &body.evidence_sha256).await?;
    let ReadIn { evidence_sha256, reading } = body;
    let mut out = aside(move || {
        let mut table = Table::open(files.bytes(&evidence_sha256)?, &reading)?;
        let profile = Profile::of(&mut table, None)?;
        let mut notes = std::mem::take(&mut table.notes);
        if let Some((line, count)) = table.odd_quotes() {
            let message = format!("quotes that don't pair up, in {count} rows; check them");
            notes.push(Note { line: Some(line), message });
        }
        let row = |row: &crate::table::Row| RowOut {
            line: row.line,
            cells: profile.columns.iter().map(|c| row.get(c.at).map(|cell| cell.text.clone())).collect(),
        };
        Ok(TableOut {
            evidence_sha256,
            format: table.format,
            first_rows: profile.first.iter().map(row).collect(),
            proposed: propose(&profile.columns),
            rows: profile.rows,
            columns: profile.columns,
            sheets: table.sheets,
            reading: table.reading,
            notes,
            saved: Vec::new(),
        })
    })
    .await?;
    let columns: BTreeSet<String> = out.columns.iter().map(|column| column.name.clone()).collect();
    let mut conn = db.acquire().await?;
    let fitting = saved::fitting(&mut conn, &columns, out.reading.header_row != Some(0)).await?;
    out.saved = fitting
        .into_iter()
        .map(|(saved, same_columns)| FittingOut { same_columns, saved: saved.into() })
        .collect();
    Ok(output::json(StatusCode::OK, &out))
}

// --- loading --------------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MapIn {
    evidence_sha256: String,
    #[serde(default)]
    reading: Reading,
    mapping: Mapping,
    /// The name under which the ids of several files are one set of ids (docs/03 §5.1).
    #[serde(default)]
    source: Option<String>,
}

/// A file read by a mapping, ready to preview or load.
struct Ready {
    filled: Filled,
    source: Option<String>,
    evidence_sha256: String,
    /// The reading and the mapping with nothing left open, as the import keeps them.
    used: Value,
}

async fn prepare(files: EvidenceFiles, body: MapIn) -> Result<Ready, Fail> {
    let MapIn { evidence_sha256, reading, mut mapping, source } = body;
    let source = source.map(|source| source.trim().to_owned()).filter(|source| !source.is_empty());
    if source.as_ref().is_some_and(|s| s.chars().count() > MAX_SOURCE || s.contains(char::is_control)) {
        let message = format!("at most {MAX_SOURCE} characters, none of them control characters");
        return Err(TableError::field(&["source"], message).into());
    }
    aside(move || {
        let mut table = Table::open(files.bytes(&evidence_sha256)?, &reading)?;
        let profile = Profile::of(&mut table, mapping.blanks.as_deref())?;
        let columns = profile.columns.iter().map(|column| column.name.clone()).collect();
        let errors = mapping.check(&columns);
        if !errors.is_empty() {
            return Err(TableError::Invalid(errors).into());
        }
        let filled = fill(&mut table, &profile, &mapping, &evidence_sha256)?;
        let used: BTreeSet<String> = mapping.used().into_iter().map(str::to_owned).collect();
        mapping.columns = profile
            .columns
            .iter()
            .filter(|column| used.contains(&column.name))
            .map(|column| (column.name.clone(), column.read(mapping.columns.get(&column.name))))
            .filter(|(_, read)| *read != Default::default())
            .collect();
        let used = json!({"reading": table.reading, "mapping": mapping});
        Ok(Ready { filled, source, evidence_sha256, used })
    })
    .await
}

#[derive(Serialize)]
struct PreviewOut {
    /// Rows below the header.
    rows: usize,
    /// Entities by type, links among them.
    schemata: BTreeMap<String, usize>,
    created: usize,
    updated: usize,
    unchanged: usize,
    /// Values the case doesn't have yet from this file.
    statements: i64,
    /// The first entities of each type.
    entities: Vec<EntityOut>,
    /// What isn't used, by column and reason, the most frequent first.
    left_out: Vec<LeftOut>,
    /// Columns that hold something no property takes.
    unused_columns: Vec<String>,
    /// Rows, and entities, that would not be loaded.
    skipped: usize,
    problems: Vec<ImportProblem>,
    problems_total: usize,
}

#[derive(Serialize)]
struct EntityOut {
    schema: String,
    caption: String,
    sheet: Option<String>,
    line: u32,
    /// The case shows it already.
    known: bool,
    props: BTreeMap<String, Vec<String>>,
}

/// What loading a table by a mapping would state and leave out. Writes nothing (GRAPH-009).
async fn preview_table(
    State(db): State<Database>,
    State(files): State<EvidenceFiles>,
    path: PathParams,
    Json(body): Json<MapIn>,
) -> Answer {
    let case_id = param(&path, "case_id");
    importable(&db, &case_id, &body.evidence_sha256).await?;
    let Ready { filled, source, evidence_sha256, .. } = prepare(files, body).await?;
    let Filled { batch, rows, left_out, unused } = filled;
    let what = Load { kind: KIND, evidence_sha256: &evidence_sha256, source: source.as_deref() };
    let mut conn = db.acquire().await?;
    let preview = imports::preview(&mut conn, &case_id, batch, what, SHOWN).await?;
    let entities = preview.first.into_iter().map(|entity| EntityOut {
        schema: entity.schema,
        caption: entity.caption,
        sheet: entity.place.sheet.as_deref().map(str::to_owned),
        line: entity.place.line,
        known: entity.known,
        props: entity.props,
    });
    let report = preview.report;
    let out = PreviewOut {
        rows,
        schemata: preview.schemata,
        created: report.created,
        updated: report.updated,
        unchanged: report.unchanged,
        statements: report.statements,
        entities: entities.collect(),
        left_out,
        unused_columns: unused,
        skipped: report.skipped,
        problems: report.problems,
        problems_total: report.problems_total,
    };
    Ok(output::json(StatusCode::OK, &out))
}

/// Load a table by a mapping, as an import that is listed and can be undone (GRAPH-009, GRAPH-010). One
/// transaction: all of it or nothing.
async fn import_table(
    State(db): State<Database>,
    State(files): State<EvidenceFiles>,
    path: PathParams,
    Json(body): Json<MapIn>,
) -> Answer {
    let case_id = param(&path, "case_id");
    importable(&db, &case_id, &body.evidence_sha256).await?;
    let Ready { filled, source, evidence_sha256, used } = prepare(files, body).await?;
    let what = Load { kind: KIND, evidence_sha256: &evidence_sha256, source: source.as_deref() };
    let mut tx = db.begin().await?;
    let import = imports::load(&mut tx, &case_id, filled.batch, what).await?;
    let import = imports::keep_mapping(&mut tx, &import.id, &used).await?;
    tx.commit().await?;
    Ok(import_out(&import))
}

// --- saved mappings -------------------------------------------------------------------------------

#[derive(Serialize)]
struct SavedOut {
    id: String,
    name: String,
    columns: Vec<String>,
    mapping: Mapping,
    #[serde(serialize_with = "time")]
    created_at: OffsetDateTime,
    #[serde(serialize_with = "time")]
    updated_at: OffsetDateTime,
}

impl From<Saved> for SavedOut {
    fn from(saved: Saved) -> Self {
        let Saved { id, name, columns, mapping, created_at, updated_at } = saved;
        Self { id, name, columns, mapping, created_at, updated_at }
    }
}

#[derive(Serialize)]
struct SavedList {
    items: Vec<SavedOut>,
}

/// The saved mappings, last changed first (GRAPH-009).
async fn list_mappings(State(db): State<Database>) -> Answer {
    let mut conn = db.acquire().await?;
    let items = saved::list(&mut conn).await?.into_iter().map(SavedOut::from).collect();
    Ok(output::json(StatusCode::OK, &SavedList { items }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveIn {
    name: String,
    /// All columns of the table it is for.
    columns: Vec<String>,
    mapping: Mapping,
}

fn checked_name(name: &str) -> Result<String, TableError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME || name.contains(char::is_control) {
        let message = format!("from 1 to {MAX_NAME} characters, none of them control characters");
        return Err(TableError::field(&["name"], message));
    }
    Ok(name.to_owned())
}

/// That a mapping fits the columns it is saved with, and that Postgres can keep both.
fn check_saved(columns: &[String], mapping: &Mapping) -> Result<(), TableError> {
    if columns.is_empty() || columns.len() > MAX_COLUMNS {
        return Err(TableError::field(&["columns"], format!("from 1 to {MAX_COLUMNS} columns")));
    }
    let errors = mapping.check(&columns.iter().cloned().collect());
    if !errors.is_empty() {
        return Err(TableError::Invalid(errors));
    }
    let texts =
        mapping.things.iter().flat_map(|thing| thing.props.values().flatten()).filter_map(
            |from| match from {
                ValueFrom::Text(text) => Some(text),
                ValueFrom::Joined(joined) => Some(&joined.with),
                ValueFrom::Column(_) | ValueFrom::Thing(_) => None,
            },
        );
    let marks = mapping.columns.iter().flat_map(|(name, read)| [Some(name), read.split.as_ref()]).flatten();
    let mut all = columns.iter().chain(texts).chain(marks).chain(mapping.blanks.iter().flatten());
    if all.any(|text| text.contains('\0')) {
        return Err(TableError::field(&["mapping"], "holds a null character"));
    }
    Ok(())
}

/// Save a mapping for the next file with the same columns (GRAPH-009).
async fn create_mapping(State(db): State<Database>, Json(body): Json<SaveIn>) -> Answer {
    let name = checked_name(&body.name)?;
    check_saved(&body.columns, &body.mapping)?;
    let mut tx = db.begin().await?;
    let saved = saved::create(&mut tx, &name, &body.columns, &body.mapping).await?;
    tx.commit().await?;
    Ok(output::json(StatusCode::CREATED, &SavedOut::from(saved)))
}

async fn get_mapping(State(db): State<Database>, path: PathParams) -> Answer {
    let mut conn = db.acquire().await?;
    let saved = saved::get(&mut conn, &param(&path, "mapping_id")).await?;
    Ok(output::json(StatusCode::OK, &SavedOut::from(saved)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SavePatchIn {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    columns: Option<Vec<String>>,
    #[serde(default)]
    mapping: Option<Mapping>,
}

/// Rename a saved mapping or put another in its place.
async fn update_mapping(
    State(db): State<Database>,
    path: PathParams,
    Json(body): Json<SavePatchIn>,
) -> Answer {
    let name = body.name.as_deref().map(checked_name).transpose()?;
    let mapping = match (body.columns, body.mapping) {
        (Some(columns), Some(mapping)) => {
            check_saved(&columns, &mapping)?;
            Some((columns, mapping))
        }
        (None, None) => None,
        (None, _) => return Err(TableError::field(&["columns"], "goes with the mapping").into()),
        (_, None) => return Err(TableError::field(&["mapping"], "goes with the columns").into()),
    };
    let mut tx = db.begin().await?;
    let saved = saved::update(&mut tx, &param(&path, "mapping_id"), &Patch { name, mapping }).await?;
    tx.commit().await?;
    Ok(output::json(StatusCode::OK, &SavedOut::from(saved)))
}

/// Delete a saved mapping. What was loaded with it stays.
async fn delete_mapping(State(db): State<Database>, path: PathParams) -> Answer {
    let mut tx = db.begin().await?;
    saved::delete(&mut tx, &param(&path, "mapping_id")).await?;
    tx.commit().await?;
    Ok(no_content())
}
