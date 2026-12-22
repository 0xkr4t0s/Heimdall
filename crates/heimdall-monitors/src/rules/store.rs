//! The rules and their starts: create, list, change, delete. The caller holds the transaction.

use std::collections::BTreeMap;

use heimdall_core::canonical::canonical_json;
use heimdall_graph::routes::output::{opt_time, time};
use heimdall_http::problem::{FieldError, LocPart};
use heimdall_jobs::models::new_id;
use heimdall_store::audit::{self, Entry};
use serde::Serialize;
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use sqlx::types::Json;
use time::OffsetDateTime;

use super::values::{SOURCES, Source};
use super::{Action, CheckRecipe, LISTENS_TO, SUBJECT, micros, usd};
use crate::alerts;
use crate::watch::watch_of;
use crate::{Error, Result};

/// Rules a case can have.
pub const MAX_RULES: i64 = 50;
/// Fields a rule can take from an alert.
const MAX_TAKEN: usize = 10;
/// The largest input a rule keeps, as canonical JSON.
const MAX_INPUT: usize = 10_000;

/// A rule as the API gives it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Rule {
    pub id: String,
    pub case_id: String,
    pub case_title: String,
    pub name: String,
    pub active: bool,
    #[serde(serialize_with = "opt_time")]
    pub active_since: Option<OffsetDateTime>,
    pub alert_kind: String,
    /// `None`: every monitor of the case.
    pub monitor_id: Option<String>,
    pub monitor_name: Option<String>,
    pub changes: Vec<String>,
    /// `recipe` or `agent`.
    pub action: String,
    pub recipe: Option<String>,
    pub input: Value,
    pub take: Value,
    pub run_usd: f64,
    pub day_starts: i32,
    pub day_usd: f64,
    /// Since midnight UTC: starts, and what they have spent or may still.
    pub today_starts: i64,
    pub today_usd: f64,
    #[serde(serialize_with = "opt_time")]
    pub last_started_at: Option<OffsetDateTime>,
    #[serde(serialize_with = "time")]
    pub created_at: OffsetDateTime,
}

/// What a rule may spend, checked by the routes to be in range.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    pub run_usd: f64,
    pub day_starts: i32,
    pub day_usd: f64,
}

/// A rule to create. It is off until it is turned on.
#[derive(Debug, Clone)]
pub struct NewRule {
    pub case_id: String,
    pub name: String,
    pub alert_kind: String,
    pub monitor_id: Option<String>,
    pub changes: Vec<String>,
    pub action: Action,
    pub input: Map<String, Value>,
    pub take: BTreeMap<String, String>,
    pub limits: Limits,
}

/// What can be changed later. What it listens to and what it starts can't: that is another rule.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RulePatch {
    pub name: Option<String>,
    pub active: Option<bool>,
    pub changes: Option<Vec<String>>,
    pub input: Option<Map<String, Value>>,
    pub take: Option<BTreeMap<String, String>>,
    pub run_usd: Option<f64>,
    pub day_starts: Option<i32>,
    pub day_usd: Option<f64>,
}

/// What became of an alert a rule looked at.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RuleStart {
    pub id: String,
    /// `None` once the rule is deleted.
    pub rule_id: Option<String>,
    pub rule_name: String,
    pub case_id: String,
    pub alert_id: Option<String>,
    pub alert_title: Option<String>,
    /// `started`, `skipped`, `limit` or `failed`.
    pub outcome: String,
    pub reason: Option<String>,
    pub input: Value,
    pub left_out: i32,
    pub job_id: Option<String>,
    pub job_status: Option<String>,
    pub investigation_id: Option<String>,
    pub investigation_status: Option<String>,
    pub max_usd: f64,
    pub spent_usd: f64,
    #[serde(serialize_with = "time")]
    pub ts: OffsetDateTime,
}

/// Which starts to list. `None` is any.
#[derive(Debug, Clone, Default)]
pub struct Filter {
    pub case_id: Option<String>,
    pub rule_id: Option<String>,
    pub alert_id: Option<String>,
    pub job_id: Option<String>,
    pub investigation_id: Option<String>,
    /// The last start of the page before.
    pub after: Option<(OffsetDateTime, String)>,
}

/// The key of the one alert about a rule's own state (over a limit, or refused).
pub fn state_key(rule_id: &str) -> String {
    format!("rule:{rule_id}:state")
}

fn not_found() -> Error {
    Error::refused(404, "rule not found")
}

