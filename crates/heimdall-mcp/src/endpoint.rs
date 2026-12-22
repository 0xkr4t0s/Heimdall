//! `POST /api/mcp`. In order: no web page gets in, the server must be on, the token must be one of
//! its own; only then is the body read.

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use heimdall_http::Problem;
use heimdall_http::problem::method_not_allowed;
use serde_json::{Map, Value};

use crate::McpState;
use crate::access::{self, Client};
use crate::protocol::{self, INTERNAL_ERROR, INVALID_PARAMS, Message, Rejection};
use crate::tools::{self, Called};

pub const PATH: &str = "/api/mcp";
/// The longest message, in bytes.
const MAX_BODY: usize = 256 * 1024;

/// The endpoint at its full path, outside the operator's sign-in: it has its own.
pub fn endpoint(state: McpState) -> Router {
    Router::new().route(PATH, post(receive).fallback(no_stream)).with_state(state)
}

/// A client that asks for an event stream (GET) or ends a session (DELETE) goes on without when it
/// is told 405. The API's own answer to a method a route doesn't take is 404.
async fn no_stream() -> Problem {
    method_not_allowed()
}

fn send(status: u16, body: &Value) -> Response {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let headers = [
        (header::CONTENT_TYPE, HeaderValue::from_static("application/json")),
        (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
    ];
    (status, headers, body.to_string()).into_response()
}

/// Whose request it is, or the answer to someone who doesn't get in.
async fn admit(state: &McpState, headers: &HeaderMap) -> Result<Client, Response> {
    // Browsers name the page a request comes from; the programs this is for have none. So a page
    // that finds the port (DNS rebinding included) gets nowhere, even with a token.
    if headers.contains_key(header::ORIGIN) {
        return Err(Problem::new(403, "the MCP server doesn't answer web pages").into_response());
    }
    let broken = |error: sqlx::Error| {
        tracing::error!(module = "mcp", %error, "mcp.access_unavailable");
        Problem::new(503, "Heimdall's database can't be reached").into_response()
    };
    let mut conn = state.db.acquire().await.map_err(broken)?;
    if !access::enabled(&mut conn).await.map_err(broken)? {
        let why = "the MCP server is off; the operator turns it on in Settings, under AI assistants";
        return Err(Problem::new(404, why).into_response());
    }
    let mut sent = headers.get_all(header::AUTHORIZATION).iter();
    let token = match (sent.next(), sent.next()) {
        (Some(value), None) => value.to_str().ok().and_then(bearer),
        _ => None,
    };
    let client = match token {
        Some(token) => access::authenticate(&mut conn, token).await.map_err(broken)?,
        None => None,
    };
    let Some(client) = client else {
        tracing::warn!(module = "mcp", token_sent = token.is_some(), "mcp.not_admitted");
        let mut response =
            Problem::new(401, "send an MCP token from Heimdall's Settings as a bearer token").into_response();
        response.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        return Err(response);
    };
    access::note_use(&mut conn, &client).await.map_err(broken)?;
    Ok(client)
}

fn bearer(value: &str) -> Option<&str> {
    let (scheme, token) = value.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
}

async fn receive(State(state): State<McpState>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let client = match admit(&state, &parts.headers).await {
        Ok(client) => client,
        Err(response) => return response,
    };
    let Ok(body) = to_bytes(body, MAX_BODY).await else {
        return Problem::new(413, "an MCP message has at most 256 KB").into_response();
    };
    let request = match protocol::read(&parts.headers, &body) {
        Ok(Message::Request(request)) => request,
        Ok(Message::Notification) => return (StatusCode::ACCEPTED, Body::empty()).into_response(),
        Err(rejection) => return send(rejection.status, &rejection.body()),
    };
    let result = match request.method.as_str() {
        "tools/list" => Ok(protocol::tool_list(&request, tools::listed(&client))),
        "tools/call" => call(&state, &client, &request).await,
        _ => protocol::describe(&request).unwrap_or_else(|| Err(protocol::no_such_method(&request))),
    };
    match result {
        Ok(result) => send(200, &protocol::answer(&request, result)),
        Err(rejection) => send(rejection.status, &rejection.body()),
    }
}

async fn call(
    state: &McpState,
    client: &Client,
    request: &protocol::Request,
) -> Result<Map<String, Value>, Rejection> {
    let id = Some(request.id.clone());
    let tool = request.params.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
    let args = match request.params.get("arguments") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(args)) => args.clone(),
        Some(_) => return Err(Rejection::new(200, id, INVALID_PARAMS, "arguments must be an object")),
    };
    let (state, client, named) = (state.clone(), client.clone(), tool.clone());
    // On a task of its own: a client that hangs up must not leave a job saved but never started, or
    // a call half recorded.
    let called = tokio::spawn(async move { tools::call(&state, &client, &named, &args).await }).await;
    match called {
        Ok(Called::Result(result)) => Ok(result),
        Ok(Called::NoSuchTool) => {
            let name = tools::clip(&tool, 100);
            Err(Rejection::new(200, id, INVALID_PARAMS, format!("Unknown tool: {name}")))
        }
        Ok(Called::Unrecorded) => {
            let why = "the call couldn't be recorded, so it isn't answered";
            Err(Rejection::new(200, id, INTERNAL_ERROR, why))
        }
        Err(error) => {
            tracing::error!(module = "mcp", tool, %error, "mcp.call_panicked");
            Err(Rejection::new(200, id, INTERNAL_ERROR, "Heimdall couldn't do that; its log says why"))
        }
    }
}
