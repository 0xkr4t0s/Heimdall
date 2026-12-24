//! The routes of Settings for the providers in place of the Claude API (AI-014, AI-017): the plans and where each stands, their keys, the
//! ChatGPT sign-in, and which one runs in place of the Claude API. No route returns a key or a token.

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::{get, post, put};
use heimdall_core::config::Settings;
use heimdall_core::vault::Vault;
use heimdall_http::{LocPart, Problem, SignedIn};
use heimdall_store::audit::{self, Entry};
use heimdall_store::sqlx::PgConnection;
use serde_json::{Map, Value, json};

use super::chatgpt::{self, ReceiveError};
use super::desk::{PlanAnswer, PlanTask};
use super::helper::{self, HelperAccess, HelperCaller, HelperProvider};
use super::{Billing, Choice, PLANS, Plan, PlanId, Reach, Standing};
use crate::keys::{self, KeyError};
use crate::ledger;
use crate::limits::{MAX_PRICES, TokenPrice, token_price, validate_api_key};
use crate::ojson::OJson;
use crate::routes::{AiState, RouteError, RouteResult, in_transaction, json, read_body};

/// The port Heimdall is published on by default (deploy/docker-compose.yml).
const DEFAULT_PORT: u16 = 8080;
const MODEL_MAX: usize = 120;

pub(crate) fn router<O: SignedIn>() -> Router<AiState<O>> {
    Router::new()
        .route("/api/ai/plans", get(get_ai_plans::<O>))
        .route("/api/ai/plan-choice", put(choose_ai_plan::<O>).delete(clear_ai_plan_choice::<O>))
        .route("/api/ai/plans/chatgpt/sign-in", post(start_chatgpt_sign_in::<O>))
        .route("/api/ai/plans/chatgpt/finish", post(finish_chatgpt_sign_in::<O>))
        .route("/api/ai/plans/chatgpt/sign-out", post(sign_out_of_chatgpt::<O>))
        .route("/api/ai/plans/{plan}/key", put(set_plan_key::<O>).delete(clear_plan_key::<O>))
        .route("/api/ai/plans/{plan}/models", get(get_plan_models::<O>))
}

pub(crate) fn callback_router<O: SignedIn>() -> Router<AiState<O>> {
    Router::new().route(chatgpt::CALLBACK_PATH, get(chatgpt_callback::<O>))
}

fn plan_named(name: &str) -> Result<&'static Plan, Problem> {
    PlanId::parse(name).map(PlanId::plan).ok_or_else(|| Problem::new(404, "no such AI provider"))
}

fn key_plan(name: &str) -> Result<&'static Plan, Problem> {
    let plan = plan_named(name)?;
    if !plan.takes_key() {
        return Err(Problem::new(409, format!("{} is connected by signing in, not with a key", plan.name)));
    }
    Ok(plan)
}

// --- what Settings shows --------------------------------------------------------------------------

/// How a plan is connected, as far as the operator may see it.
#[derive(Default)]
struct Connection {
    connected: bool,
    hint: Option<String>,
    account: Option<String>,
    problem: Option<&'static str>,
}

const UNREADABLE: &str =
    "it can't be decrypted: HEIMDALL_SECRETS_KEY is missing or changed, or the stored value is damaged";

async fn connection(
    settings: &Settings,
    conn: &mut PgConnection,
    plan: &Plan,
) -> Result<Connection, RouteError> {
    let master = settings.secrets_key.as_ref();
    if let Reach::Helper(_) = plan.reach {
        return Ok(Connection {
            connected: helper::signed_in(conn, plan.id).await?,
            ..Connection::default()
        });
    }
    if plan.id == PlanId::ChatGpt {
        return match chatgpt::session(conn, master).await {
            Ok(session) => Ok(session.map_or_else(Connection::default, |s| Connection {
                connected: s.tokens.is_some(),
                account: s.email,
                ..Connection::default()
            })),
            Err(KeyError::Vault(_)) => Ok(Connection { problem: Some(UNREADABLE), ..Connection::default() }),
            Err(e) => Err(e.into()),
        };
    }
    Ok(match keys::info(conn, master, &plan.id.secret_name()).await? {
        None => Connection::default(),
        Some(info) => Connection {
            connected: info.readable,
            hint: Some(info.hint).filter(|h| !h.is_empty()),
            account: None,
            problem: (!info.readable).then_some(UNREADABLE),
        },
    })
}

