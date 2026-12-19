//! The live-view routes for browser challenge hand-off (UI-003, ADR-0013), ported from
//! `api/routes/liveview.py`.
//!
//! `POST /api/runs/{run_id}/handoff` issues a one-time token for a run that is waiting for the
//! operator. The UI then opens `WS /api/runs/{run_id}/live-view?token=...`, which the API relays to
//! the browser worker's VNC server on the internal network. The WebSocket needs the session cookie,
//! a same-origin `Origin` header and the unused token; nothing is published on the host for it.
//!
//! `heimdall-api` mounts [`handoff_router`] under `/api` behind its operator sign-in layer (the POST
//! needs the session and the CSRF header, as every route that changes something), and
//! [`live_view_router`] at its full path outside it: the WebSocket checks the session itself, as
//! the reference's handler does. A refused WebSocket is closed before it is accepted, which the
//! browser sees as HTTP 403 whatever the reference's close code (4401, 4403, 4410) was.

use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use heimdall_auth::CurrentOperator;
use heimdall_http::{PathParams, Problem, QueryParams, Sessions};
use heimdall_store::Database;
use heimdall_store::audit::{self, Entry};
use redis::aio::ConnectionManager;
use serde::Serialize;
use serde_json::{Map, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::liveview::{self, LiveViewAddress, TOKEN_TTL_S};

const CHUNK: usize = 64 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// What the routes need.
#[derive(Clone)]
pub struct LiveViewState {
    /// The runtime role's pool.
    pub db: Database,
    pub redis: ConnectionManager,
    /// For the WebSocket, which checks the session cookie itself.
    pub sessions: Sessions<CurrentOperator>,
}

/// `POST /runs/{run_id}/handoff`, to be mounted under `/api` behind the sign-in layer.
pub fn handoff_router<S>(state: LiveViewState) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new().route("/runs/{run_id}/handoff", post(start_handoff)).with_state(state)
}

/// The live view's WebSocket path. It is not in the OpenAPI document (FastAPI leaves WebSocket
/// routes out), so the API's Starlette-style router lists it separately.
pub const LIVE_VIEW_PATH: &str = "/api/runs/{run_id}/live-view";

/// `GET /api/runs/{run_id}/live-view` (the WebSocket), at its full path, outside the sign-in layer.
pub fn live_view_router<S>(state: LiveViewState) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new().route(LIVE_VIEW_PATH, get(live_view)).with_state(state)
}

/// These routes' part of the API's OpenAPI document (the hand-off; the WebSocket isn't in it), as
/// the frozen `frontend/src/api/openapi.json` has it.
pub fn openapi() -> Value {
    serde_json::from_str(include_str!("../data/openapi.json")).unwrap_or(Value::Null)
}

/// `HandoffOut`, its fields in the model's order.
#[derive(Debug, Serialize)]
struct HandoffOut {
    run_id: String,
    /// Relative WebSocket URL, valid once, for `expires_in_s`.
    ws_path: String,
    expires_in_s: u64,
    /// `<source_key>/<n>`.
    profile: String,
}

fn internal_error(what: &str, err: &dyn std::fmt::Display) -> Response {
    tracing::error!(module = "api.liveview", error = %err, "{what}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        "Internal Server Error",
    )
        .into_response()
}

/// A one-time live-view link for a run waiting for you after a browser challenge (UI-003).
async fn start_handoff(
    State(state): State<LiveViewState>,
    operator: Option<Extension<CurrentOperator>>,
    path: PathParams,
) -> Response {
    let run_id = path.get("run_id").unwrap_or_default().to_owned();
    let address = match handoff(&state, &run_id).await {
        Ok(Ok(address)) => address,
        Ok(Err(problem)) => return problem.into_response(),
        Err(response) => return response,
    };
    let token = match liveview::issue_token(&state.redis, &run_id).await {
        Ok(t) => t,
        Err(e) => return internal_error("liveview.token_failed", &e),
    };
    let username = operator.map(|Extension(op)| op.username).unwrap_or_default();
    tracing::info!(module = "api.liveview", run_id = %run_id, operator = %username, "liveview.token_issued");
    let out = HandoffOut {
        ws_path: format!("/api/runs/{run_id}/live-view?token={token}"),
        run_id,
        expires_in_s: TOKEN_TTL_S,
        profile: address.profile,
    };
    match serde_json::to_string(&out) {
        Ok(body) => {
            let mut response = Response::new(Body::from(body));
            response
                .headers_mut()
                .insert(header::CONTENT_TYPE, header::HeaderValue::from_static("application/json"));
            response
        }
        Err(e) => internal_error("liveview.encode_failed", &e),
    }
}

/// The checks and the audit entry, in one transaction (`state.db.session()` with `s.begin()`).
async fn handoff(state: &LiveViewState, run_id: &str) -> Result<Result<LiveViewAddress, Problem>, Response> {
    let fail = |e: &dyn std::fmt::Display| internal_error("liveview.handoff_failed", e);
    let mut tx = state.db.begin().await.map_err(|e| fail(&e))?;
    let run = sqlx::query!("SELECT status, job_id FROM jobs.adapter_run WHERE id = $1", run_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| fail(&e))?;
    let Some(run) = run else {
        return Ok(Err(Problem::new(404, "run not found")));
    };
    if run.status != "needs_human" {
        return Ok(Err(Problem::new(409, format!("run is {}, not waiting for you", run.status))));
    }
    let Some(address) = liveview::lookup(&state.redis, run_id).await.map_err(|e| fail(&e))? else {
        return Ok(Err(Problem::new(409, "this run's browser isn't available for a live view")));
    };
    let case_id = sqlx::query_scalar!("SELECT case_id FROM jobs.job WHERE id = $1", run.job_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| fail(&e))?;
    let mut details = Map::new();
    details.insert("profile".to_owned(), Value::String(address.profile.clone()));
    audit::append(
        &mut tx,
        Entry::new("operator", "run.handoff").case(&case_id).subject("run", run_id).details(details),
    )
    .await
    .map_err(|e| fail(&e))?;
    tx.commit().await.map_err(|e| fail(&e))?;
    Ok(Ok(address))
}

