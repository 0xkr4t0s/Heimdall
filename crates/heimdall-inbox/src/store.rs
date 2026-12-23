//! The reads behind the inbox, on the caller's connection (one snapshot, see [`crate::routes`]).
//!
//! What waits follows the lists the operator acts on: `heimdall-graph` for proposals and merge
//! suggestions, the agent's own `wait` for an investigation. Archived cases ask for nothing, except
//! a run that already stands at a page: its browser is open until someone passes the check or it
//! times out.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use heimdall_geoint_types::AgentState;
use heimdall_graph::routes::output::{opt_time, time};
use serde::Serialize;
use serde_json::Value;
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};

use crate::about::{self, About, Named, Names};

/// The most items of one kind in an answer; the totals count all of them.
pub const MAX_ITEMS: i64 = 200;

/// The case an item belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CaseRef {
    pub id: String,
    pub title: String,
}

/// A list cut at [`MAX_ITEMS`], and how many there are.
#[derive(Debug)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub total: i64,
}

/// One thing that waits for the operator. `id` names it for as long as it waits.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Waiting {
    Run(WaitingRun),
    Alerts(WaitingAlerts),
    Recipe(WaitingRecipe),
    Investigation(WaitingInvestigation),
    Proposals(WaitingProposals),
    Merge(WaitingMerge),
}

/// A run stopped at something only a person can pass (UI-003). `POST /runs/{run_id}/handoff` opens
/// its browser, `POST /runs/{run_id}/resume` lets it carry on, `POST /jobs/{job_id}/cancel` ends it.
#[derive(Debug, Serialize)]
pub struct WaitingRun {
    pub id: String,
    pub case: CaseRef,
    #[serde(serialize_with = "time")]
    pub since: OffsetDateTime,
    /// When the run gives up.
    #[serde(serialize_with = "opt_time")]
    pub expires_at: Option<OffsetDateTime>,
    pub run_id: String,
    pub job_id: String,
    /// Set when the geolocation agent started the job.
    pub investigation_id: Option<String>,
    pub adapter: String,
    /// What the run asks for, in its own words.
    pub reason: String,
    pub about: About,
}

/// The unseen alerts of one monitor, or about one lasting condition such as damaged evidence
/// (CORE-009). `POST /alerts/seen` with their ids deals with them.
#[derive(Debug, Serialize)]
pub struct WaitingAlerts {
    pub id: String,
    /// `None` when they are about no single case.
    pub case: Option<CaseRef>,
    /// When the newest came, so that an item put off comes back with the next alert.
    #[serde(serialize_with = "time")]
    pub since: OffsetDateTime,
    pub monitor_id: Option<String>,
    /// The newest alert's kind (`monitors.alert.kind`) and title.
    pub alert_kind: String,
    pub title: String,
    /// The worst of them.
    pub severity: String,
    /// The newest 200.
    pub alert_ids: Vec<String>,
    pub alerts: i64,
}

/// A recipe that asks the operator to choose images (docs/07 §3). `GET /jobs/{job_id}/recipe` has
/// the options, `POST /jobs/{job_id}/recipe/answer` takes the choice.
#[derive(Debug, Serialize)]
pub struct WaitingRecipe {
    pub id: String,
    pub case: CaseRef,
    #[serde(serialize_with = "time")]
    pub since: OffsetDateTime,
    pub job_id: String,
    /// The recipe's name (`new_video`).
    pub recipe: String,
    /// What it asks, in its own words.
    pub prompt: String,
    /// How many images there are to choose from.
    pub options: i64,
    pub about: About,
}

/// The best place still open.
#[derive(Debug, Serialize)]
pub struct Leading {
    pub candidate_id: String,
    pub label: String,
    pub score: Option<f64>,
}

/// An investigation whose agent waits (docs/13 §4.2).
#[derive(Debug, Serialize)]
pub struct WaitingInvestigation {
    pub id: String,
    pub case: CaseRef,
    #[serde(serialize_with = "time")]
    pub since: OffsetDateTime,
    pub investigation_id: String,
    pub title: String,
    /// The picture, video or text it is about; `None` for one that has only a goal.
    pub subject: Option<Named>,
    /// What a case investigation should find out (AI-009); `None` for the place of a picture.
    pub goal: Option<String>,
    /// `None` only when the stored state can't be read.
    pub reason: Option<&'static str>,
    pub detail: String,
    /// `outside_tools` and `private_values`: the tools the held calls would run, and how many calls are held.
    pub tools: Vec<String>,
    pub held_calls: usize,
    /// Candidates neither confirmed, rejected nor ruled out.
    pub open_candidates: i64,
    pub leading: Option<Leading>,
}