async fn plans_json(settings: &Settings, conn: &mut PgConnection) -> Result<String, RouteError> {
    let mut plans = Vec::new();
    for plan in &PLANS {
        let c = connection(settings, conn, plan).await?;
        plans.push(json!({
            "id": plan.id,
            "name": plan.name,
            "company": plan.company,
            "connects_with": match plan.reach {
                Reach::Helper(_) => "helper",
                Reach::Api { .. } if plan.takes_key() => "key",
                Reach::Api { .. } => "sign_in",
            },
            "billing": plan.billing,
            "standing": plan.standing,
            "takes_sound": plan.id.sound().is_some(),
            "says": plan.says,
            "says_url": plan.says_url,
            "manage_url": plan.manage_url,
            "connected": c.connected,
            "account": c.account,
            "key_hint": c.hint,
            "problem": c.problem,
        }));
    }
    let (choice, choice_problem) = match super::choice(conn).await? {
        None => (Value::Null, Value::Null),
        Some(Ok(c)) => (
            json!({"plan": c.plan, "model": c.model, "vision": c.vision,
                             "hears": c.hearing().is_some()}),
            Value::Null,
        ),
        Some(Err(e)) => (Value::Null, json!(e.to_string())),
    };
    let waiting = chatgpt::waiting(conn, settings.secrets_key.as_ref()).await?;
    Ok(json!({
        "choice": choice,
        "choice_problem": choice_problem,
        "plans": plans,
        "sign_in_waiting": waiting,
        "key_storage_ready": Vault::new(settings.secrets_key.as_ref()).is_ok(),
    })
    .to_string())
}

/// `GET /api/ai/plans`: every subscription Heimdall can run on, how it is connected and which one is
/// chosen. Nothing is contacted.
async fn get_ai_plans<O: SignedIn>(State(state): State<AiState<O>>) -> RouteResult {
    in_transaction!(state.db, |conn| Ok(json(plans_json(&state.settings, conn).await?)))
}

// --- keys -----------------------------------------------------------------------------------------

fn vault(settings: &Settings) -> Result<Vault, RouteError> {
    Vault::new(settings.secrets_key.as_ref()).map_err(|e| Problem::new(409, e.to_string()).into())
}

fn flag(body: &OJson, name: &str) -> bool {
    matches!(body.get(name), Some(OJson::Bool(true)))
}

