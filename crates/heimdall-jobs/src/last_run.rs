//! How a tool's or a recipe's last run on something ended (UI-011): what the pivots of an entity,
//! its recipes and the tools of an evidence item show beside each, so that nobody runs one again to
//! find out.
//!
//! A run is found by its input: it took the same values in the fields asked for, whatever its other
//! settings were, and whoever started it (a job, a recipe, a monitor, an investigation).

use std::collections::HashMap;

use serde::Serialize;
use serde_json::{Map, Value};
use sqlx::PgConnection;
use sqlx::types::Json;
use time::OffsetDateTime;

use heimdall_graph::routes::output;

use crate::recipe::{Phase, RecipeState};

/// The results of one kind a run left.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Found {
    pub kind: String,
    pub count: i64,
    /// How many things they found. A tool that always answers, such as OCR on a picture without
    /// text, has a result and 0 here.
    pub found: i64,
    /// What a result says in one word where a count can't: the state of Content Credentials, and
    /// which of position, camera, time and software the metadata has.
    pub says: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LastRun {
    pub run_id: String,
    pub job_id: String,
    pub status: String,
    pub error_class: Option<String>,
    pub error_message: Option<String>,
    #[serde(serialize_with = "output::time")]
    pub created_at: OffsetDateTime,
    #[serde(serialize_with = "output::opt_time")]
    pub finished_at: Option<OffsetDateTime>,
    pub results: Vec<Found>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LastJob {
    pub job_id: String,
    pub status: String,
    /// It waits for the operator's choice.
    pub waiting: bool,
    #[serde(serialize_with = "output::time")]
    pub created_at: OffsetDateTime,
    #[serde(serialize_with = "output::opt_time")]
    pub finished_at: Option<OffsetDateTime>,
}

/// What was asked of whom: an adapter or a recipe, and the fields its input must have.
pub type Asked = (String, Map<String, Value>);

fn columns(asked: &[Asked]) -> (Vec<String>, Vec<Value>) {
    asked.iter().map(|(name, input)| (name.clone(), Value::Object(input.clone()))).unzip()
}

/// The last run in the case of each of `asked`, in their order.
pub async fn last_runs(
    conn: &mut PgConnection,
    case_id: &str,
    asked: &[Asked],
) -> Result<Vec<Option<LastRun>>, sqlx::Error> {
    let mut out: Vec<Option<LastRun>> = vec![None; asked.len()];
    if asked.is_empty() {
        return Ok(out);
    }
    let (names, inputs) = columns(asked);
    // The case's runs first: asked per tool, Postgres walks every case's runs from the newest back.
    let rows = sqlx::query!(
        r#"WITH mine AS MATERIALIZED (
               SELECT a.id, a.job_id, a.adapter, a.input, a.status, a.error_class, a.error_message, a.finished_at,
                      j.created_at
               FROM jobs.job j JOIN jobs.adapter_run a ON a.job_id = j.id
               WHERE j.case_id = $1 AND a.adapter = ANY($2)
           )
           SELECT DISTINCT ON (w.n) w.n AS "n!", r.id AS "id!", r.job_id AS "job_id!", r.status AS "status!",
                  r.error_class, r.error_message, r.created_at AS "created_at!", r.finished_at
           FROM unnest($2::text[], $3::jsonb[]) WITH ORDINALITY AS w(adapter, input, n)
           JOIN mine r ON r.adapter = w.adapter AND r.input @> w.input
           ORDER BY w.n, r.id DESC"#,
        case_id,
        &names,
        &inputs,
    )
    .fetch_all(&mut *conn)
    .await?;
    let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
    let mut results = results_of(&mut *conn, &ids).await?;
    for r in rows {
        let at = usize::try_from(r.n - 1).unwrap_or(usize::MAX);
        let Some(slot) = out.get_mut(at) else { continue };
        *slot = Some(LastRun {
            // Two of `asked` can be answered by one run.
            results: results.get_mut(&r.id).cloned().unwrap_or_default(),
            run_id: r.id,
            job_id: r.job_id,
            status: r.status,
            error_class: r.error_class,
            error_message: r.error_message,
            created_at: r.created_at,
            finished_at: r.finished_at,
        });
    }
    Ok(out)
}

