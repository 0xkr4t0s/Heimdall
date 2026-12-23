//! Loads of a file's entities as batches (GRAPH-010, ADR-0055).
//!
//! A reader of some file format puts what the file says into a [`Batch`], each value with its
//! [`Place`]; [`load`] states the batch in a case in one go and records it as an [`Import`]. Every
//! statement is linked to the imports that state it, so [`undo`] can take back what only that import
//! stated. Entity streams are read by [`crate::stream::read`].

mod load;
mod prepare;
mod preview;
pub(crate) mod undo;

use std::collections::HashMap;
use std::sync::Arc;

use heimdall_ftm::{Schema, model};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::error::{GraphError, Result};
use crate::pytext::prefix;

pub use load::{Load, load};
pub use prepare::id_under_source;
pub use preview::{Preview, Previewed, preview};
pub use undo::{UndoReport, undo};

/// The most entities one load takes: it is one transaction, and the case waits for it.
pub const MAX_ENTITIES: usize = 150_000;
/// The most property values one load takes.
pub const MAX_VALUES: usize = 600_000;
/// Problems reported one by one; the rest are only counted.
const MAX_PROBLEMS: usize = 200;

/// Where in a file something stands.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Place {
    /// The sheet of a workbook; `None` for a file that has no sheets.
    pub sheet: Option<Arc<str>>,
    /// The line of a text file or the row of a sheet, counted from 1.
    pub line: u32,
}

impl Place {
    pub fn line(line: u32) -> Self {
        Self { sheet: None, line }
    }
}

/// Something in the file that wasn't loaded, and where.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportProblem {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<String>,
    /// Counted from 1. For an entity spread over several lines, its first.
    pub line: u32,
    /// The entity's id in the file, when the line has one.
    pub entity: Option<String>,
    pub message: String,
}

/// The first `MAX_PROBLEMS` problems, and how many there were.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Problems {
    listed: Vec<ImportProblem>,
    total: usize,
}

impl Problems {
    fn add(&mut self, place: &Place, entity: Option<&str>, message: impl Into<String>) {
        self.total += 1;
        if self.listed.len() < MAX_PROBLEMS {
            self.listed.push(ImportProblem {
                sheet: place.sheet.as_deref().map(str::to_owned),
                line: place.line,
                entity: entity.map(|id| prefix(id, 200).to_owned()),
                message: message.into(),
            });
        }
    }
}

/// A value as the file has it, not yet cleaned.
#[derive(Debug, Clone)]
struct Cell {
    text: String,
    place: Place,
}

/// An entity of the file: everything it says under one id.
#[derive(Debug, Clone)]
struct BatchEntity {
    id: String,
    place: Place,
    schema: &'static Schema,
    props: Vec<(String, Vec<Cell>)>,
}

/// What a file says, ready to load.
#[derive(Debug, Clone, Default)]
pub struct Batch {
    entities: Vec<BatchEntity>,
    index: HashMap<String, usize>,
    values: usize,
    /// Lines or rows that hold something.
    lines: usize,
    /// Those that couldn't be read as an entity.
    skipped: usize,
    problems: Problems,
}

impl Batch {
    pub fn new() -> Self {
        Self::default()
    }

    /// Count a line or row that holds something.
    pub fn count_line(&mut self) {
        self.lines += 1;
    }

    /// Report something left out at `place`.
    pub fn report(&mut self, place: &Place, entity: Option<&str>, message: impl Into<String>) {
        self.problems.add(place, entity, message);
    }

    /// Count a line or row that gives no entity; its problem is reported apart.
    pub fn skip_line(&mut self) {
        self.skipped += 1;
    }

    /// The entity `id` of the file has these values, as text. Ids are the file's own: an entity-typed
    /// property names another entity of the file, or one of the case, by its id. The same id again
    /// adds to the entity, under the more specific of the two schemata; when neither schema is a kind
    /// of the other, that is reported and the line skipped. Refused (413) when it is more than one load
    /// takes.
    pub fn add(
        &mut self,
        id: String,
        schema: &'static Schema,
        place: &Place,
        props: Vec<(String, Vec<String>)>,
    ) -> Result<()> {
        self.values += props.iter().map(|(_, values)| values.len()).sum::<usize>();
        if self.values > MAX_VALUES {
            return Err(too_large(format!("{MAX_VALUES} property values")));
        }
        let cells = |values: Vec<String>| -> Vec<Cell> {
            values.into_iter().map(|text| Cell { text, place: place.clone() }).collect()
        };
        let Some(&known) = self.index.get(&id) else {
            if self.entities.len() == MAX_ENTITIES {
                return Err(too_large(format!("{MAX_ENTITIES} entities")));
            }
            self.index.insert(id.clone(), self.entities.len());
            let props = props.into_iter().map(|(prop, values)| (prop, cells(values))).collect();
            self.entities.push(BatchEntity { id, place: place.clone(), schema, props });
            return Ok(());
        };
        let first = &mut self.entities[known];
        let Ok(schema) = model().common_schema(&first.schema.name, &schema.name) else {
            let message =
                format!("a {} here and a {} on line {}", schema.name, first.schema.name, first.place.line);
            self.problems.add(place, Some(&id), message);
            self.skipped += 1;
            return Ok(());
        };
        first.schema = schema;
        for (prop, more) in props {
            match first.props.iter_mut().find(|(p, _)| *p == prop) {
                Some((_, values)) => values.extend(cells(more)),
                None => first.props.push((prop, cells(more))),
            }
        }
        Ok(())
    }

