//! The Heimdall API (card R21, docs/02 §5.1 layer 7): the axum application, ported from
//! `create_app` in `heimdall/api/app.py`.
//!
//! [`app`] mounts every domain crate's router on `main` and adds what the Python application added
//! around them:
//!
//! - `/api/health` ([`health`]) and sign-in (`heimdall-auth`) are public; every other router sits
//!   behind the operator check (`RequireOperator`), which runs before a route reads its parameters,
//!   so a request without a session is a 401 before it can be a 422. `heimdall-ai` and
//!   `heimdall-evidence` carry their own check; the routers of `heimdall-cases`, `heimdall-graph`,
//!   `heimdall-geoint`, `heimdall-agent`, `heimdall-jobs`, `heimdall-fusion`, `heimdall-maps`,
//!   `heimdall-timeline`, `heimdall-sanctions`, `heimdall-inbox`, `heimdall-report`,
//!   `heimdall-recipes`, `heimdall-monitors`, `heimdall-nearby`, `heimdall-explore`,
//!   `heimdall-tables`, `heimdall-ask`, `heimdall-mcp` and the browser hand-off of `heimdall-browser`
//!   are nested under `/api` inside this crate's, beside its own case summary and suggestion routes
//!   ([`case_ai`]), and so are the Settings and Code panel routes of `heimdall-helper-link`. The
//!   WebSockets of the live view (`heimdall-browser`) and of the Code
//!   panel's terminal (`heimdall-helper-link`) check the session themselves, the local helper's
//!   (`heimdall-helper-link`) checks the helper's key, and the MCP endpoint (`heimdall-mcp`) takes
//!   its own tokens and no session; all four are mounted outside it.
//! - FastAPI's own pages: the merged OpenAPI document and the Swagger pages ([`openapi`]).
//! - Routing as uvicorn and Starlette route ([`paths`]): the decoded path, no empty parameters, the
//!   `/api/...` catch-all's 404, HEAD refused, Starlette's trailing-slash redirect, and the SPA
//!   ([`spa`]) for everything else when `web_dist` holds a build.
//! - The security headers on every answer (docs/06 §5), except the server's plain 500, which
//!   Python's `ServerErrorMiddleware` sent outside the middleware that adds them.
//!
//! Wiring list (docs/02 §5.1 rule 4): a domain card adds its router to [`routes`], one line.
//!
//! Serve with [`serve`] (or [`run`], which also builds the state from the settings): the
//! application must be served with `into_make_service_with_connect_info::<SocketAddr>()`, or
//! `heimdall-auth` counts every sign-in as coming from `unknown`. The client address is the socket's
//! peer, as the Python server ran with `proxy_headers=False`: behind a reverse proxy every client is
//! the proxy (an open question for the owner, kept as Python has it).

pub mod case_ai;
pub mod chronolocation;
pub mod health;
pub mod mimetypes;
pub mod openapi;
pub mod paths;
pub mod plates;
pub mod rules;
pub mod spa;
pub mod starlette;
pub mod state;

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::middleware::{Next, from_fn, from_fn_with_state};
use axum::response::Response;
use heimdall_auth::{AuthState, CurrentOperator};
use heimdall_collector::CollectorState;
use heimdall_core::config::Settings;
use heimdall_evidence::{EvidenceState, UploadLimits};
use heimdall_fusion::FusionState;
use heimdall_http::require_operator;
use heimdall_http::security::security_headers;
use heimdall_jobs::JobsState;
use heimdall_jobs::plan_queue::RedisPlanDesk;
use heimdall_maps::MapsState;
use heimdall_mcp::McpState;
use heimdall_monitors::routes::MonitorsState;
use heimdall_nearby::NearbyState;
use heimdall_recipes::RecipesState;
use tower_http::catch_panic::CatchPanicLayer;

pub use spa::Spa;
pub use state::{AppState, StartError};