/// `PUT /api/ai/plans/{plan}/key`: enter or replace a plan's key, sealed under `HEIMDALL_SECRETS_KEY`.
/// Where the provider doesn't clearly allow this use, the operator accepts that in the same request.
async fn set_plan_key<O: SignedIn>(
    State(state): State<AiState<O>>,
    Path(plan): Path<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> RouteResult {
    let plan = key_plan(&plan)?;
    let body = read_body(&headers, &bytes)?;
    let at = [LocPart::from("body")];
    let key = validate_api_key(&body, &at).map_err(Problem::invalid)?;
    let accepted = flag(&body, "accept_risk");
    if plan.standing != Standing::Allowed && !accepted {
        return Err(Problem::new(422, format!("{} Accept this to use the plan.", plan.says)).into());
    }
    let vault = vault(&state.settings)?;
    in_transaction!(state.db, |conn| {
        keys::put(conn, &vault, &plan.id.secret_name(), &key).await?;
        let details = Map::from_iter([
            ("standing".to_owned(), json!(plan.standing)),
            ("accepted_risk".to_owned(), json!(accepted)),
        ]);
        let entry = Entry::new("operator", "settings.ai_plan_key_set").subject("ai_plan", plan.id.as_str());
        audit::append(conn, entry.details(details)).await?;
        Ok(json(plans_json(&state.settings, conn).await?))
    })
}

/// `DELETE /api/ai/plans/{plan}/key`. A plan that is still chosen stays chosen: AI runs stop until the
/// operator picks what comes next.
async fn clear_plan_key<O: SignedIn>(
    State(state): State<AiState<O>>,
    Path(plan): Path<String>,
) -> RouteResult {
    let plan = key_plan(&plan)?;
    in_transaction!(state.db, |conn| {
        if keys::clear(conn, &plan.id.secret_name()).await? {
            let entry = Entry::new("operator", "settings.ai_plan_key_clear");
            audit::append(conn, entry.subject("ai_plan", plan.id.as_str())).await?;
        }
        Ok(json(plans_json(&state.settings, conn).await?))
    })
}

// --- the worker's part ----------------------------------------------------------------------------

fn failed(class: &str, message: String) -> Problem {
    Problem::new(if class == "NotConfigured" { 409 } else { 502 }, message)
}

/// Ask the worker; its failure as the problem the operator reads.
async fn ask<O>(state: &AiState<O>, task: PlanTask) -> Result<PlanAnswer, Problem> {
    match state.desk.ask(task).await {
        Ok(PlanAnswer::Failed { class, message }) => Err(failed(&class, message)),
        Ok(answer) => Ok(answer),
        Err(e) => Err(Problem::new(503, e.message)),
    }
}

/// `GET /api/ai/plans/{plan}/models`: the models the connected account can use, asked of the provider.
async fn get_plan_models<O: SignedIn>(
    State(state): State<AiState<O>>,
    Path(plan): Path<String>,
) -> RouteResult {
    let plan = plan_named(&plan)?;
    let access = HelperAccess {
        desk: state.helper.clone(),
        caller: HelperCaller { actor: "operator".to_owned(), case_id: None },
    };
    if let Some(provider) = HelperProvider::new(plan, access) {
        let models = provider.models().await.map_err(|e| failed(e.error_class(), e.message.clone()))?;
        return Ok(json(json!({"models": models}).to_string()));
    }
    match ask(&state, PlanTask::Models { plan: plan.id }).await? {
        PlanAnswer::Models { models } => Ok(json(json!({"models": models}).to_string())),
        _ => Err(RouteError::Internal),
    }
}

// --- the choice -----------------------------------------------------------------------------------

/// The model's price as the request gives it. A subscription has none.
fn price_in(plan: &Plan, body: &OJson) -> Result<Option<TokenPrice>, Problem> {
    match body.get("price") {
        Some(price) if plan.billing == Billing::PerToken && *price != OJson::Null => {
            let at = [LocPart::from("body"), LocPart::from("price")];
            token_price(price, &at).map(Some).map_err(Problem::invalid)
        }
        _ => Ok(None),
    }
}

/// `PUT /api/ai/plan-choice`: run on this plan and model instead of the Claude API. A `price` goes into
/// the price table of the spend caps.
async fn choose_ai_plan<O: SignedIn>(
    State(state): State<AiState<O>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> RouteResult {
    let body = read_body(&headers, &bytes)?;
    let text = |name: &str| match body.get(name) {
        Some(OJson::Str(s)) => s.trim().to_owned(),
        _ => String::new(),
    };
    let plan = plan_named(&text("plan"))?;
    let model = text("model");
    let odd = |c: char| c.is_whitespace() || c.is_control();
    if model.is_empty() || model.chars().count() > MODEL_MAX || model.chars().any(odd) {
        return Err(Problem::new(422, "choose a model by its id, up to 120 characters without spaces").into());
    }
    let price = price_in(plan, &body)?;
    let hears = match body.get("hears") {
        Some(OJson::Bool(hears)) => Some(*hears),
        _ => None,
    };
    let choice = Choice { plan: plan.id, model, vision: flag(&body, "vision"), hears };
    in_transaction!(state.db, |conn| {
        if !connection(&state.settings, conn, plan).await?.connected {
            return Err(Problem::new(409, format!("{} isn't connected yet", plan.name)).into());
        }
        super::choose(conn, &choice).await?;
        let mut details = Map::from_iter([
            ("model".to_owned(), json!(choice.model)),
            ("vision".to_owned(), json!(choice.vision)),
            ("hears".to_owned(), json!(choice.hearing().is_some())),
        ]);
        if let Some(price) = price {
            let (mut limits, _) = ledger::load_limits(conn, &state.settings.ai).await?;
            if limits.prices.iter().find(|(name, _)| *name == choice.model).map(|(_, p)| *p) != Some(price) {
                if !limits.set_price(&choice.model, price) {
                    let why = format!("the price table holds {MAX_PRICES} models and is full");
                    return Err(Problem::new(422, why).into());
                }
                ledger::save_limits(conn, &limits).await?;
            }
            details.insert("price".to_owned(), json!({"input": price.input, "output": price.output}));
        }
        let entry = Entry::new("operator", "settings.ai_plan_chosen").subject("ai_plan", plan.id.as_str());
        audit::append(conn, entry.details(details)).await?;
        Ok(json(plans_json(&state.settings, conn).await?))
    })
}

/// `DELETE /api/ai/plan-choice`: back to the Claude API.
async fn clear_ai_plan_choice<O: SignedIn>(State(state): State<AiState<O>>) -> RouteResult {
    in_transaction!(state.db, |conn| {
        if super::unchoose(conn).await? {
            let entry = Entry::new("operator", "settings.ai_plan_unchosen");
            audit::append(conn, entry.subject("setting", super::SETTING_KEY)).await?;
        }
        Ok(json(plans_json(&state.settings, conn).await?))
    })
}

// --- ChatGPT --------------------------------------------------------------------------------------

/// The port the operator's browser reaches Heimdall on, when it does so on this computer. OpenAI only
/// sends the browser to 127.0.0.1; from anywhere else the operator pastes the address.
fn local_port(headers: &HeaderMap) -> Option<u16> {
    let host = headers.get(header::HOST)?.to_str().ok()?;
    let host: axum::http::uri::Authority = host.parse().ok()?;
    matches!(host.host(), "127.0.0.1" | "localhost" | "[::1]").then(|| host.port_u16().unwrap_or(80))
}

/// `POST /api/ai/plans/chatgpt/sign-in`: start a sign-in. The answer is the address to open.
async fn start_chatgpt_sign_in<O: SignedIn>(
    State(state): State<AiState<O>>,
    headers: HeaderMap,
) -> RouteResult {
    vault(&state.settings)?;
    let port = local_port(&headers);
    in_transaction!(state.db, |conn| {
        let master = state.settings.secrets_key.as_ref();
        let url = chatgpt::begin(conn, master, port.unwrap_or(DEFAULT_PORT)).await?;
        audit::append(
            conn,
            Entry::new("operator", "settings.ai_plan_sign_in_started").subject("ai_plan", "chatgpt"),
        )
        .await?;
        Ok(json(json!({"url": url, "returns_here": port.is_some()}).to_string()))
    })
}

/// Check what the browser brought back and have the worker finish the sign-in.
async fn finish<O>(state: &AiState<O>, query: &str) -> Result<(), RouteError> {
    let master = state.settings.secrets_key.as_ref();
    let mut tx = state.db.begin().await?;
    match chatgpt::receive(&mut tx, master, query).await {
        Ok(()) => {}
        Err(ReceiveError::Callback(e)) => return Err(Problem::new(409, e.to_string()).into()),
        Err(ReceiveError::Key(e)) => return Err(e.into()),
    }
    tx.commit().await?;
    ask(state, PlanTask::SignIn).await?;
    let mut tx = state.db.begin().await?;
    let entry = Entry::new("operator", "settings.ai_plan_signed_in").subject("ai_plan", "chatgpt");
    audit::append(&mut tx, entry).await?;
    tx.commit().await?;
    Ok(())
}

/// `POST /api/ai/plans/chatgpt/finish`: the address the browser ended up on, pasted by the operator
/// because the page couldn't load there.
async fn finish_chatgpt_sign_in<O: SignedIn>(
    State(state): State<AiState<O>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> RouteResult {
    let body = read_body(&headers, &bytes)?;
    let query = match body.get("address") {
        Some(OJson::Str(address)) => address.trim().split_once('?').map(|(_, q)| q.to_owned()),
        _ => None,
    };
    let Some(query) = query else {
        return Err(Problem::new(
            422,
            "paste the whole address from the browser; it starts with http://127.0.0.1 and has a ? in it",
        )
        .into());
    };
    finish(&state, query.split('#').next().unwrap_or("")).await?;
    in_transaction!(state.db, |conn| Ok(json(plans_json(&state.settings, conn).await?)))
}

/// `GET /api/ai/plans/chatgpt/callback`: where OpenAI sends the browser. There is no session to check:
/// the cookie is `SameSite=strict`, and the page may be on 127.0.0.1 where the operator signed in on
/// localhost. The state in the address, which only the operator's sign-in was given, stands in for it.
async fn chatgpt_callback<O: SignedIn>(
    State(state): State<AiState<O>>,
    RawQuery(query): RawQuery,
) -> Response {
    let (status, title, text) = match finish(&state, &query.unwrap_or_default()).await {
        Ok(()) => (
            StatusCode::OK,
            "ChatGPT is connected",
            "You can close this page and go back to Heimdall.".into(),
        ),
        Err(RouteError::Problem(p)) => {
            let status = StatusCode::from_u16(p.status).unwrap_or(StatusCode::CONFLICT);
            (status, "ChatGPT isn't connected", p.detail.clone())
        }
        Err(RouteError::Internal) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "ChatGPT isn't connected",
            "Something went wrong. Start the sign-in again in Settings.".to_owned(),
        ),
    };
    let text = text.replace('&', "&amp;").replace('<', "&lt;");
    let page = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>{title}</title><h1>{title}</h1><p>{text}</p></html>"
    );
    let mut response = Response::new(Body::from(page));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// `POST /api/ai/plans/chatgpt/sign-out`: end the session at OpenAI and here. `forget` also drops this
/// deployment's registration, so that another account can sign in.
async fn sign_out_of_chatgpt<O: SignedIn>(
    State(state): State<AiState<O>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> RouteResult {
    let forget = if bytes.is_empty() { false } else { flag(&read_body(&headers, &bytes)?, "forget") };
    // The tokens go here either way; the operator is told when OpenAI didn't confirm.
    let confirmed = matches!(ask(&state, PlanTask::Revoke).await, Ok(PlanAnswer::Done { confirmed: true }));
    in_transaction!(state.db, |conn| {
        if chatgpt::forget(conn, state.settings.secrets_key.as_ref(), forget).await? {
            let details = Map::from_iter([("confirmed".to_owned(), json!(confirmed))]);
            let entry = Entry::new("operator", "settings.ai_plan_signed_out").subject("ai_plan", "chatgpt");
            audit::append(conn, entry.details(details)).await?;
        }
        let plans: Value =
            serde_json::from_str(&plans_json(&state.settings, conn).await?).unwrap_or_default();
        Ok(json(json!({"confirmed": confirmed, "plans": plans}).to_string()))
    })
}
