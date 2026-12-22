//! The routes of the "Local helper" section in Settings (docs/07 §2), mounted by `heimdall-api` under
//! `/api`, behind its operator sign-in layer.

use axum::extract::{Extension, State};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use heimdall_auth::CurrentOperator;
use heimdall_auth::routes::ClientHost;
use heimdall_auth::service::{self, AuthError, Confirm};
use heimdall_core::config::AuthSettings;
use heimdall_helper_protocol::action::{StatusReport, TestReport};
use heimdall_helper_protocol::{Failure, FailureCode, Status, TestContainer};
use heimdall_http::Problem;
use heimdall_http::problem::no_content;
use heimdall_store::audit::{self, Entry};
use redis::aio::ConnectionManager;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;

use crate::hub::{Caller, Hub};
use crate::store;

/// What the routes need.
#[derive(Clone)]
pub struct HelperState {
    pub hub: Hub,
    pub redis: ConnectionManager,
    /// How many wrong codes are let through, as at sign-in.
    pub settings: AuthSettings,
}

pub fn router<S>(state: HelperState) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/helper", get(get_helper).delete(disconnect_helper))
        .route("/helper/pairing", post(start_helper_pairing).delete(stop_helper_pairing))
        .route("/helper/status", post(check_helper))
        .route("/helper/test", post(test_helper))
        .with_state(state)
}

/// These routes' part of the API's OpenAPI document (paths and schemas). The helper's WebSocket isn't
/// in it.
pub fn openapi() -> Value {
    serde_json::from_str(include_str!("../data/openapi.json")).unwrap_or(Value::Null)
}

#[derive(Serialize)]
struct HelperOut {
    paired: Option<PairedOut>,
    connected: bool,
    /// What the connected helper does.
    actions: Vec<String>,
    /// While a pairing code waits.
    #[serde(with = "time::serde::rfc3339::option")]
    pairing_expires_at: Option<OffsetDateTime>,
    /// Why no helper can be paired or connect, for the operator.
    problem: Option<String>,
}

#[derive(Serialize)]
struct PairedOut {
    name: String,
    platform: String,
    version: String,
    #[serde(with = "time::serde::rfc3339")]
    paired_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    last_connected_at: Option<OffsetDateTime>,
}

#[derive(Deserialize)]
struct PairingIn {
    totp: String,
}

#[derive(Serialize)]
struct PairingOut {
    /// Shown once; Heimdall doesn't give it again.
    code: String,
    #[serde(with = "time::serde::rfc3339")]
    expires_at: OffsetDateTime,
}

pub(crate) fn internal(error: &dyn std::fmt::Display) -> Problem {
    tracing::error!(module = "helper", %error, "helper.route_failed");
    Problem::new(500, "Internal Server Error")
}

/// A failed action as the operator's problem.
pub(crate) fn problem(failure: Failure) -> Problem {
    use FailureCode::{
        ConnectionLost, ContainerFailed, DockerUnavailable, Internal, NotConnected, RepositoryFailed,
        TimedOut,
    };
    let status = match failure.code {
        NotConnected | ConnectionLost | TimedOut | DockerUnavailable | ContainerFailed | RepositoryFailed
        | Internal => 503,
        _ => 409,
    };
    Problem::new(status, failure.message)
}

/// Whether the helper can be asked for something.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum HelperReady {
    NotPaired,
    NotConnected,
    /// The connected helper is from before it could do this, or its settings rule it out.
    Outdated,
    Ready,
}

pub(crate) async fn ready_for(hub: &Hub, action: &str) -> Result<HelperReady, Problem> {
    Ok(match hub.connected() {
        Some(info) if info.actions.iter().any(|a| a == action) => HelperReady::Ready,
        Some(_) => HelperReady::Outdated,
        None => {
            let paired = async { store::current(&mut *hub.db().acquire().await?).await };
            match paired.await.map_err(|e| internal(&e))? {
                Some(_) => HelperReady::NotConnected,
                None => HelperReady::NotPaired,
            }
        }
    })
}