fn at(field: &str, msg: impl Into<String>) -> FieldError {
    FieldError { loc: vec![LocPart::from("body"), LocPart::from(field)], msg: msg.into() }
}

fn under(field: &str, name: &str, msg: impl Into<String>) -> FieldError {
    FieldError {
        loc: vec![LocPart::from("body"), LocPart::from(field), LocPart::from(name)],
        msg: msg.into(),
    }
}

/// The monitor a rule listens to, as far as its values depend on it.
struct Monitor {
    adapter: String,
    input: Value,
}

/// What a rule can't be made with. `monitor` is the one it listens to, if it names one.
fn problems(
    action: &Action,
    input: &Map<String, Value>,
    take: &BTreeMap<String, String>,
    changes: &[String],
    limits: &Limits,
    monitor: Option<&Monitor>,
    check: CheckRecipe,
) -> Vec<FieldError> {
    let mut errors = Vec::new();
    let kinds = ["new", "changed", "gone"];
    if changes.is_empty() || !changes.iter().all(|c| kinds.contains(&c.as_str())) {
        errors.push(at("changes", "choose at least one of new, changed, gone"));
    }
    if limits.day_usd < limits.run_usd {
        errors.push(at("day_usd", "a day has to allow at least what one start may spend"));
    }
    if take.len() > MAX_TAKEN || canonical_json(&Value::Object(input.clone())).len() > MAX_INPUT {
        errors.push(at("input", "this is more than a rule can hold"));
    }
    for (field, source) in take {
        if input.contains_key(field) {
            errors.push(under("take", field, "this field has a fixed value already"));
        }
        let wrong = match (Source::parse(source), monitor) {
            (None, _) => {
                Some(format!("choose one of {}, values.<field> or input.<field>", SOURCES.join(", ")))
            }
            (Some(Source::Value(name)), Some(m)) => {
                watch_of(&m.adapter).filter(|w| !w.key.iter().chain(w.watched).any(|f| *f == name)).map(|w| {
                    let has: Vec<&str> = w.key.iter().chain(w.watched).copied().collect();
                    format!("this monitor's results have {}", has.join(", "))
                })
            }
            (Some(Source::Photo), Some(m)) if watch_of(&m.adapter).is_none_or(|w| w.media.is_none()) => {
                Some("this monitor's results have no photos".to_owned())
            }
            (Some(Source::Input(name)), Some(m)) if m.input.get(&name).is_none() => {
                Some("this monitor's input has no such field".to_owned())
            }
            _ => None,
        };
        errors.extend(wrong.map(|msg| under("take", field, msg)));
    }
    match action {
        Action::Recipe(recipe) => {
            let taken: Vec<&str> = take.keys().map(String::as_str).collect();
            match check(recipe, input, &taken) {
                None => errors.push(at("recipe", format!("there is no recipe {recipe}"))),
                Some(found) => {
                    errors.extend(
                        found.into_iter().map(|e| FieldError {
                            loc: [LocPart::from("body"), LocPart::from("input")]
                                .into_iter()
                                .chain(e.loc)
                                .collect(),
                            msg: e.msg,
                        }),
                    )
                }
            }
        }
        Action::Agent => {
            if !input.is_empty() || take.keys().ne([SUBJECT]) {
                let msg = format!("the agent takes {SUBJECT} from the alert, and nothing else");
                errors.push(at("take", msg));
            }
            if limits.run_usd <= 0.0 {
                errors.push(at("run_usd", "the agent can't work without a budget"));
            }
        }
    }
    errors
}

fn refuse(errors: Vec<FieldError>) -> Result<()> {
    if errors.is_empty() { Ok(()) } else { Err(Error::with_errors(422, "this rule can't work", errors)) }
}

async fn monitor(conn: &mut PgConnection, case_id: &str, id: &str) -> Result<Option<Monitor>> {
    Ok(sqlx::query_as!(
        Monitor,
        "SELECT adapter, input FROM monitors.monitor WHERE id = $1 AND case_id = $2",
        id,
        case_id
    )
    .fetch_optional(conn)
    .await?)
}