    /// The first problem, when the file gave no entity at all.
    pub fn why_empty(&self) -> Option<String> {
        self.entities.is_empty().then(|| {
            self.problems
                .listed
                .first()
                .map_or_else(|| "the file is empty".to_owned(), |p| format!("line {}: {}", p.line, p.message))
        })
    }
}

fn too_large(what: String) -> GraphError {
    GraphError::new(
        413,
        format!("the file holds more than {what}; import it in parts, all with the same source"),
    )
}

/// What a load did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportReport {
    /// Lines or rows of the file that hold something.
    pub lines: usize,
    /// Entities the case shows since this load.
    pub created: usize,
    /// Entities the case already showed that got statements.
    pub updated: usize,
    /// Entities the case already showed with everything the file says.
    pub unchanged: usize,
    /// Lines and entities of the file that weren't loaded; each has a problem.
    pub skipped: usize,
    pub statements: i64,
    /// Entities merged because of what the load stated.
    pub merged: usize,
    /// Pairs that may be one thing, for the operator to decide.
    pub suggested: usize,
    /// Such pairs beyond what one load suggests.
    pub suggestions_left_out: usize,
    /// What was left out and why: at most the first 200.
    pub problems: Vec<ImportProblem>,
    pub problems_total: usize,
}

/// One load of a file into a case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    pub id: String,
    pub case_id: String,
    /// What was read: `ftm` for an entity stream.
    pub kind: String,
    pub evidence_sha256: String,
    /// The file's name, when the evidence item has one.
    pub file_name: Option<String>,
    pub source: Option<String>,
    pub actor: String,
    pub created_at: OffsetDateTime,
    pub report: ImportReport,
    pub undone_at: Option<OffsetDateTime>,
    pub undone: Option<UndoReport>,
    /// How a table was read and what its columns were taken for (GRAPH-009).
    pub mapping: Option<serde_json::Value>,
}

struct Row {
    id: String,
    case_id: String,
    kind: String,
    evidence_sha256: String,
    file_name: Option<String>,
    source: Option<String>,
    actor: String,
    created_at: OffsetDateTime,
    report: serde_json::Value,
    undone_at: Option<OffsetDateTime>,
    undo_report: Option<serde_json::Value>,
    mapping: Option<serde_json::Value>,
}

impl From<Row> for Import {
    fn from(row: Row) -> Self {
        Self {
            id: row.id,
            case_id: row.case_id,
            kind: row.kind,
            evidence_sha256: row.evidence_sha256,
            file_name: row.file_name,
            source: row.source,
            actor: row.actor,
            created_at: row.created_at,
            report: serde_json::from_value(row.report).unwrap_or_default(),
            undone_at: row.undone_at,
            mapping: row.mapping,
            undone: row.undo_report.and_then(|report| serde_json::from_value(report).ok()),
        }
    }
}

/// The case's imports, newest first, undone ones included.
pub async fn list(conn: &mut PgConnection, case_id: &str) -> Result<Vec<Import>> {
    let rows = sqlx::query_as!(
        Row,
        r#"SELECT i.id, i.case_id, i.kind, i.evidence_sha256, ev.original_name AS "file_name?", i.source, i.actor,
                  i.created_at, i.report, i.undone_at, i.undo_report, i.mapping
           FROM graph.import i
           JOIN evidence.item ev ON ev.sha256 = i.evidence_sha256 AND ev.case_id = i.case_id
           WHERE i.case_id = $1 ORDER BY i.created_at DESC, i.id DESC"#,
        case_id,
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows.into_iter().map(Import::from).collect())
}

/// One import.
pub async fn get(conn: &mut PgConnection, import_id: &str) -> Result<Import> {
    let row = sqlx::query_as!(
        Row,
        r#"SELECT i.id, i.case_id, i.kind, i.evidence_sha256, ev.original_name AS "file_name?", i.source, i.actor,
                  i.created_at, i.report, i.undone_at, i.undo_report, i.mapping
           FROM graph.import i
           JOIN evidence.item ev ON ev.sha256 = i.evidence_sha256 AND ev.case_id = i.case_id
           WHERE i.id = $1"#,
        import_id,
    )
    .fetch_optional(&mut *conn)
    .await?;
    row.map(Import::from).ok_or_else(|| GraphError::new(404, "import not found"))
}

/// Keep with an import how its table was read, in the transaction that made it.
pub async fn keep_mapping(
    conn: &mut PgConnection,
    import_id: &str,
    mapping: &serde_json::Value,
) -> Result<Import> {
    sqlx::query!("UPDATE graph.import SET mapping = $2 WHERE id = $1", import_id, mapping)
        .execute(&mut *conn)
        .await?;
    get(conn, import_id).await
}

/// Where an import found a statement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Origin {
    pub import_id: String,
    pub sheet: Option<String>,
    pub line: i32,
}

/// The imports that state these statements and still stand, oldest first, by statement.
pub async fn origins(conn: &mut PgConnection, statement_ids: &[i64]) -> Result<HashMap<i64, Vec<Origin>>> {
    let rows = sqlx::query!(
        "SELECT l.statement_id, l.import_id, l.sheet, l.line FROM graph.import_statement l \
         JOIN graph.import i ON i.id = l.import_id \
         WHERE l.statement_id = ANY($1::bigint[]) AND i.undone_at IS NULL ORDER BY i.created_at, i.id",
        statement_ids,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut out: HashMap<i64, Vec<Origin>> = HashMap::new();
    for row in rows {
        let origin = Origin { import_id: row.import_id, sheet: row.sheet, line: row.line };
        out.entry(row.statement_id).or_default().push(origin);
    }
    Ok(out)
}