/// The open AI proposals of one run (AI-002). Each is decided at `/ai/proposals/{id}`.
#[derive(Debug, Serialize)]
pub struct WaitingProposals {
    pub id: String,
    pub case: CaseRef,
    #[serde(serialize_with = "time")]
    pub since: OffsetDateTime,
    pub run_id: String,
    pub job_id: String,
    /// Set when the agent of an investigation proposed them (AI-009).
    pub investigation_id: Option<String>,
    pub adapter: String,
    pub about: About,
    pub proposal_ids: Vec<String>,
    /// How many of the proposed entities have each schema.
    pub schemas: BTreeMap<String, usize>,
    pub statements: i64,
}

/// One of the two entities of a merge suggestion.
#[derive(Debug, Serialize)]
pub struct EntityRef {
    pub id: String,
    pub schema: String,
    pub caption: String,
}

/// An open merge suggestion (GRAPH-003), decided at
/// `/cases/{case_id}/merge-suggestions/{suggestion_id}`.
#[derive(Debug, Serialize)]
pub struct WaitingMerge {
    pub id: String,
    pub case: CaseRef,
    #[serde(serialize_with = "time")]
    pub since: OffsetDateTime,
    pub suggestion_id: String,
    pub reason: String,
    pub score: f64,
    pub a: EntityRef,
    pub b: EntityRef,
}

/// Work that goes on without the operator. An investigation's rounds and tool calls are part of it,
/// not jobs of their own, and a monitor's checks are routine: only what they find is worth a line.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Running {
    Investigation(RunningInvestigation),
    Job(RunningJob),
}

#[derive(Debug, Serialize)]
pub struct RunningInvestigation {
    pub id: String,
    pub case: CaseRef,
    /// When the operator last set the agent going.
    #[serde(serialize_with = "time")]
    pub since: OffsetDateTime,
    pub investigation_id: String,
    pub title: String,
    /// The picture, video or text it is about; `None` for one that has only a goal.
    pub subject: Option<Named>,
    /// What a case investigation should find out (AI-009); `None` for the place of a picture.
    pub goal: Option<String>,
    pub round: i64,
    pub phase: &'static str,
}

#[derive(Debug, Serialize)]
pub struct RunningJob {
    pub id: String,
    pub case: CaseRef,
    #[serde(serialize_with = "time")]
    pub since: OffsetDateTime,
    pub job_id: String,
    pub recipe: Option<String>,
    pub adapters: Vec<String>,
    /// `queued` until its first run starts.
    pub status: String,
    pub about: About,
    pub runs: i64,
    pub runs_ended: i64,
}

/// A run that failed, and why.
#[derive(Debug, Serialize)]
pub struct Failure {
    pub run_id: String,
    pub adapter: String,
    pub error_class: Option<String>,
    /// At most 500 characters.
    pub error_message: Option<String>,
}

/// A job that ended. The agent's rounds and tool calls are left out: what they came to is the
/// investigation's, and a failed round is why it waits. So are a monitor's checks, which raise alerts.
#[derive(Debug, Serialize)]
pub struct Finished {
    pub id: String,
    pub case: CaseRef,
    #[serde(serialize_with = "time")]
    pub finished_at: OffsetDateTime,
    pub job_id: String,
    pub recipe: Option<String>,
    pub adapters: Vec<String>,
    /// `succeeded`, `partial`, `failed` or `cancelled`.
    pub status: String,
    pub about: About,
    pub results: i64,
    pub failures: Vec<Failure>,
}