/// What each run's results come to. The payloads stay in the database: a transcript can be long.
async fn results_of(
    conn: &mut PgConnection,
    runs: &[String],
) -> Result<HashMap<String, Vec<Found>>, sqlx::Error> {
    let mut out: HashMap<String, Vec<Found>> = HashMap::new();
    if runs.is_empty() {
        return Ok(out);
    }
    let rows = sqlx::query!(
        r#"SELECT run_id, kind, count(*) AS "count!",
                  sum(CASE kind
                      WHEN 'OcrText' THEN (coalesce(payload->>'text', '') ~ '\S')::int
                      WHEN 'Transcript' THEN (coalesce(payload->>'text', '') ~ '\S')::int
                      WHEN 'ExtractionResult' THEN
                          CASE jsonb_typeof(payload->'entities') WHEN 'array'
                          THEN jsonb_array_length(payload->'entities') ELSE 0 END
                      WHEN 'ForensicCheck' THEN
                          (coalesce(payload->'regions', '[]'::jsonb) NOT IN ('[]'::jsonb, 'null'::jsonb))::int
                      WHEN 'ContentCredentials' THEN (coalesce(payload->>'status', 'none') <> 'none')::int
                      WHEN 'MediaMetadata' THEN (says <> '')::int
                      ELSE 1 END)::bigint AS "found!",
                  coalesce(string_agg(DISTINCT nullif(says, ''), ','), '') AS "says!"
           FROM (
               SELECT run_id, kind, payload, CASE kind
                   WHEN 'ContentCredentials' THEN coalesce(payload->>'status', '')
                   WHEN 'Transcript' THEN
                       CASE payload->>'own_model' WHEN 'missing' THEN 'needs_model' ELSE '' END
                   WHEN 'MediaMetadata' THEN concat_ws(',',
                       CASE jsonb_typeof(payload->'gps') WHEN 'object' THEN 'position' END,
                       CASE jsonb_typeof(payload->'device') WHEN 'object' THEN 'camera' END,
                       CASE jsonb_typeof(payload->'created') WHEN 'object' THEN 'time' END,
                       CASE WHEN jsonb_typeof(payload->'software') = 'array'
                                 AND payload->'software' <> '[]'::jsonb THEN 'software' END)
                   ELSE '' END AS says
               FROM jobs.run_result WHERE run_id = ANY($1)
           ) r
           GROUP BY run_id, kind ORDER BY run_id, kind"#,
        runs,
    )
    .fetch_all(&mut *conn)
    .await?;
    for r in rows {
        out.entry(r.run_id).or_default().push(Found {
            kind: r.kind,
            count: r.count,
            found: r.found,
            says: r.says.split(',').filter(|s| !s.is_empty()).map(str::to_owned).collect(),
        });
    }
    Ok(out)
}

/// The last job in the case of each recipe of `asked`, in their order.
pub async fn last_recipe_jobs(
    conn: &mut PgConnection,
    case_id: &str,
    asked: &[Asked],
) -> Result<Vec<Option<LastJob>>, sqlx::Error> {
    let mut out: Vec<Option<LastJob>> = vec![None; asked.len()];
    if asked.is_empty() {
        return Ok(out);
    }
    let (names, inputs) = columns(asked);
    // The recipe's own reading of its input, which has a value written its way.
    let rows = sqlx::query!(
        r#"WITH mine AS MATERIALIZED (
               SELECT id, recipe, status, created_at, finished_at, recipe_state FROM jobs.job
               WHERE case_id = $1 AND recipe = ANY($2) AND recipe_state IS NOT NULL
           )
           SELECT DISTINCT ON (w.n) w.n AS "n!", j.id AS "id!", j.status AS "status!",
                  j.created_at AS "created_at!", j.finished_at,
                  j.recipe_state AS "recipe_state!: Json<RecipeState>"
           FROM unnest($2::text[], $3::jsonb[]) WITH ORDINALITY AS w(recipe, input, n)
           JOIN mine j ON j.recipe = w.recipe AND j.recipe_state->'input' @> w.input
           ORDER BY w.n, j.id DESC"#,
        case_id,
        &names,
        &inputs,
    )
    .fetch_all(&mut *conn)
    .await?;
    for r in rows {
        let at = usize::try_from(r.n - 1).unwrap_or(usize::MAX);
        let Some(slot) = out.get_mut(at) else { continue };
        *slot = Some(LastJob {
            job_id: r.id,
            status: r.status,
            waiting: r.recipe_state.phase == Phase::Waiting,
            created_at: r.created_at,
            finished_at: r.finished_at,
        });
    }
    Ok(out)
}
