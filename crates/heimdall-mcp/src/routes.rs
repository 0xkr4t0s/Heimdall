//! The routes of "AI assistants" in Settings (docs/07 §2), mounted by `heimdall-api` under `/api`,
//! behind its operator sign-in layer.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use heimdall_http::problem::no_content;
use heimdall_http::{PathParams, Problem};
use heimdall_store::audit::{self, Entry};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::McpState;
use crate::access::{self, Client, CreateError};

/// The routes, with their state applied. Paths are without `/api`.
pub fn router<S>(state: McpState) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/mcp/access", get(get_mcp_access).put(set_mcp_access))
        .route("/mcp/tokens", post(create_mcp_token))
        .route("/mcp/tokens/{token_id}", delete(revoke_mcp_token))
        .with_state(state)
}

/// This crate's part of the API's OpenAPI document: these routes, and the endpoint.
pub fn openapi() -> Value {
    serde_json::from_str(include_str!("../data/openapi.json")).unwrap_or(Value::Null)
}

#[derive(Serialize)]
struct AccessOut {
    enabled: bool,
    tokens: Vec<Client>,
}

#[derive(Deserialize)]
struct AccessIn {
    enabled: bool,
}

#[derive(Deserialize)]
struct TokenIn {
    name: String,
    #[serde(default)]
    runs: bool,
}

#[derive(Serialize)]
struct TokenOut {
    #[serde(flatten)]
    client: Client,
    /// Shown once; Heimdall can't show it again.
    token: String,
}

fn internal(error: &dyn std::fmt::Display) -> Problem {
    tracing::error!(module = "mcp", %error, "mcp.route_failed");
    Problem::new(500, "Internal Server Error")
}

async fn get_mcp_access(State(state): State<McpState>) -> Result<Json<AccessOut>, Problem> {
    let read = async {
        let mut conn = state.db.acquire().await?;
        let enabled = access::enabled(&mut conn).await?;
        Ok::<_, sqlx::Error>(AccessOut { enabled, tokens: access::clients(&mut conn).await? })
    };
    read.await.map(Json).map_err(|e| internal(&e))
}

async fn set_mcp_access(
    State(state): State<McpState>,
    heimdall_http::Json(body): heimdall_http::Json<AccessIn>,
) -> Result<Json<AccessOut>, Problem> {
    let mut tx = state.db.begin().await.map_err(|e| internal(&e))?;
    if access::set_enabled(&mut tx, body.enabled).await.map_err(|e| internal(&e))? {
        let action = if body.enabled { "mcp.enable" } else { "mcp.disable" };
        audit::append(&mut tx, Entry::new("operator", action)).await.map_err(|e| internal(&e))?;
    }
    let tokens = access::clients(&mut tx).await.map_err(|e| internal(&e))?;
    tx.commit().await.map_err(|e| internal(&e))?;
    Ok(Json(AccessOut { enabled: body.enabled, tokens }))
}

async fn create_mcp_token(
    State(state): State<McpState>,
    heimdall_http::Json(body): heimdall_http::Json<TokenIn>,
) -> Result<Response, Problem> {
    let mut tx = state.db.begin().await.map_err(|e| internal(&e))?;
    let (client, token) =
        access::create(&mut tx, &body.name, body.runs).await.map_err(|error| match error {
            CreateError::Refused(why) => Problem::new(409, why),
            CreateError::Database(e) => internal(&e),
        })?;
    audit::append(&mut tx, about("mcp.client_create", &client)).await.map_err(|e| internal(&e))?;
    tx.commit().await.map_err(|e| internal(&e))?;
    let out = TokenOut { client, token: token.expose().to_owned() };
    Ok((StatusCode::CREATED, Json(out)).into_response())
}

fn about(action: &str, client: &Client) -> Entry {
    Entry::new("operator", action)
        .subject("mcp_client", &client.id)
        .detail("name", client.name.clone())
        .detail("runs", client.runs)
}

async fn revoke_mcp_token(State(state): State<McpState>, path: PathParams) -> Result<Response, Problem> {
    let id = path.get("token_id").unwrap_or_default();
    let mut tx = state.db.begin().await.map_err(|e| internal(&e))?;
    let client = access::revoke(&mut tx, id)
        .await
        .map_err(|e| internal(&e))?
        .ok_or_else(|| Problem::new(404, "there is no such token"))?;
    audit::append(&mut tx, about("mcp.client_revoke", &client)).await.map_err(|e| internal(&e))?;
    tx.commit().await.map_err(|e| internal(&e))?;
    Ok(no_content())
}