/// Every router, merged, without fallbacks: the public ones at their full paths, the rest under
/// `/api` behind the operator check. One line per domain crate (the wiring list).
pub fn routes(state: AppState) -> Router {
    let guard = from_fn_with_state(state.sessions.clone(), require_operator::<CurrentOperator>);
    let registry = state.registry.clone();
    let live_view = heimdall_browser::routes::LiveViewState {
        db: state.db.clone(),
        redis: state.redis.clone(),
        sessions: state.sessions.clone(),
    };
    let code = heimdall_helper_link::CodeState {
        desk: state.code.clone(),
        db: state.db.clone(),
        settings: state.settings.clone(),
        sessions: state.sessions.clone(),
        sign_in_age: heimdall_helper_link::code::SIGN_IN_AGE,
    };
    let jobs = JobsState {
        db: state.db.clone(),
        redis: state.redis.clone(),
        pubsub: state.pubsub.clone(),
        enqueuer: state.enqueuer.clone(),
        registry: state.registry.clone(),
        settings: state.settings.clone(),
        store: state.store.clone(),
        agent: state.agent.clone(),
    };
    let mcp = McpState::new(&jobs);
    let behind_sign_in: Router = Router::new()
        .merge(heimdall_cases::router::<AppState>())
        .merge(heimdall_graph::routes::router::<AppState>())
        .merge(heimdall_graph::routes::stream_router::<AppState>())
        .merge(heimdall_geoint::router::<AppState>())
        .merge(heimdall_agent::router::<AppState>())
        .merge(chronolocation::router().with_state::<AppState>(state.clone()))
        .merge(plates::router().with_state::<AppState>(state.clone()))
        .merge(heimdall_recipes::router::<AppState>(RecipesState::new(&jobs)))
        .merge(heimdall_jobs::router::<AppState>(jobs))
        .merge(heimdall_fusion::router::<AppState>(FusionState {
            db: state.db.clone(),
            store: state.store.clone(),
            weights: state.settings.fusion.clone(),
            kinds: Arc::new(move |name: &str| {
                registry.get(name).map(|r| r.adapter.meta().kind.as_str().to_owned())
            }),
        }))
        .merge(heimdall_maps::router::<AppState>(MapsState {
            settings: state.settings.clone(),
            tiles: state.tiles.clone(),
        }))
        .merge(heimdall_browser::routes::handoff_router::<AppState>(live_view.clone()))
        .merge(heimdall_timeline::router::<AppState>())
        .merge(heimdall_sanctions::router::<AppState>())
        .merge(heimdall_sanctions::reference::router::<AppState>(
            heimdall_sanctions::reference::ReferenceState {
                db: state.db.clone(),
                store: state.store.clone(),
            },
        ))
        .merge(heimdall_collector::router::<AppState>(CollectorState {
            db: state.db.clone(),
            redis: state.redis.clone(),
            settings: state.settings.clone(),
        }))
        .merge(heimdall_report::router::<AppState>(heimdall_report::ReportState {
            db: state.db.clone(),
            redis: state.redis.clone(),
            store: state.store.clone(),
            settings: state.settings.clone(),
            enqueuer: state.enqueuer.clone(),
        }))
        .merge(heimdall_inbox::router::<AppState>())
        .merge(heimdall_explore::router::<AppState>())
        .merge(heimdall_tables::router::<AppState>())
        .merge(heimdall_ask::router::<AppState>())
        .merge(heimdall_helper_link::router::<AppState>(heimdall_helper_link::HelperState {
            hub: state.helper.clone(),
            redis: state.redis.clone(),
            settings: state.settings.auth.clone(),
        }))
        .merge(heimdall_helper_link::code_router::<AppState>(code.clone()))
        .merge(heimdall_helper_link::plans_router::<AppState>(state.sign_in.clone()))
        .merge(heimdall_monitors::router::<AppState>(MonitorsState {
            db: state.db.clone(),
            redis: state.redis.clone(),
            registry: state.registry.clone(),
            enqueuer: state.enqueuer.clone(),
            check_recipe: rules::check_recipe,
        }))
        .merge(heimdall_nearby::router::<AppState>(NearbyState {
            db: state.db.clone(),
            redis: state.redis.clone(),
            registry: state.registry.clone(),
            enqueuer: state.enqueuer.clone(),
        }))
        .merge(heimdall_mcp::router::<AppState>(mcp.clone()))
        .merge(case_ai::router())
        .route_layer(guard)
        .with_state(state.clone());

    Router::new()
        .merge(health::router(state.clone()))
        .merge(openapi::router())
        .merge(heimdall_auth::router(AuthState {
            db: state.db.clone(),
            redis: state.redis.clone(),
            settings: state.settings.auth.clone(),
            sessions: state.sessions.clone(),
        }))
        .merge(heimdall_evidence::router(EvidenceState {
            db: state.db.clone(),
            store: state.store.clone(),
            limits: UploadLimits::from_settings(&state.settings),
            sessions: state.sessions.clone(),
            on_damage: |conn, outcome| {
                Box::pin(heimdall_monitors::integrity::raise_for_blobs(conn, std::slice::from_ref(outcome)))
            },
        }))
        .merge(heimdall_ai::routes::router(heimdall_ai::routes::AiState {
            db: state.db.clone(),
            settings: state.settings.clone(),
            sessions: state.sessions.clone(),
            desk: Arc::new(RedisPlanDesk::new(state.redis.clone())),
            helper: Arc::new(state.helper.clone()),
        }))
        .merge(heimdall_browser::routes::live_view_router(live_view))
        .merge(heimdall_helper_link::link_router(state.helper.clone()))
        .merge(heimdall_helper_link::terminal_router(code))
        .merge(heimdall_mcp::endpoint(mcp))
        .nest("/api", behind_sign_in)
}