/// Browsers always send `Origin` on WebSocket requests; it must name this host (CSWSH defence).
/// `urlsplit(origin).netloc == host`.
fn same_origin(headers: &HeaderMap) -> bool {
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()).unwrap_or_default();
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or_default();
    if origin.is_empty() || host.is_empty() {
        return false;
    }
    netloc(origin) == host
}

/// The netloc `urlsplit` reads: after `scheme://`, up to the first `/`, `?` or `#`.
fn netloc(url: &str) -> &str {
    let scheme_end = url.find(':').filter(|&i| {
        let scheme = &url[..i];
        !scheme.is_empty()
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    });
    let rest = scheme_end.map_or(url, |i| &url[i + 1..]);
    let Some(after) = rest.strip_prefix("//") else { return "" };
    let end = after.find(['/', '?', '#']).unwrap_or(after.len());
    &after[..end]
}

/// What the reference's `ws.close(code)` before `accept()` becomes on the wire.
fn refused() -> Response {
    StatusCode::FORBIDDEN.into_response()
}

async fn live_view(
    State(state): State<LiveViewState>,
    path: PathParams,
    query: QueryParams,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    let run_id = path.get("run_id").unwrap_or_default().to_owned();
    if !same_origin(&headers) {
        return refused();
    }
    // A WebSocket opens with a GET, so no CSRF header is asked for; the session must be live.
    let Ok(operator) = state.sessions.authenticate(&Method::GET, &headers).await else {
        return refused();
    };
    let token = query.get("token").unwrap_or_default();
    match liveview::redeem_token(&state.redis, token).await {
        Ok(Some(for_run)) if for_run == run_id => {}
        _ => return refused(),
    }
    let Ok(Some(address)) = liveview::lookup(&state.redis, &run_id).await else {
        return refused();
    };
    let vnc = match tokio::time::timeout(
        CONNECT_TIMEOUT,
        TcpStream::connect((address.host.as_str(), address.port)),
    )
    .await
    {
        Ok(Ok(stream)) => stream,
        _ => {
            tracing::warn!(module = "api.liveview", run_id = %run_id, profile = %address.profile, "liveview.unreachable");
            return refused();
        }
    };
    // noVNC asks for the "binary" subprotocol; answer with it so the browser accepts the socket.
    let upgrade = upgrade.protocols(["binary"]);
    upgrade.on_upgrade(move |ws| async move {
        tracing::info!(
            module = "api.liveview",
            run_id = %run_id,
            operator = %operator.username,
            profile = %address.profile,
            "liveview.connected"
        );
        relay(ws, vnc).await;
        tracing::info!(module = "api.liveview", run_id = %run_id, "liveview.closed");
    })
}

/// Bytes both ways until either side closes.
async fn relay(ws: WebSocket, vnc: TcpStream) {
    use futures::{SinkExt, StreamExt};
    let (mut ws_tx, mut ws_rx) = ws.split();
    let (mut vnc_rx, mut vnc_tx) = vnc.into_split();
    let browser_to_vnc = async {
        while let Some(Ok(message)) = ws_rx.next().await {
            let data = match message {
                Message::Binary(b) => b.to_vec(),
                Message::Text(t) => t.as_bytes().to_vec(),
                Message::Close(_) => break,
                Message::Ping(_) | Message::Pong(_) => continue,
            };
            if vnc_tx.write_all(&data).await.is_err() {
                break;
            }
        }
    };
    let vnc_to_browser = async {
        let mut buf = vec![0u8; CHUNK];
        loop {
            match vnc_rx.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if ws_tx.send(Message::Binary(buf[..n].to_vec().into())).await.is_err() {
                        break;
                    }
                }
            }
        }
        let _ = ws_tx.close().await;
    };
    tokio::select! {
        () = browser_to_vnc => {}
        () = vnc_to_browser => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn netloc_is_read_as_urlsplit_reads_it() {
        assert_eq!(netloc("http://127.0.0.1:8080"), "127.0.0.1:8080");
        assert_eq!(netloc("https://h.example/path?q#f"), "h.example");
        assert_eq!(netloc("http://user@h:1"), "user@h:1");
        assert_eq!(netloc("null"), "");
        assert_eq!(netloc("//h:1/x"), "h:1");
        assert_eq!(netloc("http:/h"), "");
    }

    #[test]
    fn same_origin_needs_both_headers_naming_one_host() {
        let mut h = HeaderMap::new();
        assert!(!same_origin(&h));
        h.insert(header::HOST, "127.0.0.1:8080".parse().unwrap());
        assert!(!same_origin(&h));
        h.insert(header::ORIGIN, "http://127.0.0.1:8080".parse().unwrap());
        assert!(same_origin(&h));
        h.insert(header::ORIGIN, "http://evil.example".parse().unwrap());
        assert!(!same_origin(&h));
    }
}