/// Creates a rule, off.
pub async fn create(conn: &mut PgConnection, check: CheckRecipe, new: NewRule) -> Result<String> {
    // The case's row, so that two rules at once don't both become the last one.
    let status =
        sqlx::query_scalar!(r#"SELECT status FROM core."case" WHERE id = $1 FOR UPDATE"#, new.case_id)
            .fetch_optional(&mut *conn)
            .await?
            .ok_or_else(|| Error::refused(404, "case not found"))?;
    if status != "open" {
        return Err(Error::refused(409, "case is archived; reopen it to add rules"));
    }
    let rules =
        sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM monitors.rule WHERE case_id = $1"#, new.case_id)
            .fetch_one(&mut *conn)
            .await?;
    if rules >= MAX_RULES {
        return Err(Error::refused(409, format!("a case has at most {MAX_RULES} rules")));
    }
    let mut errors = Vec::new();
    if !LISTENS_TO.iter().any(|kind| kind.as_str() == new.alert_kind) {
        let can: Vec<&str> = LISTENS_TO.iter().map(|kind| kind.as_str()).collect();
        errors.push(at("alert_kind", format!("choose one of {}", can.join(", "))));
    }
    let mut listens = None;
    if let Some(id) = &new.monitor_id {
        listens = monitor(&mut *conn, &new.case_id, id).await?;
        if listens.is_none() {
            errors.push(at("monitor_id", "the case has no such monitor"));
        }
    }
    errors.extend(problems(
        &new.action,
        &new.input,
        &new.take,
        &new.changes,
        &new.limits,
        listens.as_ref(),
        check,
    ));
    refuse(errors)?;
    let id = new_id();
    let (action, recipe) = match &new.action {
        Action::Recipe(name) => ("recipe", Some(name.as_str())),
        Action::Agent => ("agent", None),
    };
    sqlx::query!(
        "INSERT INTO monitors.rule (id, case_id, name, alert_kind, monitor_id, changes, action, recipe, input, take, \
                                    run_micros, day_starts, day_micros) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
        id,
        new.case_id,
        new.name,
        new.alert_kind,
        new.monitor_id,
        &new.changes as &[String],
        action,
        recipe,
        Value::Object(new.input),
        json!(new.take),
        micros(new.limits.run_usd),
        new.limits.day_starts,
        micros(new.limits.day_usd),
    )
    .execute(&mut *conn)
    .await?;
    let details = json!({"action": action, "recipe": recipe, "alert_kind": new.alert_kind,
        "monitor_id": new.monitor_id, "run_usd": new.limits.run_usd, "day_starts": new.limits.day_starts,
        "day_usd": new.limits.day_usd});
    record(conn, "operator", "rule.create", &new.case_id, &id, details).await?;
    Ok(id)
}

/// The rules of one case or of every case, by name.
pub async fn list(conn: &mut PgConnection, case_id: Option<&str>, now: OffsetDateTime) -> Result<Vec<Rule>> {
    read(conn, case_id, None, now).await
}

pub async fn get(conn: &mut PgConnection, id: &str, now: OffsetDateTime) -> Result<Rule> {
    read(conn, None, Some(id), now).await?.pop().ok_or_else(not_found)
}

async fn read(
    conn: &mut PgConnection,
    case_id: Option<&str>,
    id: Option<&str>,
    now: OffsetDateTime,
) -> Result<Vec<Rule>> {
    let rows = sqlx::query!(
        r#"SELECT r.id, r.case_id, c.title AS case_title, r.name, r.active, r.active_since, r.alert_kind, r.monitor_id,
                  m.name AS "monitor_name?", r.changes AS "changes: Vec<String>", r.action, r.recipe, r.input, r.take,
                  r.run_micros, r.day_starts, r.day_micros, r.created_at,
                  (SELECT max(s.ts) FROM monitors.rule_start s WHERE s.rule_id = r.id AND s.outcome = 'started')
                    AS last_started_at
           FROM monitors.rule r JOIN core."case" c ON c.id = r.case_id
           LEFT JOIN monitors.monitor m ON m.id = r.monitor_id
           WHERE ($1::varchar IS NULL OR r.case_id = $1) AND ($2::varchar IS NULL OR r.id = $2)
           ORDER BY lower(r.name), r.id"#,
        case_id,
        id
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let today = today(&mut *conn, &r.id, now).await?;
        out.push(Rule {
            id: r.id,
            case_id: r.case_id,
            case_title: r.case_title,
            name: r.name,
            active: r.active,
            active_since: r.active_since,
            alert_kind: r.alert_kind,
            monitor_id: r.monitor_id,
            monitor_name: r.monitor_name,
            changes: r.changes,
            action: r.action,
            recipe: r.recipe,
            input: r.input,
            take: r.take,
            run_usd: usd(r.run_micros),
            day_starts: r.day_starts,
            day_usd: usd(r.day_micros),
            today_starts: today.starts,
            today_usd: usd(today.micros),
            last_started_at: r.last_started_at,
            created_at: r.created_at,
        });
    }
    Ok(out)
}

/// What a rule has used of its day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Today {
    pub starts: i64,
    /// What ended starts have spent, and what those still at work may spend at most.
    pub micros: i64,
}

