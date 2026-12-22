//! The routes of the Code panel (AI-016, docs/07 §2) and the WebSocket of its terminal.
//!
//! `heimdall-api` mounts [`code_router`] under `/api` behind its operator sign-in layer, and
//! [`terminal_router`] at its full path outside it. The WebSocket makes the checks of the live view
//! (ADR-0013): the session cookie, a page of this host in `Origin`, and a one-time token that a signed-in
//! request with the CSRF header got. It asks for the sign-in again while something is typed, since a
//! terminal can stay open for hours.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::StreamExt;
use heimdall_ai::guard::{self, Secrets};
use heimdall_ai::keys;
use heimdall_ai::plans::stored_secrets;
use heimdall_auth::CurrentOperator;
use heimdall_core::config::Settings;
use heimdall_core::vault::ANTHROPIC_API_KEY;
use heimdall_helper_protocol::Action;
use heimdall_helper_protocol::coding::{CodeCleanUp, CodeSession, CodeStorage, Size, StorageReport};
use heimdall_http::problem::no_content;
use heimdall_http::security::same_origin;
use heimdall_http::{Problem, QueryParams, Sessions};
use heimdall_store::Database;
use heimdall_store::audit::{self, Entry};
use serde::{Deserialize, Serialize};
use tokio::time::timeout;

use crate::changes::changes_router;
use crate::desk::{CodeDesk, End, TOKEN_LIFETIME, Under, View};
use crate::hub::Caller;
use crate::routes::{internal, problem};
use crate::store;

/// The terminal's WebSocket. It isn't in the OpenAPI document, so the API lists it separately.
pub const TERMINAL_PATH: &str = "/api/code/terminal";

/// How long a prompt can be, in characters.
const PROMPT_MAX: usize = 20_000;
/// The panel sends a long paste in parts smaller than this.
const TYPED_MAX: usize = 256 * 1024;
/// How old the last look at the operator's sign-in may be when something is typed.
pub const SIGN_IN_AGE: Duration = Duration::from_secs(60);
/// For the browser to take one piece of output, before it counts as gone.
const SEND_TIME: Duration = Duration::from_secs(30);

/// What the routes need.
#[derive(Clone)]
pub struct CodeState {
    pub desk: CodeDesk,
    pub db: Database,
    pub settings: Arc<Settings>,
    /// For the WebSocket, which checks the session cookie itself.
    pub sessions: Sessions<CurrentOperator>,
    /// [`SIGN_IN_AGE`], or less in a test.
    pub sign_in_age: Duration,
}

/// To be mounted under `/api` behind the sign-in layer.
pub fn code_router<S>(state: CodeState) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/code", get(get_code))
        .route("/code/session", post(start_code_session).delete(stop_code_session))
        .route("/code/terminal", post(open_code_terminal))
        .route("/code/prompt", post(insert_code_prompt))
        .route("/code/storage", post(check_code_storage))
        .route("/code/clean-up", post(clean_up_code))
        .with_state(state.clone())
        .merge(changes_router(state))
}

/// The terminal's WebSocket at its full path, outside the sign-in layer.
pub fn terminal_router<S>(state: CodeState) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new().route(TERMINAL_PATH, get(terminal)).with_state(state)
}

/// Whether a session can be started.
#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum HelperReady {
    NotPaired,
    NotConnected,
    /// The connected helper is from before the coding container.
    Outdated,
    Ready,
}

