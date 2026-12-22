//! The review of what a coding session changed (AI-016, ADR-0062, card K3; docs/07 §2): showing it,
//! running its checks, and sending it as a pull request.
//!
//! The helper takes the change out of the container, applies it to its own copy of the source and sends
//! what it showed. What is added here: a change goes out only after this process has passed it to the
//! operator and found none of Heimdall's secrets in it, and the audit log says so.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use axum::extract::State;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use heimdall_ai::guard::{self, Secrets};
use heimdall_core::timeutil::utcnow;
use heimdall_helper_protocol::change::{
    ChangeReport, CheckReport, CodeCheck, CodePullRequest, CodeReview, SentChange,
};
use heimdall_helper_protocol::{Failure, FailureCode};
use heimdall_http::Problem;
use heimdall_http::problem::no_content;
use heimdall_store::audit::Entry;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use tokio::sync::oneshot;

use crate::code::{CodeState, secrets, write};
use crate::hub::{Call, Caller, Step};
use crate::routes::problem;

/// Sessions whose last review is remembered. The operator has a handful.
const REMEMBERED: usize = 100;

/// What this process knows about changes: which were shown, and the checks. Cloning is cheap: every
/// clone is the same.
#[derive(Clone, Default)]
pub struct Changes(Arc<Mutex<Known>>);

#[derive(Default)]
struct Known {
    /// By session, the version shown last.
    shown: HashMap<String, Shown>,
    running: Option<Running>,
    last: Option<Checked>,
    checks_so_far: u64,
}

struct Shown {
    version: String,
    branch: String,
    holds_secret: bool,
}

struct Running {
    /// Tells these checks from later ones.
    number: u64,
    under: Checking,
    /// Dropping it drops the call, which removes the container.
    _stop: oneshot::Sender<()>,
}

/// Checks under way.
#[derive(Debug, Clone, Serialize)]
pub struct Checking {
    pub session: String,
    /// What runs now.
    pub progress: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub since: OffsetDateTime,
}

/// The checks that ended last.
#[derive(Debug, Clone, Serialize)]
pub struct Checked {
    pub session: String,
    /// None when they didn't come to an end.
    pub report: Option<CheckReport>,
    /// Why not, in words for the operator.
    pub message: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
}

#[derive(Serialize)]
struct ChecksOut {
    running: Option<Checking>,
    last: Option<Checked>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SessionIn {
    session: String,
}

#[derive(Serialize)]
struct ChangeOut {
    #[serde(flatten)]
    report: ChangeReport,
    /// One of Heimdall's own secrets is in it, so it can't be sent.
    holds_secret: bool,
}

pub(crate) fn changes_router<S>(state: CodeState) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/code/review", post(review_code_change))
        .route("/code/check", get(get_code_checks).post(start_code_checks).delete(stop_code_checks))
        .route("/code/pull-request", post(open_code_pull_request))
        .with_state(state)
}

/// Everything of a change that is text, for the guard.
fn holds_secret(report: &ChangeReport, secrets: &Secrets) -> bool {
    let files = report.files.iter().flat_map(|f| [Some(f.path.as_str()), f.diff.as_deref()]);
    files.flatten().any(|text| guard::check_text("code_change", text, secrets).is_err())
}

impl Changes {
    fn known(&self) -> MutexGuard<'_, Known> {
        // Nothing panics while it holds this, and the value stays whole if it did.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn show(&self, report: &ChangeReport, holds_secret: bool) {
        let mut known = self.known();
        if known.shown.len() >= REMEMBERED {
            known.shown.clear();
        }
        let (version, branch) = (report.version.clone(), report.branch.clone());
        known.shown.insert(report.session.clone(), Shown { version, branch, holds_secret });
    }

    /// The branch this version of a session goes to, when it can be sent.
    fn fit(&self, session: &str, version: &str) -> Result<String, Problem> {
        match self.known().shown.get(session).filter(|shown| shown.version == version) {
            None => Err(Problem::new(409, "look at these changes first; they may have changed since")),
            Some(shown) if shown.holds_secret => {
                let detail = "the changes contain one of Heimdall's own secrets; they were not sent";
                Err(Problem::new(422, detail))
            }
            Some(shown) => Ok(shown.branch.clone()),
        }
    }

    /// Claims the one place for checks, before the helper is asked.
    fn begin(&self, session: &str) -> Result<(u64, oneshot::Receiver<()>), Failure> {
        let mut known = self.known();
        if known.running.is_some() {
            return Err(Failure::new(FailureCode::Busy, "checks are already running"));
        }
        let (stop, stopped) = oneshot::channel();
        known.checks_so_far += 1;
        let number = known.checks_so_far;
        let under = Checking { session: session.to_owned(), progress: None, since: utcnow() };
        known.running = Some(Running { number, under, _stop: stop });
        Ok((number, stopped))
    }

    /// Follows the checks to their end, or until they are stopped.
    async fn follow(&self, number: u64, mut call: Call<CodeCheck>, mut stopped: oneshot::Receiver<()>) {
        let ended = loop {
            let step = tokio::select! {
                // The stop has already taken them off the list.
                _ = &mut stopped => return,
                step = call.next() => step,
            };
            match step {
                Ok(Step::Event(progress)) => {
                    if let Some(running) = self.known().running.as_mut().filter(|r| r.number == number) {
                        running.under.progress = Some(progress.text);
                    }
                }
                Ok(Step::Done(report)) => break Ok(report),
                Err(failure) => break Err(failure),
            }
        };
        let mut known = self.known();
        let Some(running) = known.running.take_if(|r| r.number == number) else { return };
        let (report, message) = match ended {
            Ok(report) => (Some(report), None),
            Err(failure) => (None, Some(failure.message)),
        };
        known.last = Some(Checked { session: running.under.session, report, message, at: utcnow() });
    }

    fn now(&self) -> ChecksOut {
        let known = self.known();
        ChecksOut { running: known.running.as_ref().map(|r| r.under.clone()), last: known.last.clone() }
    }
}