/// The rule's day, from midnight UTC, by when each start was made. An agent that has come to rest, or waits
/// at its end, counts as ended; one held for the operator's approval doesn't.
pub async fn today(conn: &mut PgConnection, rule_id: &str, now: OffsetDateTime) -> Result<Today> {
    let row = sqlx::query!(
        r#"SELECT count(*) AS "starts!",
                  coalesce(sum(CASE WHEN t.working THEN greatest(t.max_micros, t.spent) ELSE t.spent END), 0)::bigint
                    AS "micros!"
           FROM (
               SELECT s.max_micros,
                      CASE WHEN s.investigation_id IS NOT NULL THEN coalesce(i.agent->>'phase', 'idle') <> 'idle'
                           ELSE coalesce(j.status NOT IN ('succeeded', 'partial', 'failed', 'cancelled'), false) END
                        AS working,
                      (SELECT coalesce(sum(u.cost_micros), 0) FROM core.ai_usage u JOIN jobs.job uj ON uj.id = u.job_id
                       WHERE uj.id = s.job_id OR uj.investigation_id = s.investigation_id) AS spent
               FROM monitors.rule_start s LEFT JOIN jobs.job j ON j.id = s.job_id
               LEFT JOIN geoint.investigation i ON i.id = s.investigation_id
               WHERE s.rule_id = $1 AND s.outcome = 'started'
                 AND s.ts >= date_trunc('day', $2::timestamptz, 'UTC')
           ) t"#,
        rule_id,
        now
    )
    .fetch_one(conn)
    .await?;
    Ok(Today { starts: row.starts, micros: row.micros })
}