/// The whole application for `state`: [`routes`], the fallbacks, the SPA when `web_dist` holds a
/// build, and the layers around them.
pub fn app(state: AppState) -> Router {
    let spa = state.settings.web_dist.as_deref().and_then(Spa::mount).map(Arc::new);
    let mounted = spa.is_some();
    let inner = routes(state)
        .fallback(move |method: Method, uri: Uri, headers: HeaderMap| {
            let spa = spa.clone();
            async move { spa::last_resort(spa.as_deref(), method, uri, headers).await }
        })
        .method_not_allowed_fallback(paths::wrong_method);
    wrap(inner, mounted)
}

/// The layers around the routed application, outermost first: a panic is the plain 500; the
/// security headers; HEAD; the path made canonical before routing.
pub fn wrap(inner: Router, spa_mounted: bool) -> Router {
    Router::new()
        .fallback_service(inner)
        .layer(from_fn(move |req: Request, next: Next| paths::normalize(spa_mounted, req, next)))
        .layer(from_fn(headers))
        .layer(CatchPanicLayer::custom(|_| plain_500()))
}

/// The security headers, on every answer but the server's plain 500; and no `Allow` header, which
/// axum adds to a method fallback's answer and the Python handlers never sent.
async fn headers(req: Request, next: Next) -> Response {
    let mut response = security_headers(req, next).await;
    let plain_500 = response.status() == StatusCode::INTERNAL_SERVER_ERROR
        && response
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|v| v.as_bytes().starts_with(b"text/plain"));
    let headers = response.headers_mut();
    headers.remove(header::ALLOW);
    if plain_500 {
        for name in [
            header::CONTENT_SECURITY_POLICY,
            header::X_CONTENT_TYPE_OPTIONS,
            header::REFERRER_POLICY,
            header::X_FRAME_OPTIONS,
        ] {
            headers.remove(name);
        }
    }
    response
}

/// Starlette's `ServerErrorMiddleware` answer.
fn plain_500() -> Response {
    let mut response = Response::new(Body::from("Internal Server Error"));
    *response.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, header::HeaderValue::from_static("text/plain; charset=utf-8"));
    response
}

/// Serves `app` on `listener` until `shutdown` completes, with each connection's peer address
/// available to the routes (the sign-in counter reads it).
pub async fn serve<F>(listener: tokio::net::TcpListener, app: Router, shutdown: F) -> io::Result<()>
where
    F: Future<Output = ()> + Send + 'static,
{
    axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(shutdown)
        .await
}

/// Why [`run`] stopped.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error(transparent)]
    Start(#[from] StartError),
    #[error("serving failed: {0}")]
    Serve(#[from] io::Error),
}

/// `heimdall api`: logging as configured (unless the caller set it up), the state from `settings`
/// and the process environment, then [`serve`]. The pool is closed on the way out, as the Python
/// lifespan disposed of it.
pub async fn run<F>(
    settings: Settings,
    listener: tokio::net::TcpListener,
    shutdown: F,
) -> Result<(), RunError>
where
    F: Future<Output = ()> + Send + 'static,
{
    // Already set up by the caller is fine.
    let _ = heimdall_core::logging::init(&settings.log_level, settings.log_json);
    let environ: Vec<(String, String)> = std::env::vars().collect();
    let state = AppState::connect(settings, &environ)?;
    let db = state.db.clone();
    // What the workers ask of the local helper, whose connection ends here.
    let relay = tokio::spawn(heimdall_jobs::helper_queue::serve(
        state.pubsub.clone(),
        state.settings.secrets_key.clone(),
        Arc::new(state.helper.clone()),
    ));
    let served = serve(listener, app(state), shutdown).await;
    relay.abort();
    db.close().await;
    Ok(served?)
}
