//! `/rules`, `/rule-kinds` and `/rule-starts` (CORE-016). A rule is made and changed here; the worker is
//! what starts anything.

use std::collections::BTreeMap;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch};
use heimdall_graph::routes::output;
use heimdall_http::body::{RawBody, lax};
use heimdall_http::{FloatRule, IntRule, Page, PathParams, Problem, QueryParams, Validator};
use heimdall_jobs::models::now;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{Answer, MonitorsState, after, check_name, cursor_of};
use crate::rules::store::{self, Filter, Limits, NewRule, Rule, RulePatch, RuleStart};
use crate::rules::values::SOURCES;
use crate::rules::{Action, LISTENS_TO};
use crate::watch::WATCHES;

/// The most one start may spend, and a day.
const MAX_RUN_USD: f64 = 1_000.0;
const MAX_DAY_USD: f64 = 10_000.0;
const MAX_DAY_STARTS: i64 = 100;

pub(super) fn router() -> Router<MonitorsState> {
    Router::new()
        .route("/rules", get(list_rules).post(create_rule))
        .route("/rules/{rule_id}", patch(update_rule).delete(delete_rule))
        .route("/rule-kinds", get(list_rule_kinds))
        .route("/rule-starts", get(list_rule_starts))
}

fn rule_id(path: &PathParams) -> String {
    path.get("rule_id").unwrap_or_default().to_owned()
}

async fn show(state: &MonitorsState, id: &str, status: StatusCode) -> Answer {
    let rule = store::get(&mut *state.db.acquire().await?, id, now()).await?;
    Ok(output::json(status, &rule))
}

#[derive(Serialize)]
struct RulesOut {
    items: Vec<Rule>,
}

/// The rules of every case, or of one.
async fn list_rules(State(state): State<MonitorsState>, query: QueryParams) -> Answer {
    let mut conn = state.db.acquire().await?;
    let items = store::list(&mut conn, query.get("case_id"), now()).await?;
    Ok(output::json(StatusCode::OK, &RulesOut { items }))
}

fn check_usd(v: &mut Validator, field: &str, value: f64, max: f64) -> f64 {
    let checked = v.check(&["body", field], FloatRule::required().ge(0.0).le(max).check_value(value));
    checked.unwrap_or_default()
}