/// Changes a rule. Turning it on makes it listen from now on.
pub async fn update(
    conn: &mut PgConnection,
    check: CheckRecipe,
    id: &str,
    patch: &RulePatch,
    now: OffsetDateTime,
) -> Result<()> {
    let old = sqlx::query!(
        r#"SELECT case_id, name, active, active_since, monitor_id, changes AS "changes: Vec<String>", recipe, input,
                  take AS "take: Json<BTreeMap<String, String>>", run_micros, day_starts, day_micros
           FROM monitors.rule WHERE id = $1 FOR UPDATE"#,
        id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(not_found)?;
    let limits = Limits {
        run_usd: patch.run_usd.unwrap_or(usd(old.run_micros)),
        day_starts: patch.day_starts.unwrap_or(old.day_starts),
        day_usd: patch.day_usd.unwrap_or(usd(old.day_micros)),
    };
    let input = patch.input.clone().unwrap_or_else(|| old.input.as_object().cloned().unwrap_or_default());
    let take = patch.take.clone().unwrap_or(old.take.0);
    let changes = patch.changes.clone().unwrap_or(old.changes);
    let active = patch.active.unwrap_or(old.active);
    // One that is only turned off is let be, whatever has become of its recipe.
    let only_off = !active && *patch == (RulePatch { active: Some(false), ..RulePatch::default() });
    if !only_off {
        let listens = match &old.monitor_id {
            Some(id) => monitor(&mut *conn, &old.case_id, id).await?,
            None => None,
        };
        let action = old.recipe.map_or(Action::Agent, Action::Recipe);
        refuse(problems(&action, &input, &take, &changes, &limits, listens.as_ref(), check))?;
    }
    sqlx::query!(
        "UPDATE monitors.rule SET name = $2, active = $3, active_since = $4, changes = $5, input = $6, take = $7, \
           run_micros = $8, day_starts = $9, day_micros = $10, updated_at = now() WHERE id = $1",
        id,
        patch.name.as_deref().unwrap_or(&old.name),
        active,
        if active && !old.active { Some(now) } else { old.active_since },
        &changes as &[String],
        Value::Object(input),
        json!(take),
        micros(limits.run_usd),
        limits.day_starts,
        micros(limits.day_usd),
    )
    .execute(&mut *conn)
    .await?;
    // The operator has dealt with it: if it still can't start, it says so again.
    alerts::clear(conn, &state_key(id)).await?;
    let details = json!({
        "name": patch.name.is_some(),
        "active": patch.active,
        "changes": patch.changes,
        "input": patch.input.is_some(),
        "take": patch.take,
        "run_usd": patch.run_usd,
        "day_starts": patch.day_starts,
        "day_usd": patch.day_usd,
    });
    record(conn, "operator", "rule.update", &old.case_id, id, details).await
}

/// Deletes a rule. What it started goes on and stays, as does the list of its starts.
pub async fn delete(conn: &mut PgConnection, id: &str) -> Result<()> {
    let case_id = sqlx::query_scalar!("DELETE FROM monitors.rule WHERE id = $1 RETURNING case_id", id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(not_found)?;
    alerts::clear(conn, &state_key(id)).await?;
    record(conn, "operator", "rule.delete", &case_id, id, json!({})).await
}

/// Deletes the rules that listen to a monitor, before the monitor goes.
pub(crate) async fn delete_of_monitor(conn: &mut PgConnection, monitor_id: &str) -> Result<()> {
    let gone =
        sqlx::query!("DELETE FROM monitors.rule WHERE monitor_id = $1 RETURNING id, case_id", monitor_id)
            .fetch_all(&mut *conn)
            .await?;
    for rule in &gone {
        alerts::clear(conn, &state_key(&rule.id)).await?;
    }
    for rule in &gone {
        record(conn, "operator", "rule.delete", &rule.case_id, &rule.id, json!({"monitor_id": monitor_id}))
            .await?;
    }
    Ok(())
}

/// The newest starts first, `limit` at most.
pub async fn starts(conn: &mut PgConnection, filter: &Filter, limit: i64) -> Result<Vec<RuleStart>> {
    let (after_ts, after_id) = filter.after.clone().unzip();
    let rows = sqlx::query!(
        r#"SELECT s.id, s.rule_id, s.rule_name, s.case_id, s.alert_id, a.title AS "alert_title?", s.outcome, s.reason,
                  s.input, s.left_out, s.job_id, j.status AS "job_status?", s.investigation_id,
                  i.status AS "investigation_status?", s.max_micros, s.ts,
                  (SELECT coalesce(sum(u.cost_micros), 0)::bigint FROM core.ai_usage u JOIN jobs.job uj ON uj.id = u.job_id
                   WHERE uj.id = s.job_id OR uj.investigation_id = s.investigation_id) AS "spent!"
           FROM monitors.rule_start s LEFT JOIN monitors.alert a ON a.id = s.alert_id
           LEFT JOIN jobs.job j ON j.id = s.job_id LEFT JOIN geoint.investigation i ON i.id = s.investigation_id
           WHERE ($1::varchar IS NULL OR s.case_id = $1)
             AND ($2::varchar IS NULL OR s.rule_id = $2)
             AND ($3::varchar IS NULL OR s.alert_id = $3)
             AND ($4::varchar IS NULL OR s.job_id = $4)
             AND ($5::varchar IS NULL OR s.investigation_id = $5)
             AND ($6::timestamptz IS NULL OR (s.ts, s.id) < ($6, $7::varchar))
           ORDER BY s.ts DESC, s.id DESC LIMIT $8"#,
        filter.case_id,
        filter.rule_id,
        filter.alert_id,
        filter.job_id,
        filter.investigation_id,
        after_ts,
        after_id,
        limit
    )
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|s| RuleStart {
            id: s.id,
            rule_id: s.rule_id,
            rule_name: s.rule_name,
            case_id: s.case_id,
            alert_id: s.alert_id,
            alert_title: s.alert_title,
            outcome: s.outcome,
            reason: s.reason,
            input: s.input,
            left_out: s.left_out,
            job_id: s.job_id,
            job_status: s.job_status,
            investigation_id: s.investigation_id,
            investigation_status: s.investigation_status,
            max_usd: usd(s.max_micros),
            spent_usd: usd(s.spent),
            ts: s.ts,
        })
        .collect())
}

/// An audit entry about a rule. Last in a transaction: it takes the audit log's lock.
pub(super) async fn record(
    conn: &mut PgConnection,
    actor: &str,
    action: &str,
    case_id: &str,
    id: &str,
    details: Value,
) -> Result<()> {
    let details = details.as_object().cloned().unwrap_or_default();
    audit::append(conn, Entry::new(actor, action).case(case_id).subject("rule", id).details(details)).await?;
    Ok(())
}