/// The names of the evidence items the inputs name first.
async fn names<'a>(
    conn: &mut PgConnection,
    inputs: impl Iterator<Item = (&'a str, &'a Value)>,
) -> Result<Names, sqlx::Error> {
    let (cases, shas): (Vec<String>, Vec<String>) = inputs
        .filter_map(|(case_id, input)| {
            about::evidence_of(input).first().map(|sha| (case_id.to_owned(), (*sha).to_owned()))
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .unzip();
    if shas.is_empty() {
        return Ok(Names::new());
    }
    let rows = sqlx::query!(
        "SELECT i.case_id, i.sha256, i.original_name FROM evidence.item i \
         JOIN unnest($1::varchar[], $2::varchar[]) AS w(case_id, sha256) \
           ON i.case_id = w.case_id AND i.sha256 = w.sha256",
        &cases,
        &shas
    )
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().map(|r| ((r.case_id, r.sha256), r.original_name)).collect())
}

/// Everything that waits: runs first, because they time out, then alerts, the worst first, then
/// recipes, investigations, proposals and merge suggestions, what has waited longest first within a
/// kind.
pub async fn waiting(conn: &mut PgConnection) -> Result<Page<Waiting>, sqlx::Error> {
    let runs = waiting_runs(conn).await?;
    let alerts = waiting_alerts(conn).await?;
    let recipes = waiting_recipes(conn).await?;
    let investigations = waiting_investigations(conn).await?;
    let proposals = waiting_proposals(conn).await?;
    let merges = waiting_merges(conn).await?;
    let total =
        runs.total + alerts.total + recipes.total + investigations.total + proposals.total + merges.total;
    let items = runs
        .items
        .into_iter()
        .map(Waiting::Run)
        .chain(alerts.items.into_iter().map(Waiting::Alerts))
        .chain(recipes.items.into_iter().map(Waiting::Recipe))
        .chain(investigations.items.into_iter().map(Waiting::Investigation))
        .chain(proposals.items.into_iter().map(Waiting::Proposals))
        .chain(merges.items.into_iter().map(Waiting::Merge))
        .collect();
    Ok(Page { items, total })
}

async fn waiting_runs(conn: &mut PgConnection) -> Result<Page<WaitingRun>, sqlx::Error> {
    // The status and its event are written in one transaction (`needs_human` in heimdall-jobs).
    let rows = sqlx::query!(
        r#"SELECT r.id, r.job_id, r.adapter, r.input, j.case_id, c.title, j.investigation_id,
                  coalesce(e.ts, r.started_at, j.created_at) AS "since!",
                  e.payload ->> 'reason' AS reason, e.payload -> 'timeout_s' AS timeout_s,
                  count(*) OVER () AS "total!"
           FROM jobs.adapter_run r
           JOIN jobs.job j ON j.id = r.job_id
           JOIN core."case" c ON c.id = j.case_id
           LEFT JOIN LATERAL (
               SELECT ts, payload FROM jobs.run_event
               WHERE job_id = r.job_id AND run_id = r.id AND type = 'run_status'
                 AND payload ->> 'status' = 'needs_human'
               ORDER BY id DESC LIMIT 1
           ) e ON true
           WHERE r.status = 'needs_human' AND NOT j.cancel_requested
           ORDER BY "since!", r.id LIMIT $1"#,
        MAX_ITEMS
    )
    .fetch_all(&mut *conn)
    .await?;
    let names = names(conn, rows.iter().map(|r| (r.case_id.as_str(), &r.input))).await?;
    let total = rows.first().map_or(0, |r| r.total);
    let items = rows
        .into_iter()
        .map(|r| WaitingRun {
            id: format!("run:{}", r.id),
            about: about::about(&r.case_id, &r.input, &names),
            case: CaseRef { id: r.case_id, title: r.title },
            since: r.since,
            expires_at: r
                .timeout_s
                .and_then(|s| s.as_i64())
                .and_then(|s| r.since.checked_add(Duration::seconds(s))),
            run_id: r.id,
            job_id: r.job_id,
            investigation_id: r.investigation_id,
            adapter: r.adapter,
            reason: r.reason.unwrap_or_default(),
        })
        .collect();
    Ok(Page { items, total })
}

async fn waiting_alerts(conn: &mut PgConnection) -> Result<Page<WaitingAlerts>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"WITH unseen AS (
               SELECT a.*, coalesce(a.monitor_id, a.dedupe_key, a.payload->>'area_id', a.id) AS subject,
                      c.title AS case_title,
                      CASE a.severity WHEN 'critical' THEN 0 WHEN 'warning' THEN 1 ELSE 2 END AS rank
               FROM monitors.alert a LEFT JOIN core."case" c ON c.id = a.case_id
               WHERE a.seen_at IS NULL AND (a.case_id IS NULL OR c.status = 'open')
           )
           SELECT subject AS "subject!", max(ts) AS "since!", count(*) AS "alerts!", min(rank) AS "rank!",
                  (array_agg(id ORDER BY ts DESC, id DESC))[1:200] AS "ids!",
                  (array_agg(title ORDER BY ts DESC, id DESC))[1] AS "title!",
                  (array_agg(kind ORDER BY ts DESC, id DESC))[1] AS "kind!",
                  min(monitor_id) AS monitor_id, min(case_id) AS case_id, min(case_title) AS case_title,
                  count(*) OVER () AS "total!"
           FROM unseen GROUP BY subject ORDER BY min(rank), max(ts), subject LIMIT $1"#,
        MAX_ITEMS
    )
    .fetch_all(conn)
    .await?;
    let total = rows.first().map_or(0, |r| r.total);
    let items = rows
        .into_iter()
        .map(|r| WaitingAlerts {
            id: format!("alerts:{}", r.subject),
            case: r.case_id.zip(r.case_title).map(|(id, title)| CaseRef { id, title }),
            since: r.since,
            monitor_id: r.monitor_id,
            alert_kind: r.kind,
            title: r.title,
            severity: ["critical", "warning"]
                .get(r.rank.unsigned_abs() as usize)
                .copied()
                .unwrap_or("info")
                .to_owned(),
            alert_ids: r.ids,
            alerts: r.alerts,
        })
        .collect();
    Ok(Page { items, total })
}