/// Shows what a session has committed, compared by the helper with its own copy of the source. The first
/// time copies that source, which takes a while. A request that is given up stops it.
async fn review_code_change(
    State(state): State<CodeState>,
    heimdall_http::Json(body): heimdall_http::Json<SessionIn>,
) -> Result<Json<ChangeOut>, Problem> {
    let call = state.desk.hub().call(Caller::operator(), &CodeReview { session: body.session }).await;
    let report = call.map_err(problem)?.output().await.map_err(problem)?;
    let holds_secret = holds_secret(&report, &secrets(&state, "the changes").await?);
    state.desk.changes().show(&report, holds_secret);
    Ok(Json(ChangeOut { report, holds_secret }))
}

/// The checks under way and those that ended last, from memory.
async fn get_code_checks(State(state): State<CodeState>) -> Json<ChecksOut> {
    Json(state.desk.changes().now())
}

/// Starts the checks of a session. They take from seconds to half an hour, and go on when the browser is
/// closed.
async fn start_code_checks(
    State(state): State<CodeState>,
    heimdall_http::Json(body): heimdall_http::Json<SessionIn>,
) -> Result<Json<ChecksOut>, Problem> {
    let changes = state.desk.changes().clone();
    let (number, stopped) = changes.begin(&body.session).map_err(problem)?;
    let (hub, session) = (state.desk.hub().clone(), body.session);
    let followed = changes.clone();
    // A task of its own: a request that is given up neither stops them nor leaves their place taken.
    let started = tokio::spawn(async move {
        match hub.call(Caller::operator(), &CodeCheck { session }).await {
            Ok(call) => {
                tokio::spawn(async move { followed.follow(number, call, stopped).await });
                Ok(())
            }
            Err(failure) => {
                followed.known().running.take_if(|r| r.number == number);
                Err(failure)
            }
        }
    });
    let failed = |_| Failure::new(FailureCode::Internal, "the checks didn't start");
    started.await.map_err(failed).and_then(|started| started).map_err(problem)?;
    Ok(Json(changes.now()))
}

async fn stop_code_checks(State(state): State<CodeState>) -> Result<Response, Problem> {
    match state.desk.changes().known().running.take() {
        Some(_) => Ok(no_content()),
        None => Err(Problem::new(409, "no checks are running")),
    }
}

/// Sends the version of a session's change that was shown last to a branch of its own and opens a pull
/// request. The helper decides which repository that is.
async fn open_code_pull_request(
    State(state): State<CodeState>,
    heimdall_http::Json(body): heimdall_http::Json<CodePullRequest>,
) -> Result<Json<SentChange>, Problem> {
    if let Some(problem) = body.problem() {
        return Err(Problem::new(422, problem));
    }
    let branch = state.desk.changes().fit(&body.session, &body.version)?;
    let secrets = secrets(&state, "the text").await?;
    for text in [&body.title, &body.text] {
        guard::check_text("code_pull_request", text, &secrets).map_err(|_| {
            Problem::new(
                422,
                "the title or the text contains one of Heimdall's own secrets; nothing was sent",
            )
        })?;
    }
    // On record before anything leaves, and carried through when the browser goes away meanwhile.
    let task = tokio::spawn(async move {
        let accepted = Entry::new("operator", "code.change_accepted")
            .detail("branch", branch)
            .detail("version", body.version.as_str());
        write(&state, accepted).await?;
        let call = state.desk.hub().call(Caller::operator(), &body).await.map_err(problem)?;
        let sent = call.output().await.map_err(problem)?;
        let entry = Entry::new("operator", "code.change_sent")
            .detail("branch", sent.branch.as_str())
            .detail("commit", sent.commit.as_str())
            .detail("pull_request", sent.url.clone());
        // It has left: failing now would say that it hasn't.
        if write(&state, entry).await.is_err() {
            tracing::error!(module = "helper", branch = %sent.branch, "code.change_sent_not_recorded");
        }
        Ok(sent)
    });
    task.await.unwrap_or_else(|_| Err(Problem::new(500, "Internal Server Error"))).map(Json)
}
