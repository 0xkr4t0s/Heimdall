//! The search and saved-set routes (docs/07 §2). [`router`] is mounted by `heimdall-api` under
//! `/api`, behind its operator sign-in layer, security headers and fallbacks; it needs only the
//! database from the state. A query is too long and too nested for a URL, so asking is a `POST`
//! that changes nothing.

use ::time::{Duration, OffsetDateTime};
use axum::Router;
use axum::extract::{FromRef, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use heimdall_graph::routes::input::datetime;
use heimdall_graph::routes::output::{self, time};
use heimdall_http::body::Json;
use heimdall_http::problem::no_content;
use heimdall_http::{FieldError, PathParams, Problem, QueryParams};
use heimdall_store::Database;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::across;
use crate::error::ExploreError;
use crate::query::{Count, Mark, Set, Sort, Test, View};
use crate::run::{self, Asked, Bucket, Cell, Counted, Counts, Item, Named, Page, Shown};
use crate::same;
use crate::sets::{self, EntitySet, NewSet, SetPatch};
use crate::vocabulary::vocabulary;

const DEFAULT_LIMIT: usize = 50;
pub const MAX_LIMIT: usize = 500;
const DEFAULT_BUCKETS: usize = 20;
pub const MAX_BUCKETS: usize = 200;
const MAX_NAME: usize = 200;
const MAX_NOTE: usize = 10_000;

/// The routes, for a state that holds the [`Database`] (the runtime role's pool).
pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Database: FromRef<S>,
{
    Router::new()
        .route("/explore", post(explore))
        .route("/explore/counts", post(explore_counts))
        .route("/explore/vocabulary", get(explore_vocabulary))
        .route("/entities/{entity_id}/across", get(entity_across))
        .route("/same-as", post(state_same_as))
        .route("/same-as/{word_id}", delete(withdraw_same_as))
        .route("/sets", get(list_sets).post(create_set))
        .route("/sets/{set_id}", get(get_set).patch(update_set).delete(delete_set))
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

impl From<ExploreError> for Fail {
    fn from(error: ExploreError) -> Self {
        match error {
            ExploreError::Invalid(errors) => Self::Problem(Problem::invalid(errors)),
            ExploreError::Refused { status, detail } => Self::Problem(Problem::new(status, detail)),
            ExploreError::TooSlow => Self::Problem(Problem::new(503, error.to_string())),
            other => {
                tracing::error!(module = "explore", error = %other, "explore.route_failed");
                Self::Internal
            }
        }
    }
}

impl From<sqlx::Error> for Fail {
    fn from(error: sqlx::Error) -> Self {
        ExploreError::from(error).into()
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

/// A number of the body that has to be from 1 to `max`.
fn within(name: &str, value: Option<i64>, default: usize, max: usize) -> Result<usize, ExploreError> {
    let Some(value) = value else { return Ok(default) };
    usize::try_from(value).ok().filter(|n| (1..=max).contains(n)).ok_or_else(|| {
        ExploreError::Invalid(vec![FieldError::new(["body", name], format!("from 1 to {max}"))])
    })
}

// --- asking ---------------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExploreIn {
    set: Set,
    #[serde(default)]
    columns: Vec<String>,
    #[serde(default)]
    sort: Vec<Sort>,
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    cursor: Option<String>,
}

#[derive(Serialize)]
struct PageOut {
    items: Vec<ItemOut>,
    next_cursor: Option<String>,
    total: i64,
}

#[derive(Serialize)]
struct CaseOut {
    id: String,
    title: String,
}

#[derive(Serialize)]
struct ItemOut {
    id: String,
    case: CaseOut,
    schema: String,
    caption: String,
    marks: Vec<Mark>,
    sources: Vec<String>,
    #[serde(serialize_with = "time")]
    first_seen: OffsetDateTime,
    #[serde(serialize_with = "time")]
    last_seen: OffsetDateTime,
    #[serde(serialize_with = "time")]
    updated_at: OffsetDateTime,
    values: std::collections::BTreeMap<String, CellOut>,
}

#[derive(Serialize)]
struct CellOut {
    total: usize,
    values: Vec<ShownOut>,
}

#[derive(Serialize)]
struct ShownOut {
    value: String,
    cut: bool,
    entity: Option<NamedOut>,
    sources: Vec<String>,
    evidence: Vec<String>,
}

#[derive(Serialize)]
struct NamedOut {
    id: String,
    schema: String,
    caption: String,
}

impl From<Item> for ItemOut {
    fn from(item: Item) -> Self {
        let named = |Named { id, schema, caption }| NamedOut { id, schema, caption };
        let shown = |Shown { value, cut, entity, sources, evidence }| ShownOut {
            value,
            cut,
            entity: entity.map(named),
            sources,
            evidence,
        };
        let cell =
            |Cell { total, values }| CellOut { total, values: values.into_iter().map(shown).collect() };
        Self {
            id: item.id,
            case: CaseOut { id: item.case_id, title: item.case_title },
            schema: item.schema,
            caption: item.caption,
            marks: item.marks,
            sources: item.sources,
            first_seen: item.first_seen,
            last_seen: item.last_seen,
            updated_at: item.updated_at,
            values: item.values.into_iter().map(|(prop, values)| (prop, cell(values))).collect(),
        }
    }
}

impl From<Page> for PageOut {
    fn from(page: Page) -> Self {
        Self {
            items: page.items.into_iter().map(ItemOut::from).collect(),
            next_cursor: page.next_cursor,
            total: page.total,
        }
    }
}

/// A page as `POST /explore` answers it, for the MCP server (CORE-014).
pub fn page_out(page: Page) -> Value {
    serde_json::to_value(PageOut::from(page)).unwrap_or(Value::Null)
}

/// One page of a set of entities, of one case or of all (GRAPH-011).
async fn explore(State(db): State<Database>, Json(body): Json<ExploreIn>) -> Answer {
    let limit = within("limit", body.limit, DEFAULT_LIMIT, MAX_LIMIT)?;
    let view = View { columns: body.columns, sort: body.sort };
    let mut tx = run::begin(&db).await?;
    let asked = Asked::new(&mut tx, &body.set, &["body".into(), "set".into()], None).await?;
    let page = run::page(&mut tx, &asked, &view, limit, body.cursor.as_deref()).await?;
    tx.commit().await?;
    Ok(output::json(StatusCode::OK, &PageOut::from(page)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CountsIn {
    set: Set,
    by: Vec<Count>,
    #[serde(default)]
    limit: Option<i64>,
}

#[derive(Serialize)]
struct CountsOut {
    total: i64,
    counts: Vec<CountOut>,
}

#[derive(Serialize)]
struct CountOut {
    by: Count,
    with: i64,
    values: i64,
    buckets: Vec<BucketOut>,
}

#[derive(Serialize)]
struct BucketOut {
    value: String,
    label: Option<String>,
    n: i64,
    test: Test,
}

impl CountsOut {
    fn new(by: Vec<Count>, counts: Counts) -> Self {
        let bucket = |Bucket { value, label, n, test }| BucketOut { value, label, n, test };
        let count = |(by, Counted { with, values, buckets }): (Count, Counted)| CountOut {
            by,
            with,
            values,
            buckets: buckets.into_iter().map(bucket).collect(),
        };
        Self { total: counts.total, counts: by.into_iter().zip(counts.counts).map(count).collect() }
    }
}

/// Counts by `by` as `POST /explore/counts` answers them, for the MCP server (CORE-014).
pub fn counts_out(by: Vec<Count>, counts: Counts) -> Value {
    serde_json::to_value(CountsOut::new(by, counts)).unwrap_or(Value::Null)
}

/// How many entities of a set have each value of a property, a type, a source… (GRAPH-011).
async fn explore_counts(State(db): State<Database>, Json(body): Json<CountsIn>) -> Answer {
    let limit = within("limit", body.limit, DEFAULT_BUCKETS, MAX_BUCKETS)?;
    let mut tx = run::begin(&db).await?;
    let asked = Asked::new(&mut tx, &body.set, &["body".into(), "set".into()], None).await?;
    let counts = run::counts(&mut tx, &asked, &body.by, limit).await?;
    tx.commit().await?;
    Ok(output::json(StatusCode::OK, &CountsOut::new(body.by, counts)))
}

/// The types and properties a query can name.
async fn explore_vocabulary() -> Response {
    output::json(StatusCode::OK, &vocabulary())
}

// --- one thing across cases -----------------------------------------------------------------------

/// The moment `at` names: a time, or a day, which means its end in UTC.
fn moment(text: &str) -> Result<OffsetDateTime, ExploreError> {
    let invalid = |msg: String| ExploreError::Invalid(vec![FieldError::new(["query", "at"], msg)]);
    let mut at = datetime(text).map_err(invalid)?;
    let day = text.len() == 10 && text.bytes().filter(|b| *b == b'-').count() == 2;
    if day {
        at = at.saturating_add(Duration::days(1)) - Duration::microseconds(1);
    }
    let now = heimdall_core::timeutil::utcnow();
    match at <= now {
        true => Ok(at),
        // Today isn't over; it is meant as far as it goes.
        false if day && at - Duration::days(1) < now => Ok(now),
        false => Err(invalid("a date in the past, or none for now".to_owned())),
    }
}

/// One thing in every case that knows it, now or as it was on a past date (GRAPH-013).
async fn entity_across(State(db): State<Database>, path: PathParams, query: QueryParams) -> Answer {
    let at = query.get("at").map(moment).transpose()?;
    let id = path.get("entity_id").unwrap_or_default().to_owned();
    let mut tx = run::begin(&db).await?;
    let found = across::across(&mut tx, &id, &None, at).await?;
    tx.commit().await?;
    Ok(output::json(StatusCode::OK, &found))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SameAsIn {
    a: String,
    b: String,
    same: bool,
    #[serde(default)]
    note: String,
}

#[derive(Serialize)]
struct SameAsOut {
    id: String,
    a: String,
    b: String,
    same: bool,
    note: String,
    #[serde(serialize_with = "time")]
    decided_at: OffsetDateTime,
}

/// Say that two entities of different cases are the same, or aren't (GRAPH-013).
async fn state_same_as(State(db): State<Database>, Json(body): Json<SameAsIn>) -> Answer {
    let (_, note) = words(None, Some(body.note))?;
    let mut tx = db.begin().await?;
    let (word, new) = same::state(&mut tx, &body.a, &body.b, body.same, &note.unwrap_or_default()).await?;
    tx.commit().await?;
    let out = SameAsOut {
        id: word.id,
        a: word.entity_a,
        b: word.entity_b,
        same: word.same,
        note: word.note,
        decided_at: word.decided_at,
    };
    Ok(output::json(if new { StatusCode::CREATED } else { StatusCode::OK }, &out))
}

/// Take back what was said about two entities.
async fn withdraw_same_as(State(db): State<Database>, path: PathParams) -> Answer {
    let mut tx = db.begin().await?;
    same::withdraw(&mut tx, path.get("word_id").unwrap_or_default()).await?;
    tx.commit().await?;
    Ok(no_content())
}

// --- saved sets -----------------------------------------------------------------------------------

#[derive(Serialize)]
struct SetOut {
    id: String,
    case_id: Option<String>,
    name: String,
    note: String,
    /// `query` or `list`.
    kind: &'static str,
    set: Option<Set>,
    columns: Vec<String>,
    sort: Vec<Sort>,
    size: Option<i64>,
    #[serde(serialize_with = "time")]
    created_at: OffsetDateTime,
    #[serde(serialize_with = "time")]
    updated_at: OffsetDateTime,
}

impl From<EntitySet> for SetOut {
    fn from(set: EntitySet) -> Self {
        Self {
            id: set.id,
            case_id: set.case_id,
            name: set.name,
            note: set.note,
            kind: if set.query.is_some() { "query" } else { "list" },
            set: set.query,
            columns: set.view.columns,
            sort: set.view.sort,
            size: set.size,
            created_at: set.created_at,
            updated_at: set.updated_at,
        }
    }
}

#[derive(Serialize)]
struct SetsOut {
    items: Vec<SetOut>,
}

/// The saved sets, last changed first (GRAPH-011).
async fn list_sets(State(db): State<Database>, query: QueryParams) -> Answer {
    let mut conn = db.acquire().await?;
    let found = sets::list(&mut conn, query.get("case_id")).await?;
    Ok(output::json(StatusCode::OK, &SetsOut { items: found.into_iter().map(SetOut::from).collect() }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetIn {
    name: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    case_id: Option<String>,
    set: Set,
    #[serde(default)]
    fixed: bool,
    #[serde(default)]
    columns: Vec<String>,
    #[serde(default)]
    sort: Vec<Sort>,
}

/// The name without the spaces around it, and the note, or what is wrong with them.
fn words(
    name: Option<String>,
    note: Option<String>,
) -> Result<(Option<String>, Option<String>), ExploreError> {
    let mut errors = Vec::new();
    let name = name.map(|name| name.trim().to_owned());
    if name.as_ref().is_some_and(|name| name.is_empty() || name.chars().count() > MAX_NAME) {
        errors.push(FieldError::new(["body", "name"], format!("from 1 to {MAX_NAME} characters")));
    }
    if name.as_ref().is_some_and(|name| name.contains(char::is_control)) {
        errors.push(FieldError::new(["body", "name"], "a name has no control characters"));
    }
    if note.as_ref().is_some_and(|note| note.chars().count() > MAX_NOTE || note.contains('\0')) {
        let message = format!("at most {MAX_NOTE} characters, none of them null");
        errors.push(FieldError::new(["body", "note"], message));
    }
    if errors.is_empty() { Ok((name, note)) } else { Err(ExploreError::Invalid(errors)) }
}

/// Save a set, as a query or as a fixed list (GRAPH-011).
async fn create_set(State(db): State<Database>, Json(body): Json<SetIn>) -> Answer {
    let (name, note) = words(Some(body.name), Some(body.note))?;
    let new = NewSet {
        case_id: body.case_id,
        name: name.unwrap_or_default(),
        note: note.unwrap_or_default(),
        set: body.set,
        fixed: body.fixed,
        view: View { columns: body.columns, sort: body.sort },
    };
    let mut tx = db.begin().await?;
    run::tune(&mut tx).await?;
    let set = sets::create(&mut tx, &new).await?;
    tx.commit().await?;
    Ok(output::json(StatusCode::CREATED, &SetOut::from(set)))
}

fn set_id(path: &PathParams) -> String {
    path.get("set_id").unwrap_or_default().to_owned()
}

async fn get_set(State(db): State<Database>, path: PathParams) -> Answer {
    let mut conn = db.acquire().await?;
    let set = sets::get(&mut conn, &set_id(&path)).await?;
    Ok(output::json(StatusCode::OK, &SetOut::from(set)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetPatchIn {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    set: Option<Set>,
    #[serde(default)]
    columns: Option<Vec<String>>,
    #[serde(default)]
    sort: Option<Vec<Sort>>,
    #[serde(default)]
    add: Vec<String>,
    #[serde(default)]
    remove: Vec<String>,
}

/// Rename a saved set, change its query, or add to and remove from its list.
async fn update_set(State(db): State<Database>, path: PathParams, Json(body): Json<SetPatchIn>) -> Answer {
    let (name, note) = words(body.name, body.note)?;
    let id = set_id(&path);
    let mut tx = db.begin().await?;
    run::tune(&mut tx).await?;
    let view = if body.columns.is_some() || body.sort.is_some() {
        let now = sets::get(&mut tx, &id).await?.view;
        Some(View { columns: body.columns.unwrap_or(now.columns), sort: body.sort.unwrap_or(now.sort) })
    } else {
        None
    };
    let patch = SetPatch { name, note, set: body.set, view, add: body.add, remove: body.remove };
    let set = sets::update(&mut tx, &id, &patch).await?;
    tx.commit().await?;
    Ok(output::json(StatusCode::OK, &SetOut::from(set)))
}

/// Delete a saved set. Its entities stay.
async fn delete_set(State(db): State<Database>, path: PathParams) -> Answer {
    let mut tx = db.begin().await?;
    sets::delete(&mut tx, &set_id(&path)).await?;
    tx.commit().await?;
    Ok(no_content())
}