async fn waiting_recipes(conn: &mut PgConnection) -> Result<Page<WaitingRecipe>, sqlx::Error> {
    // The state and its event are written in one transaction (`heimdall-recipes`). An archived case
    // takes no answer.
    let rows = sqlx::query!(
        r#"SELECT j.id, j.case_id, c.title, j.recipe AS "recipe!", j.input,
                  j.recipe_state #>> '{question,prompt}' AS prompt,
                  jsonb_array_length(j.recipe_state #> '{question,options}')::bigint AS options,
                  coalesce(e.ts, j.started_at, j.created_at) AS "since!", count(*) OVER () AS "total!"
           FROM jobs.job j
           JOIN core."case" c ON c.id = j.case_id
           LEFT JOIN LATERAL (
               SELECT ts FROM jobs.run_event
               WHERE job_id = j.id AND type = 'waiting_for_input' ORDER BY id DESC LIMIT 1
           ) e ON true
           WHERE j.status = 'running' AND j.recipe_state ->> 'phase' = 'waiting' AND c.status = 'open'
           ORDER BY "since!", j.id LIMIT $1"#,
        MAX_ITEMS
    )
    .fetch_all(&mut *conn)
    .await?;
    let names = names(conn, rows.iter().map(|r| (r.case_id.as_str(), &r.input))).await?;
    let total = rows.first().map_or(0, |r| r.total);
    let items = rows
        .into_iter()
        .map(|r| WaitingRecipe {
            id: format!("recipe:{}", r.id),
            about: about::about(&r.case_id, &r.input, &names),
            case: CaseRef { id: r.case_id, title: r.title },
            since: r.since,
            job_id: r.id,
            recipe: r.recipe,
            prompt: r.prompt.unwrap_or_default(),
            options: r.options.unwrap_or_default(),
        })
        .collect();
    Ok(Page { items, total })
}

async fn waiting_investigations(conn: &mut PgConnection) -> Result<Page<WaitingInvestigation>, sqlx::Error> {
    // The best candidate as the solver ranks them.
    let rows = sqlx::query!(
        r#"SELECT i.id, i.case_id, c.title AS case_title, i.title, i.goal,
                  i.subject_sha256, i.agent, i.updated_at,
                  s.original_name AS "subject_name?", p.open AS "open!", l.id AS "candidate_id?",
                  l.label AS "label?", l.score::float8 AS score, count(*) OVER () AS "total!"
           FROM geoint.investigation i
           JOIN core."case" c ON c.id = i.case_id
           LEFT JOIN evidence.item s ON s.case_id = i.case_id AND s.sha256 = i.subject_sha256
           CROSS JOIN LATERAL (
               SELECT count(*) AS open FROM geoint.candidate
               WHERE investigation_id = i.id AND status = 'proposed'
           ) p
           LEFT JOIN LATERAL (
               SELECT id, label, score FROM geoint.candidate
               WHERE investigation_id = i.id AND status = 'proposed'
               ORDER BY rank NULLS LAST, score DESC NULLS LAST, created_at, id LIMIT 1
           ) l ON true
           WHERE i.status = 'waiting' AND c.status = 'open'
           ORDER BY coalesce(i.agent #>> '{wait,since}', to_json(i.updated_at) #>> '{}') COLLATE "C", i.id
           LIMIT $1"#,
        MAX_ITEMS
    )
    .fetch_all(conn)
    .await?;
    let total = rows.first().map_or(0, |r| r.total);
    let mut items: Vec<WaitingInvestigation> = rows
        .into_iter()
        .map(|r| {
            let agent: AgentState = serde_json::from_value(r.agent).unwrap_or_default();
            let held = agent.calls.iter().filter(|c| c.state.as_str() == "held").count();
            let wait = agent.wait;
            WaitingInvestigation {
                id: format!("investigation:{}", r.id),
                case: CaseRef { id: r.case_id, title: r.case_title },
                since: wait.as_ref().map_or(r.updated_at, |w| w.since.utc()),
                investigation_id: r.id,
                title: r.title,
                subject: r.subject_sha256.map(|sha256| Named { sha256, name: r.subject_name }),
                goal: r.goal,
                reason: wait.as_ref().map(|w| w.reason.as_str()),
                detail: wait.as_ref().map(|w| w.detail.clone()).unwrap_or_default(),
                tools: wait.map(|w| w.tools).unwrap_or_default(),
                held_calls: held,
                open_candidates: r.open,
                leading: r.candidate_id.map(|candidate_id| Leading {
                    candidate_id,
                    label: r.label.unwrap_or_default(),
                    score: r.score,
                }),
            }
        })
        .collect();
    items.sort_by(|a, b| (a.since, &a.id).cmp(&(b.since, &b.id)));
    Ok(Page { items, total })
}

async fn waiting_proposals(conn: &mut PgConnection) -> Result<Page<WaitingProposals>, sqlx::Error> {
    // The statements `heimdall_graph::proposals::list_proposals` groups by run and entity.
    let rows = sqlx::query!(
        r#"WITH open AS (
               SELECT run_id, case_id, entity_id, count(*) AS statements, min(first_seen) AS since
               FROM graph.statement
               WHERE origin = 'ai' AND ai_status = 'proposed' AND retracted_at IS NULL
                 AND run_id IS NOT NULL
               GROUP BY run_id, case_id, entity_id
           )
           SELECT o.run_id AS "run_id!", o.case_id, c.title, r.job_id, j.investigation_id, r.input, r.adapter,
                  min(o.since) AS "since!",
                  sum(o.statements)::bigint AS "statements!",
                  array_agg(o.entity_id ORDER BY o.entity_id) AS "entities!",
                  array_agg(e.schema ORDER BY o.entity_id) AS "schemas!",
                  count(*) OVER () AS "total!"
           FROM open o
           JOIN core."case" c ON c.id = o.case_id
           JOIN graph.entity e ON e.id = o.entity_id
           JOIN jobs.adapter_run r ON r.id = o.run_id
           JOIN jobs.job j ON j.id = r.job_id
           WHERE c.status = 'open'
           GROUP BY o.run_id, o.case_id, c.title, r.job_id, j.investigation_id, r.input, r.adapter
           ORDER BY min(o.since), o.run_id LIMIT $1"#,
        MAX_ITEMS
    )
    .fetch_all(&mut *conn)
    .await?;
    let names = names(conn, rows.iter().map(|r| (r.case_id.as_str(), &r.input))).await?;
    let total = rows.first().map_or(0, |r| r.total);
    let items = rows
        .into_iter()
        .map(|r| {
            let mut schemas = BTreeMap::new();
            for schema in r.schemas {
                *schemas.entry(schema).or_default() += 1;
            }
            WaitingProposals {
                id: format!("proposals:{}", r.run_id),
                about: about::about(&r.case_id, &r.input, &names),
                case: CaseRef { id: r.case_id, title: r.title },
                since: r.since,
                proposal_ids: r
                    .entities
                    .iter()
                    .map(|e| heimdall_graph::proposals::proposal_id(&r.run_id, e))
                    .collect(),
                run_id: r.run_id,
                job_id: r.job_id,
                investigation_id: r.investigation_id,
                adapter: r.adapter,
                schemas,
                statements: r.statements,
            }
        })
        .collect();
    Ok(Page { items, total })
}

async fn waiting_merges(conn: &mut PgConnection) -> Result<Page<WaitingMerge>, sqlx::Error> {
    // As `heimdall_graph::resolution::list_suggestions`: both entities still stand on their own.
    let rows = sqlx::query!(
        r#"SELECT s.id, s.case_id, c.title, s.reason, s.score::float8 AS "score!", s.created_at,
                  a.id AS a_id, a.schema AS a_schema, a.caption AS a_caption,
                  b.id AS b_id, b.schema AS b_schema, b.caption AS b_caption, count(*) OVER () AS "total!"
           FROM graph.merge_suggestion s
           JOIN core."case" c ON c.id = s.case_id
           JOIN graph.entity a ON a.id = s.entity_a AND a.merged_into IS NULL
           JOIN graph.entity b ON b.id = s.entity_b AND b.merged_into IS NULL
           WHERE s.status = 'open' AND c.status = 'open'
           ORDER BY s.created_at, s.id LIMIT $1"#,
        MAX_ITEMS
    )
    .fetch_all(conn)
    .await?;
    let total = rows.first().map_or(0, |r| r.total);
    let items = rows
        .into_iter()
        .map(|r| WaitingMerge {
            id: format!("merge:{}", r.id),
            case: CaseRef { id: r.case_id, title: r.title },
            since: r.created_at,
            suggestion_id: r.id,
            reason: r.reason,
            score: r.score,
            a: EntityRef { id: r.a_id, schema: r.a_schema, caption: r.a_caption },
            b: EntityRef { id: r.b_id, schema: r.b_schema, caption: r.b_caption },
        })
        .collect();
    Ok(Page { items, total })
}

/// What is running, investigations first, the longest-running first. Work whose only unfinished runs
/// need a person isn't running: it waits.
pub async fn running(conn: &mut PgConnection) -> Result<Page<Running>, sqlx::Error> {
    let investigations = running_investigations(conn).await?;
    let jobs = running_jobs(conn).await?;
    Ok(Page {
        total: investigations.total + jobs.total,
        items: investigations
            .items
            .into_iter()
            .map(Running::Investigation)
            .chain(jobs.items.into_iter().map(Running::Job))
            .collect(),
    })
}

async fn running_investigations(conn: &mut PgConnection) -> Result<Page<RunningInvestigation>, sqlx::Error> {
    // Between two rounds an investigation has no unfinished run for a moment, and it still runs.
    let rows = sqlx::query!(
        r#"SELECT i.id, i.case_id, c.title AS case_title, i.title, i.goal,
                  i.subject_sha256, i.agent,
                  e.original_name AS "subject_name?", coalesce(s.ts, i.updated_at) AS "since!",
                  count(*) OVER () AS "total!"
           FROM geoint.investigation i
           JOIN core."case" c ON c.id = i.case_id
           LEFT JOIN evidence.item e ON e.case_id = i.case_id AND e.sha256 = i.subject_sha256
           LEFT JOIN LATERAL (
               SELECT ts FROM geoint.step
               WHERE investigation_id = i.id AND kind = 'operator'
                 AND payload ->> 'action' IN ('agent.start', 'agent.next', 'agent.resume',
                                              'outside_tools.allow', 'private.release',
                                              'plan.approve', 'plan.send_back')
               ORDER BY seq DESC LIMIT 1
           ) s ON true
           CROSS JOIN LATERAL (
               SELECT count(*) FILTER (WHERE r.status IN ('queued', 'running')) AS working,
                      count(*) FILTER (WHERE r.status = 'needs_human') AS stuck
               FROM jobs.job j JOIN jobs.adapter_run r ON r.job_id = j.id
               WHERE j.investigation_id = i.id
           ) w
           WHERE i.status = 'running' AND (w.working > 0 OR w.stuck = 0)
           ORDER BY "since!", i.id LIMIT $1"#,
        MAX_ITEMS
    )
    .fetch_all(conn)
    .await?;
    let total = rows.first().map_or(0, |r| r.total);
    let items = rows
        .into_iter()
        .map(|r| {
            let agent: AgentState = serde_json::from_value(r.agent).unwrap_or_default();
            RunningInvestigation {
                id: format!("investigation:{}", r.id),
                case: CaseRef { id: r.case_id, title: r.case_title },
                since: r.since,
                investigation_id: r.id,
                title: r.title,
                subject: r.subject_sha256.map(|sha256| Named { sha256, name: r.subject_name }),
                goal: r.goal,
                round: agent.round,
                phase: agent.phase.as_str(),
            }
        })
        .collect();
    Ok(Page { items, total })
}

async fn running_jobs(conn: &mut PgConnection) -> Result<Page<RunningJob>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT j.id, j.case_id, c.title, j.recipe, j.input, j.status,
                  coalesce(j.started_at, j.created_at) AS "since!", w.adapters AS "adapters!",
                  w.runs AS "runs!", w.ended AS "ended!", count(*) OVER () AS "total!"
           FROM jobs.job j
           JOIN core."case" c ON c.id = j.case_id
           CROSS JOIN LATERAL (
               SELECT array_agg(DISTINCT adapter) AS adapters, count(*) AS runs,
                      count(*) FILTER (WHERE status IN ('succeeded', 'failed', 'cancelled')) AS ended
               FROM jobs.adapter_run WHERE job_id = j.id
           ) w
           WHERE j.investigation_id IS NULL AND j.recipe IS DISTINCT FROM 'monitor'
             AND j.status IN ('queued', 'running')
             AND j.id IN (SELECT job_id FROM jobs.adapter_run WHERE status IN ('queued', 'running'))
           ORDER BY "since!", j.id LIMIT $1"#,
        MAX_ITEMS
    )
    .fetch_all(&mut *conn)
    .await?;
    let names = names(conn, rows.iter().map(|r| (r.case_id.as_str(), &r.input))).await?;
    let total = rows.first().map_or(0, |r| r.total);
    let items = rows
        .into_iter()
        .map(|r| RunningJob {
            id: format!("job:{}", r.id),
            about: about::about(&r.case_id, &r.input, &names),
            case: CaseRef { id: r.case_id, title: r.title },
            since: r.since,
            job_id: r.id,
            recipe: r.recipe,
            adapters: r.adapters,
            status: r.status,
            runs: r.runs,
            runs_ended: r.ended,
        })
        .collect();
    Ok(Page { items, total })
}

