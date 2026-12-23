//! The AI settings routes, ported from `heimdall/api/routes/ai.py` (status and the Anthropic key,
//! AI-006, NFR-008, ADR-0028) and `heimdall/api/routes/spend.py` (spend caps and usage, AI-011).
//! Every route needs the signed-in operator; each request runs in one transaction, committed when
//! the route succeeds and rolled back on any error, as the Python `DbSession` does.
//!
//! The routes that start jobs or read job results (extraction, summary, suggestions) belong to the
//! jobs crate (R18); the proposals queue is in heimdall-graph.

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{FromRef, Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use heimdall_core::config::Settings;
use heimdall_core::vault::{ANTHROPIC_API_KEY, Vault};
use heimdall_http::problem::no_content;
use heimdall_http::{FieldError, LocPart, Problem, Sessions, SignedIn, pyjson, require_operator};
use heimdall_store::Database;
use heimdall_store::audit::{self, Entry};
use heimdall_store::sqlx::{self, PgConnection};
use serde_json::{Map, Value};

use crate::claude::effort_name;
use crate::keys;
use crate::ledger::{self, LedgerError, Totals};
use crate::limits::{SpendLimits, refusal, validate_api_key};
use crate::ojson::OJson;
use crate::plans::{self, Billing, HelperDesk, PlanDesk};
use crate::policy::{DEFAULT_POLICY, LLM_POLICIES};
use crate::pydantic::{Obj, list};

/// What the routes need.
pub struct AiState<O> {
    pub db: Database,
    pub settings: Arc<Settings>,
    pub sessions: Sessions<O>,
    /// Where the subscription routes send what only the worker may do.
    pub desk: Arc<dyn PlanDesk>,
    /// The local helper, for the subscriptions it runs.
    pub helper: Arc<dyn HelperDesk>,
}

impl<O> Clone for AiState<O> {
    fn clone(&self) -> Self {
        Self {
            db: self.db.clone(),
            settings: self.settings.clone(),
            sessions: self.sessions.clone(),
            desk: self.desk.clone(),
            helper: self.helper.clone(),
        }
    }
}

impl<O> FromRef<AiState<O>> for Sessions<O> {
    fn from_ref(state: &AiState<O>) -> Self {
        state.sessions.clone()
    }
}

/// The AI router, every route behind the operator check but the address the browser comes back to from
/// a ChatGPT sign-in, which only takes the answer to a sign-in the operator started.
pub fn router<O: SignedIn>(state: AiState<O>) -> Router {
    Router::new()
        .route("/api/ai/status", get(get_ai_status::<O>))
        .route(
            "/api/ai/anthropic-key",
            axum::routing::put(set_anthropic_key::<O>).delete(clear_anthropic_key::<O>),
        )
        .route("/api/ai/usage", get(get_ai_usage::<O>))
        .route(
            "/api/ai/spend-limits",
            axum::routing::put(set_spend_limits::<O>).delete(clear_spend_limits::<O>),
        )
        .route("/api/cases/{case_id}/ai/usage", get(get_case_ai_usage::<O>))
        .merge(crate::plans::routes::router::<O>())
        .route_layer(axum::middleware::from_fn_with_state(state.sessions.clone(), require_operator::<O>))
        .merge(crate::plans::routes::callback_router::<O>())
        .with_state(state)
}

/// These routes' part of the API's OpenAPI document (paths and schemas), as the frozen
/// `frontend/src/api/openapi.json` has it.
pub fn openapi() -> Value {
    serde_json::from_str(include_str!("../data/openapi.json")).unwrap_or(Value::Null)
}

// --- errors ---------------------------------------------------------------------------------------

/// A route's error: a problem response, or a failure no handler takes (Starlette's plain 500).
pub(crate) enum RouteError {
    Problem(Problem),
    Internal,
}

impl From<Problem> for RouteError {
    fn from(p: Problem) -> Self {
        Self::Problem(p)
    }
}

impl From<sqlx::Error> for RouteError {
    fn from(e: sqlx::Error) -> Self {
        tracing::error!(module = "ai", error = %e, "ai.route_failed");
        Self::Internal
    }
}

impl From<LedgerError> for RouteError {
    fn from(e: LedgerError) -> Self {
        tracing::error!(module = "ai", error = %e, "ai.route_failed");
        Self::Internal
    }
}

impl From<audit::AuditError> for RouteError {
    fn from(e: audit::AuditError) -> Self {
        tracing::error!(module = "ai", error = %e, "ai.route_failed");
        Self::Internal
    }
}

impl From<keys::KeyError> for RouteError {
    fn from(e: keys::KeyError) -> Self {
        tracing::error!(module = "ai", error = %e, "ai.route_failed");
        Self::Internal
    }
}

impl IntoResponse for RouteError {
    fn into_response(self) -> Response {
        match self {
            Self::Problem(p) => p.into_response(),
            Self::Internal => {
                let mut response = Response::new(Body::from("Internal Server Error"));
                *response.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
                response.headers_mut().insert(
                    header::CONTENT_TYPE,
                    header::HeaderValue::from_static("text/plain; charset=utf-8"),
                );
                response
            }
        }
    }
}

pub(crate) type RouteResult = Result<Response, RouteError>;

pub(crate) fn json(body: String) -> Response {
    let mut response = Response::new(Body::from(body));
    response.headers_mut().insert(header::CONTENT_TYPE, header::HeaderValue::from_static("application/json"));
    response
}

/// Runs the body in a transaction: committed when it returns `Ok`, rolled back otherwise.
macro_rules! in_transaction {
    ($db:expr, |$conn:ident| $body:expr) => {{
        let mut tx = $db.begin().await?;
        let result: RouteResult = {
            let $conn: &mut PgConnection = &mut tx;
            $body
        };
        match result {
            Ok(response) => {
                tx.commit().await?;
                Ok(response)
            }
            Err(e) => {
                drop(tx);
                Err(e)
            }
        }
    }};
}

pub(crate) use in_transaction;

/// A request body as the models read it: FastAPI's answers for a body that is missing, not JSON or
/// not parseable, else the JSON with its keys in the order sent.
pub(crate) fn read_body(headers: &HeaderMap, bytes: &[u8]) -> Result<OJson, RouteError> {
    let required = || {
        Problem::invalid(vec![FieldError {
            loc: vec![LocPart::from("body")],
            msg: heimdall_http::params::FIELD_REQUIRED.to_owned(),
        }])
    };
    match heimdall_http::RawBody::read(headers, bytes)? {
        heimdall_http::RawBody::Missing | heimdall_http::RawBody::Json(Value::Null) => Err(required().into()),
        heimdall_http::RawBody::NotJson => Err(Problem::invalid(vec![FieldError {
            loc: vec![LocPart::from("body")],
            msg: crate::limits::NOT_AN_OBJECT.to_owned(),
        }])
        .into()),
        heimdall_http::RawBody::Json(_) => {
            let text = pyjson::decode_text(bytes).ok_or(RouteError::Internal)?;
            OJson::parse(&text).ok_or(RouteError::Internal)
        }
    }
}

// --- status and key -------------------------------------------------------------------------------

const UNREADABLE_KEY: &str = "the key entered here can't be decrypted: HEIMDALL_SECRETS_KEY is missing or changed, or \
                              the stored value is damaged; enter it again";

async fn status_json(settings: &Settings, conn: &mut PgConnection) -> Result<String, RouteError> {
    let ai = &settings.ai;
    let stored = keys::info(conn, settings.secrets_key.as_ref(), ANTHROPIC_API_KEY).await?;
    let env_set = ai.anthropic_api_key.as_ref().is_some_and(|k| !k.is_empty());
    let problem = stored.as_ref().filter(|s| !s.readable).map(|_| UNREADABLE_KEY);
    let source = match (&stored, env_set) {
        (Some(_), _) => Some("settings"),
        (None, true) => Some("environment"),
        (None, false) => None,
    };
    // A stored key never falls back.
    let key_set = stored.as_ref().map_or(env_set, |s| s.readable);
    let route_known = settings.egress_routes.contains_key(&ai.route);
    let storage_ready = Vault::new(settings.secrets_key.as_ref()).is_ok();
    let updated_at = stored
        .as_ref()
        .and_then(|s| s.updated_at)
        .map_or_else(|| "null".to_owned(), |at| format!("\"{}\"", crate::pydantic::datetime(at)));
    let hosted = Obj::new()
        .bool("configured", key_set && route_known)
        .bool("api_key_set", key_set)
        .opt_str("api_key_source", source)
        .opt_str("api_key_hint", stored.as_ref().map(|s| s.hint.as_str()).filter(|h| !h.is_empty()))
        .raw("api_key_updated_at", &updated_at)
        .opt_str("api_key_problem", problem)
        .bool("key_storage_ready", storage_ready)
        .str("model", &ai.model)
        .str("effort", effort_name(ai.effort))
        .str("route", &ai.route)
        .bool("route_known", route_known)
        .finish();
    let url_set = ai.ollama_url.as_deref().is_some_and(|u| !u.is_empty());
    let local = Obj::new()
        .bool("configured", url_set)
        .bool("url_set", url_set)
        .str("model", &ai.ollama_model)
        .str("embed_model", &ai.ollama_embed_model)
        .finish();
    let policies = list(LLM_POLICIES.iter().map(|p| serde_json::to_string(p).unwrap_or_default()));
    Ok(Obj::new()
        .raw("hosted", &hosted)
        .raw("local", &local)
        .raw("policies", &policies)
        .str("default_policy", DEFAULT_POLICY)
        .finish())
}

/// `GET /api/ai/status`: which LLM providers are configured (ADR-0010). Nothing is contacted, and
/// no key's value is returned: for a key entered in Settings, only its last 4 characters.
async fn get_ai_status<O: SignedIn>(State(state): State<AiState<O>>) -> RouteResult {
    in_transaction!(state.db, |conn| Ok(json(status_json(&state.settings, conn).await?)))
}

/// `PUT /api/ai/anthropic-key`: enter or replace the Anthropic API key, stored sealed under
/// `HEIMDALL_SECRETS_KEY`. 409 when that isn't set.
async fn set_anthropic_key<O: SignedIn>(
    State(state): State<AiState<O>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> RouteResult {
    let body = read_body(&headers, &bytes)?;
    let api_key = validate_api_key(&body, &[LocPart::from("body")]).map_err(Problem::invalid)?;
    let vault =
        Vault::new(state.settings.secrets_key.as_ref()).map_err(|e| Problem::new(409, e.to_string()))?;
    in_transaction!(state.db, |conn| {
        keys::put(conn, &vault, ANTHROPIC_API_KEY, &api_key).await?;
        audit::append(
            conn,
            Entry::new("operator", "settings.secret_set").subject("secret", ANTHROPIC_API_KEY),
        )
        .await?;
        Ok(json(status_json(&state.settings, conn).await?))
    })
}

/// `DELETE /api/ai/anthropic-key`: remove the key entered in Settings.
async fn clear_anthropic_key<O: SignedIn>(State(state): State<AiState<O>>) -> RouteResult {
    in_transaction!(state.db, |conn| {
        if keys::clear(conn, ANTHROPIC_API_KEY).await? {
            audit::append(
                conn,
                Entry::new("operator", "settings.secret_clear").subject("secret", ANTHROPIC_API_KEY),
            )
            .await?;
        }
        Ok(no_content())
    })
}

// --- spend ----------------------------------------------------------------------------------------

/// The model whose price turns tokens into dollars, and what bills it in place of the Claude API: the one
/// chosen at a provider that bills by the token (AI-017), else the Claude API's.
async fn priced_model(
    settings: &Settings,
    conn: &mut PgConnection,
) -> Result<(String, Option<Billing>), RouteError> {
    Ok(match plans::choice(conn).await? {
        Some(Ok(c)) if c.plan.plan().billing == Billing::PerToken => (c.model, Some(Billing::PerToken)),
        Some(_) => (settings.ai.model.clone(), Some(Billing::Subscription)),
        None => (settings.ai.model.clone(), None),
    })
}

/// The model has a price that counts for it.
fn priced(limits: &SpendLimits, model: &str, billing: Option<Billing>) -> bool {
    match billing {
        Some(Billing::PerToken) => limits.for_api_model(model).price_for(model).is_some(),
        _ => limits.price_for(model).is_some(),
    }
}

/// `AiUsageOut`'s fields, without the closing brace, so the case route can add `case`.
async fn usage_obj(
    settings: &Settings,
    conn: &mut PgConnection,
    case_id: Option<&str>,
) -> Result<Obj, RouteError> {
    let ai = &settings.ai;
    let (limits, source) = ledger::load_limits(conn, ai).await?;
    let since = ledger::today_start();
    let day = ledger::totals(conn, None, Some(since), None).await?;
    let case = match case_id {
        Some(id) => ledger::totals(conn, Some(id), None, None).await?,
        None => Totals::default(),
    };
    let (model, billing) = priced_model(settings, conn).await?;
    let holding = match billing {
        Some(Billing::Subscription) => limits.on_a_plan(),
        Some(Billing::PerToken) => limits.for_api_model(&model),
        None => limits.clone(),
    };
    let blocked = refusal(&holding, &case, &day, &model, 0);
    let mut obj = Obj::new()
        .raw("limits", &limits.to_json())
        .str("limits_source", source.as_str())
        .str("hosted_model", &model)
        .bool("hosted_model_priced", priced(&limits, &model, billing))
        .raw("day", &day.to_json())
        .datetime("day_started_at", since)
        .opt_str("blocked", blocked.as_deref());
    if case_id.is_some() {
        obj = obj.raw("case", &case.to_json());
    }
    Ok(obj)
}

/// `GET /api/ai/usage`: today's AI use across all cases against the day caps, with the caps and
/// the price table.
async fn get_ai_usage<O: SignedIn>(State(state): State<AiState<O>>) -> RouteResult {
    in_transaction!(state.db, |conn| Ok(json(usage_obj(&state.settings, conn, None).await?.finish())))
}

/// `PUT /api/ai/spend-limits`: save the caps and the price table. 422 for a dollar cap with no
/// price for the hosted model.
async fn set_spend_limits<O: SignedIn>(
    State(state): State<AiState<O>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> RouteResult {
    let body = read_body(&headers, &bytes)?;
    let limits = SpendLimits::validate(&body, &[LocPart::from("body")]).map_err(Problem::invalid)?;
    in_transaction!(state.db, |conn| {
        let (model, billing) = priced_model(&state.settings, conn).await?;
        if (limits.case_usd.is_some() || limits.day_usd.is_some()) && !priced(&limits, &model, billing) {
            return Err(Problem::new(422, format!("a dollar cap needs a price for {model}")).into());
        }
        ledger::save_limits(conn, &limits).await?;
        let details: Map<String, Value> = match limits.to_value() {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        audit::append(
            conn,
            Entry::new("operator", "settings.ai_spend_set")
                .subject("setting", ledger::SETTING_KEY)
                .details(details),
        )
        .await?;
        Ok(json(usage_obj(&state.settings, conn, None).await?.finish()))
    })
}

/// `DELETE /api/ai/spend-limits`: forget the saved limits; the environment's apply again.
async fn clear_spend_limits<O: SignedIn>(State(state): State<AiState<O>>) -> RouteResult {
    in_transaction!(state.db, |conn| {
        if ledger::clear_limits(conn).await? {
            audit::append(
                conn,
                Entry::new("operator", "settings.ai_spend_clear").subject("setting", ledger::SETTING_KEY),
            )
            .await?;
        }
        Ok(no_content())
    })
}

/// `GET /api/cases/{case_id}/ai/usage`: the case's AI use against the case caps, and today's
/// against the day caps.
async fn get_case_ai_usage<O: SignedIn>(
    State(state): State<AiState<O>>,
    Path(case_id): Path<String>,
) -> RouteResult {
    in_transaction!(state.db, |conn| {
        let exists = sqlx::query_scalar!(r#"SELECT 1 AS "one!" FROM core."case" WHERE id = $1"#, case_id)
            .fetch_optional(&mut *conn)
            .await?
            .is_some();
        if !exists {
            return Err(Problem::new(404, "case not found").into());
        }
        Ok(json(usage_obj(&state.settings, conn, Some(&case_id)).await?.finish()))
    })
}