#[derive(Serialize)]
struct CodeOut {
    helper: HelperReady,
    session: Option<Under>,
    last_end: Option<End>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SessionIn {
    #[serde(default)]
    session: Option<String>,
    cols: u16,
    rows: u16,
}

#[derive(Serialize)]
struct TerminalOut {
    /// Relative WebSocket URL, valid once, for `expires_in_s`.
    ws_path: String,
    expires_in_s: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PromptIn {
    text: String,
}

async fn state_of(state: &CodeState) -> Result<CodeOut, Problem> {
    let helper = match state.desk.hub().connected() {
        Some(info) if info.actions.iter().any(|a| a == CodeSession::NAME) => HelperReady::Ready,
        Some(_) => HelperReady::Outdated,
        None => {
            let paired = async { store::current(&mut *state.db.acquire().await?).await };
            match paired.await.map_err(|e| internal(&e))? {
                Some(_) => HelperReady::NotConnected,
                None => HelperReady::NotPaired,
            }
        }
    };
    let (session, last_end) = state.desk.now();
    Ok(CodeOut { helper, session, last_end })
}

/// The session under way, from memory: the helper isn't asked, so the panel can ask often.
async fn get_code(State(state): State<CodeState>) -> Result<Json<CodeOut>, Problem> {
    state_of(&state).await.map(Json)
}

/// Starts a session, a new one or a kept one. The first time builds the image, which takes minutes; what
/// happens meanwhile is in [`get_code`].
async fn start_code_session(
    State(state): State<CodeState>,
    heimdall_http::Json(body): heimdall_http::Json<SessionIn>,
) -> Result<Json<CodeOut>, Problem> {
    let size = Size { cols: body.cols, rows: body.rows };
    state.desk.start(body.session, size).await.map_err(problem)?;
    state_of(&state).await.map(Json)
}

async fn stop_code_session(State(state): State<CodeState>) -> Result<Response, Problem> {
    state.desk.stop().map(|()| no_content()).map_err(problem)
}

/// A one-time link to the terminal of the session under way.
async fn open_code_terminal(State(state): State<CodeState>) -> Result<Json<TerminalOut>, Problem> {
    let token = state.desk.issue_token().map_err(problem)?;
    write(&state, Entry::new("operator", "code.terminal_opened")).await?;
    Ok(Json(TerminalOut {
        ws_path: format!("{TERMINAL_PATH}?token={token}"),
        expires_in_s: TOKEN_LIFETIME.as_secs(),
    }))
}

/// Puts a prompt the operator has read into the terminal. They send it there themselves.
async fn insert_code_prompt(
    State(state): State<CodeState>,
    heimdall_http::Json(body): heimdall_http::Json<PromptIn>,
) -> Result<Response, Problem> {
    let characters = body.text.chars().count();
    if body.text.trim().is_empty() || characters > PROMPT_MAX {
        return Err(Problem::new(422, format!("the prompt must have 1 to {PROMPT_MAX} characters")));
    }
    guard::check_text("code_prompt", &body.text, &secrets(&state, "the prompt").await?).map_err(|_| {
        Problem::new(422, "the prompt contains one of Heimdall's own secrets; it was not sent")
    })?;
    state.desk.insert(&body.text).map_err(problem)?;
    // Its length, never the text.
    write(&state, Entry::new("operator", "code.prompt_inserted").detail("characters", characters)).await?;
    Ok(no_content())
}

/// Every secret Heimdall knows, with the key and the coding plans' credentials stored in Settings. A key that
/// can't be read is a refusal, because it couldn't be looked for in `what`.
pub(crate) async fn secrets(state: &CodeState, what: &str) -> Result<Secrets, Problem> {
    let unreadable = |e: &dyn std::fmt::Display| {
        tracing::warn!(module = "helper", error = %e, "code.secrets_unreadable");
        let detail = format!("Heimdall can't read all of its own secrets, so it can't check {what} for them");
        Problem::new(409, detail)
    };
    let mut secrets = guard::secret_values(&state.settings, std::env::vars()).map_err(|e| unreadable(&e))?;
    let mut conn = state.db.acquire().await.map_err(|e| internal(&e))?;
    let stored = keys::get(&mut conn, state.settings.secrets_key.as_ref(), ANTHROPIC_API_KEY).await;
    match stored {
        Ok(key) => secrets.extend(key.filter(|k| !k.is_empty()).map(|k| k.expose().to_owned())),
        Err(keys::KeyError::Vault(e)) => return Err(unreadable(&e)),
        Err(keys::KeyError::Database(e)) => return Err(internal(&e)),
    }
    let plans = stored_secrets(&mut conn, state.settings.secrets_key.as_ref()).await;
    secrets.extend(plans.map_err(|e| internal(&e))?);
    Ok(secrets)
}

/// What the coding sessions have on disk, asked of the helper.
async fn check_code_storage(State(state): State<CodeState>) -> Result<Json<StorageReport>, Problem> {
    let call = state.desk.hub().call(Caller::operator(), &CodeStorage {}).await.map_err(problem)?;
    call.output().await.map(Json).map_err(problem)
}

/// Deletes one of the things [`check_code_storage`] lists. The panel asks the operator first.
async fn clean_up_code(
    State(state): State<CodeState>,
    heimdall_http::Json(body): heimdall_http::Json<CodeCleanUp>,
) -> Result<Response, Problem> {
    let call = state.desk.hub().call(Caller::operator(), &body).await.map_err(problem)?;
    call.output().await.map(|_| no_content()).map_err(problem)
}

pub(crate) async fn write(state: &CodeState, entry: Entry) -> Result<(), Problem> {
    let mut tx = state.db.begin().await.map_err(|e| internal(&e))?;
    audit::append(&mut tx, entry).await.map_err(|e| internal(&e))?;
    tx.commit().await.map_err(|e| internal(&e))
}

// --- the terminal -----------------------------------------------------------------------------------

async fn terminal(
    State(state): State<CodeState>,
    query: QueryParams,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    let refused = || StatusCode::FORBIDDEN.into_response();
    if !same_origin(&headers) {
        return refused();
    }
    // A WebSocket opens with a GET, so no CSRF header is asked for; the session must be live.
    if state.sessions.authenticate(&Method::GET, &headers).await.is_err() {
        return refused();
    }
    if !state.desk.redeem_token(query.get("token").unwrap_or_default()) {
        return refused();
    }
    let Some(view) = state.desk.view() else { return refused() };
    upgrade
        .max_message_size(TYPED_MAX)
        .max_frame_size(TYPED_MAX)
        .on_upgrade(move |ws| relay(ws, state, headers, view))
}

/// The past in one binary message, `{"type":"live"}`, then each piece of output as it comes; the other
/// way what is typed as binary and the size as JSON text. Until the session ends or the browser goes.
async fn relay(mut ws: WebSocket, state: CodeState, headers: HeaderMap, mut view: View) {
    let past = Message::Binary(std::mem::take(&mut view.past).into());
    if ws.send(past).await.is_err() || ws.send(Message::Text(r#"{"type":"live"}"#.into())).await.is_err() {
        return;
    }
    let mut signed_in = Instant::now();
    loop {
        tokio::select! {
            shown = view.live.recv() => {
                let Some(shown) = shown else { break };
                match timeout(SEND_TIME, ws.send(Message::Binary(shown.into()))).await {
                    Ok(Ok(())) => {}
                    _ => return,
                }
            }
            message = ws.next() => match message {
                Some(Ok(Message::Binary(typed))) => {
                    if signed_in.elapsed() >= state.sign_in_age {
                        if state.sessions.authenticate(&Method::GET, &headers).await.is_err() {
                            break;
                        }
                        signed_in = Instant::now();
                    }
                    state.desk.typed(&view, typed.to_vec());
                }
                Some(Ok(Message::Text(text))) => {
                    if let Ok(size) = serde_json::from_str::<Size>(&text) {
                        state.desk.resized(&view, size);
                    }
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Close(_)) | Err(_)) | None => return,
            },
        }
    }
    let _ = ws.send(Message::Close(None)).await;
}