/// The paired helper, whether it is connected, and whether a pairing code waits.
async fn get_helper(State(state): State<HelperState>) -> Result<Json<HelperOut>, Problem> {
    let paired = async { store::current(&mut *state.hub.db().acquire().await?).await };
    let paired = paired.await.map_err(|e| internal(&e))?;
    let connected = state.hub.connected().filter(|_| paired.is_some());
    Ok(Json(HelperOut {
        connected: connected.is_some(),
        actions: connected.map(|info| info.actions).unwrap_or_default(),
        pairing_expires_at: state.hub.pairing_until(),
        problem: state.hub.own_keys(paired.as_ref()).err().map(|e| e.to_string()),
        paired: paired.map(|p| PairedOut {
            name: p.name,
            platform: p.platform,
            version: p.version,
            paired_at: p.paired_at,
            last_connected_at: p.last_connected_at,
        }),
    }))
}

/// A new pairing code, for a fresh authenticator code: a stolen session alone can't pair a helper.
async fn start_helper_pairing(
    State(state): State<HelperState>,
    Extension(operator): Extension<CurrentOperator>,
    ClientHost(client): ClientHost,
    heimdall_http::Json(body): heimdall_http::Json<PairingIn>,
) -> Result<Json<PairingOut>, Problem> {
    state.hub.own_keys(None).map_err(|e| Problem::new(409, e.to_string()))?;
    let mut redis = state.redis.clone();
    let mut tx = state.hub.db().begin().await.map_err(|e| internal(&e))?;
    if store::current(&mut tx).await.map_err(|e| internal(&e))?.is_some() {
        return Err(Problem::new(409, "a helper is already paired; disconnect it first"));
    }
    let confirmed = service::confirm_totp(
        &mut tx,
        &mut redis,
        Confirm {
            operator: &operator,
            totp_code: body.totp.trim(),
            client: &client,
            max_failures: state.settings.login_max_failures,
            window_s: state.settings.login_window_s,
            now: None,
        },
    )
    .await;
    match confirmed {
        Ok(()) => {
            audit::append(&mut tx, Entry::new("operator", "helper.pairing_started"))
                .await
                .map_err(|e| internal(&e))?;
            tx.commit().await.map_err(|e| internal(&e))?;
        }
        Err(refused @ AuthError::Refused { .. }) => {
            // The failed attempt stays in the audit log.
            tx.commit().await.map_err(|e| internal(&e))?;
            return Err(refused.problem().unwrap_or_else(|| internal(&refused)));
        }
        Err(e) => return Err(internal(&e)),
    }
    let (code, expires_at) = state.hub.start_pairing();
    Ok(Json(PairingOut { code: code.show(), expires_at }))
}

/// Takes back a pairing code that waits.
async fn stop_helper_pairing(State(state): State<HelperState>) -> Response {
    state.hub.stop_pairing();
    no_content()
}

/// Forgets the paired helper and, when it is connected, tells it to forget Heimdall.
async fn disconnect_helper(State(state): State<HelperState>) -> Result<Response, Problem> {
    match state.hub.disconnect().await {
        Ok(true) => Ok(no_content()),
        Ok(false) => Err(Problem::new(404, "no helper is paired")),
        Err(e) => Err(internal(&e)),
    }
}

/// Asks the helper how it and its Docker are.
async fn check_helper(State(state): State<HelperState>) -> Result<Json<StatusReport>, Problem> {
    let call = state.hub.call(Caller::operator(), &Status {}).await.map_err(problem)?;
    call.output().await.map(Json).map_err(problem)
}

/// Starts a harmless container and lists what it could and couldn't do. The first time builds its
/// images, which takes minutes. A request that is given up stops the container.
async fn test_helper(State(state): State<HelperState>) -> Result<Json<TestReport>, Problem> {
    let call = state.hub.call(Caller::operator(), &TestContainer {}).await.map_err(problem)?;
    call.output().await.map(Json).map_err(problem)
}