fn check_starts(v: &mut Validator, value: i64) -> i32 {
    let rule = IntRule::required().ge(1).le(MAX_DAY_STARTS);
    let checked = v.check(&["body", "day_starts"], rule.check(&value.to_string()));
    checked.and_then(|n| i32::try_from(n).ok()).unwrap_or(1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ActionIn {
    Recipe,
    Agent,
}

fn new_only() -> Vec<String> {
    vec!["new".to_owned()]
}

fn changes_kind() -> String {
    LISTENS_TO[0].as_str().to_owned()
}

#[derive(Deserialize)]
struct RuleIn {
    case_id: String,
    name: String,
    #[serde(default = "changes_kind")]
    alert_kind: String,
    #[serde(default)]
    monitor_id: Option<String>,
    #[serde(default = "new_only")]
    changes: Vec<String>,
    action: ActionIn,
    #[serde(default)]
    recipe: Option<String>,
    #[serde(default)]
    input: Map<String, Value>,
    #[serde(default)]
    take: BTreeMap<String, String>,
    #[serde(deserialize_with = "lax::float")]
    run_usd: f64,
    #[serde(deserialize_with = "lax::int")]
    day_starts: i64,
    #[serde(deserialize_with = "lax::float")]
    day_usd: f64,
}

/// Makes a rule. It is off until the operator turns it on.
async fn create_rule(State(state): State<MonitorsState>, raw: RawBody) -> Answer {
    let mut v = Validator::new();
    let input = v.body::<RuleIn>(&raw);
    let mut made = None;
    if let Some(input) = input {
        check_name(&mut v, &input.name);
        let limits = Limits {
            run_usd: check_usd(&mut v, "run_usd", input.run_usd, MAX_RUN_USD),
            day_starts: check_starts(&mut v, input.day_starts),
            day_usd: check_usd(&mut v, "day_usd", input.day_usd, MAX_DAY_USD),
        };
        let action = match (input.action, input.recipe) {
            (ActionIn::Recipe, Some(recipe)) => Some(Action::Recipe(recipe)),
            (ActionIn::Agent, None) => Some(Action::Agent),
            (ActionIn::Recipe, None) => {
                v.error(vec!["body".into(), "recipe".into()], "say which recipe to start");
                None
            }
            (ActionIn::Agent, Some(_)) => {
                v.error(vec!["body".into(), "recipe".into()], "the agent is no recipe; leave this out");
                None
            }
        };
        made = action.map(|action| NewRule {
            case_id: input.case_id,
            name: input.name.trim().to_owned(),
            alert_kind: input.alert_kind,
            monitor_id: input.monitor_id,
            changes: once(input.changes),
            action,
            input: input.input,
            take: input.take,
            limits,
        });
    }
    v.finish()?;
    let Some(new) = made else { return Err(Problem::invalid(Vec::new()).into()) };
    let mut tx = state.db.begin().await?;
    let id = store::create(&mut tx, state.check_recipe, new).await?;
    tx.commit().await?;
    show(&state, &id, StatusCode::CREATED).await
}

/// Each once, in the order given.
fn once(changes: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for change in changes {
        if !out.contains(&change) {
            out.push(change);
        }
    }
    out
}

#[derive(Deserialize)]
struct RulePatchIn {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    active: Option<bool>,
    #[serde(default)]
    changes: Option<Vec<String>>,
    #[serde(default)]
    input: Option<Map<String, Value>>,
    #[serde(default)]
    take: Option<BTreeMap<String, String>>,
    #[serde(default, deserialize_with = "lax::opt_float")]
    run_usd: Option<f64>,
    #[serde(default, deserialize_with = "lax::opt_int")]
    day_starts: Option<i64>,
    #[serde(default, deserialize_with = "lax::opt_float")]
    day_usd: Option<f64>,
}

/// Turns a rule on or off, or changes its name, its values or its limits.
async fn update_rule(State(state): State<MonitorsState>, path: PathParams, raw: RawBody) -> Answer {
    let id = rule_id(&path);
    let mut v = Validator::new();
    let mut change = RulePatch::default();
    if let Some(input) = v.body::<RulePatchIn>(&raw) {
        if let Some(name) = &input.name {
            check_name(&mut v, name);
        }
        change = RulePatch {
            name: input.name.map(|n| n.trim().to_owned()),
            active: input.active,
            changes: input.changes.map(once),
            input: input.input,
            take: input.take,
            run_usd: input.run_usd.map(|usd| check_usd(&mut v, "run_usd", usd, MAX_RUN_USD)),
            day_starts: input.day_starts.map(|n| check_starts(&mut v, n)),
            day_usd: input.day_usd.map(|usd| check_usd(&mut v, "day_usd", usd, MAX_DAY_USD)),
        };
    }
    v.finish()?;
    let mut tx = state.db.begin().await?;
    store::update(&mut tx, state.check_recipe, &id, &change, now()).await?;
    tx.commit().await?;
    show(&state, &id, StatusCode::OK).await
}

/// Deletes a rule. What it started stays.
async fn delete_rule(State(state): State<MonitorsState>, path: PathParams) -> Answer {
    let mut tx = state.db.begin().await?;
    store::delete(&mut tx, &rule_id(&path)).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Serialize)]
struct RuleValues {
    adapter: &'static str,
    /// The fields `values.<field>` can name.
    fields: Vec<&'static str>,
}

#[derive(Serialize)]
struct RuleKindsOut {
    alert_kinds: Vec<&'static str>,
    sources: [&'static str; SOURCES.len()],
    values: Vec<RuleValues>,
    max_run_usd: f64,
    max_day_starts: i64,
    max_day_usd: f64,
}

/// What a rule can listen to and take from an alert.
async fn list_rule_kinds(State(state): State<MonitorsState>) -> Response {
    let values = WATCHES
        .iter()
        .filter(|w| state.registry.get(w.adapter).is_some())
        .map(|w| RuleValues { adapter: w.adapter, fields: w.key.iter().chain(w.watched).copied().collect() })
        .collect();
    let out = RuleKindsOut {
        alert_kinds: LISTENS_TO.iter().map(|kind| kind.as_str()).collect(),
        sources: SOURCES,
        values,
        max_run_usd: MAX_RUN_USD,
        max_day_starts: MAX_DAY_STARTS,
        max_day_usd: MAX_DAY_USD,
    };
    output::json(StatusCode::OK, &out)
}

#[derive(Serialize)]
struct RuleStartsOut {
    items: Vec<RuleStart>,
    next_cursor: Option<String>,
}

/// What rules did with alerts, newest first.
async fn list_rule_starts(State(state): State<MonitorsState>, query: QueryParams) -> Answer {
    let mut v = Validator::new();
    let limit = v.int(query.param("limit"), IntRule::with_default(50).ge(1).le(200));
    v.finish()?;
    let text = |name: &str| query.get(name).map(str::to_owned);
    let filter = Filter {
        case_id: text("case_id"),
        rule_id: text("rule_id"),
        alert_id: text("alert_id"),
        job_id: text("job_id"),
        investigation_id: text("investigation_id"),
        after: after(&query)?,
    };
    let mut conn = state.db.acquire().await?;
    let rows = store::starts(&mut conn, &filter, limit + 1).await?;
    let page = Page::from_overfetch(rows, usize::try_from(limit).unwrap_or(0), |s| cursor_of(s.ts, &s.id));
    let out = RuleStartsOut { items: page.items, next_cursor: page.next_cursor };
    Ok(output::json(StatusCode::OK, &out))
}