/// The jobs that ended after `since`, the newest first.
pub async fn finished(conn: &mut PgConnection, since: OffsetDateTime) -> Result<Page<Finished>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT j.id, j.case_id, c.title, j.recipe, j.input, j.status, j.finished_at AS "finished_at!",
                  count(*) OVER () AS "total!"
           FROM jobs.job j JOIN core."case" c ON c.id = j.case_id
           WHERE j.investigation_id IS NULL AND j.recipe IS DISTINCT FROM 'monitor' AND j.finished_at > $1
             AND j.status IN ('succeeded', 'partial', 'failed', 'cancelled')
           ORDER BY j.finished_at DESC, j.id DESC LIMIT $2"#,
        since,
        MAX_ITEMS
    )
    .fetch_all(&mut *conn)
    .await?;
    let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
    let runs = sqlx::query!(
        r#"SELECT r.id, r.job_id, r.adapter, r.status, r.error_class, left(r.error_message, 500) AS error_message,
                  (SELECT count(*) FROM jobs.run_result WHERE run_id = r.id) AS "results!"
           FROM jobs.adapter_run r WHERE r.job_id = ANY($1::varchar[]) ORDER BY r.id"#,
        &ids
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut of_job: HashMap<String, (BTreeSet<String>, i64, Vec<Failure>)> = HashMap::new();
    for r in runs {
        let (adapters, results, failures) = of_job.entry(r.job_id).or_default();
        adapters.insert(r.adapter.clone());
        *results += r.results;
        if r.status == "failed" {
            failures.push(Failure {
                run_id: r.id,
                adapter: r.adapter,
                error_class: r.error_class,
                error_message: r.error_message,
            });
        }
    }
    let names = names(conn, rows.iter().map(|r| (r.case_id.as_str(), &r.input))).await?;
    let total = rows.first().map_or(0, |r| r.total);
    let items = rows
        .into_iter()
        .map(|r| {
            let (adapters, results, failures) = of_job.remove(&r.id).unwrap_or_default();
            Finished {
                id: format!("job:{}", r.id),
                about: about::about(&r.case_id, &r.input, &names),
                case: CaseRef { id: r.case_id, title: r.title },
                finished_at: r.finished_at,
                job_id: r.id,
                recipe: r.recipe,
                adapters: adapters.into_iter().collect(),
                status: r.status,
                results,
                failures,
            }
        })
        .collect();
    Ok(Page { items, total })
}
