//! Signing in to the subscriptions that run on the operator's computer (AI-014, card S2): Claude Code,
//! GitHub Copilot and Grok. The provider's own program does it, in its container; this passes on the
//! address to open and the code to bring back.
//!
//! One sign-in runs at a time. It belongs to the process and not to the request that started it, as a
//! coding session does ([`crate::desk`]), because the first one builds an image. Neither the address nor
//! a code is logged or written down.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use axum::extract::{Path, State};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use heimdall_ai::plans::{self, Plan, PlanId, Reach, Standing};
use heimdall_helper_protocol::ask::{AskSignIn, AskSignOut, Provider, SignInCode, SignInEvent, SignedIn};
use heimdall_helper_protocol::{Action, Failure, FailureCode};
use heimdall_http::Problem;
use heimdall_http::problem::no_content;
use heimdall_store::audit::{self, Entry};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::hub::{Call, Caller, Hub, Step};
use crate::routes::{HelperReady, internal, problem, ready_for};

/// A code from a provider's page is far shorter.
const CODE_MAX: usize = 4096;

/// The sign-in under way and how the last one ended. Cloning is cheap: every clone is the same desk.
#[derive(Clone)]
pub struct SignInDesk(Arc<Inner>);

struct Inner {
    hub: Hub,
    state: Mutex<Desk>,
}

#[derive(Default)]
struct Desk {
    number: u64,
    running: Option<Running>,
    last_end: Option<End>,
}

struct Running {
    plan: PlanId,
    progress: Option<String>,
    open: Option<Open>,
    /// Closed when the operator gives up.
    codes: mpsc::UnboundedSender<SignInCode>,
}

/// What the operator does next.
#[derive(Debug, Clone, Serialize)]
struct Open {
    url: String,
    /// To type in there.
    code: Option<String>,
    /// The page gives them one to bring back.
    wants_code: bool,
}

#[derive(Debug, Clone, Serialize)]
struct End {
    plan: PlanId,
    signed_in: bool,
    /// Why not, in words for the operator.
    message: Option<String>,
}

#[derive(Serialize)]
struct SignInOut {
    helper: HelperReady,
    running: Option<RunningOut>,
    last_end: Option<End>,
}

#[derive(Serialize)]
struct RunningOut {
    plan: PlanId,
    progress: Option<String>,
    open: Option<Open>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SignInIn {
    #[serde(default)]
    accept_risk: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CodeIn {
    code: String,
}

#[derive(Serialize)]
struct SignOutOut {
    /// Whether the helper deleted it. Without a helper it is only forgotten here.
    deleted: bool,
}

/// To be mounted under `/api` behind the sign-in layer.
pub fn plans_router<S>(desk: SignInDesk) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/helper/sign-in", get(get_plan_sign_in).delete(stop_plan_sign_in))
        .route("/helper/sign-in/code", post(send_plan_sign_in_code))
        .route("/helper/plans/{plan}/sign-in", post(start_plan_sign_in))
        .route("/helper/plans/{plan}/sign-out", post(sign_out_of_plan))
        .with_state(desk)
}

fn helper_plan(name: &str) -> Result<(&'static Plan, Provider), Problem> {
    let plan = PlanId::parse(name).map(PlanId::plan);
    match plan.map(|plan| (plan, plan.reach)) {
        Some((plan, Reach::Helper(provider))) => Ok((plan, provider)),
        _ => Err(Problem::new(404, "no such subscription on the local helper")),
    }
}

impl SignInDesk {
    pub fn new(hub: Hub) -> Self {
        Self(Arc::new(Inner { hub, state: Mutex::default() }))
    }

    fn state(&self) -> MutexGuard<'_, Desk> {
        // Nothing panics while it holds this, and the value stays whole if it did.
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts a sign-in, which goes on in a task of its own.
    async fn start(&self, plan: &'static Plan, provider: Provider, accepted: bool) -> Result<(), Failure> {
        let (codes, taken) = mpsc::unbounded_channel();
        let number = {
            let mut desk = self.state();
            if desk.running.is_some() {
                return Err(Failure::new(FailureCode::Busy, "a sign-in is already under way"));
            }
            desk.number += 1;
            desk.last_end = None;
            desk.running = Some(Running { plan: plan.id, progress: None, open: None, codes });
            desk.number
        };
        let desk = self.clone();
        let (began, asked) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            match desk.0.hub.call(Caller::operator(), &AskSignIn { provider }).await {
                Ok(call) => {
                    let _ = began.send(Ok(()));
                    let mut ended = desk.follow(number, call, taken).await;
                    if let Some(Ok(_)) = ended
                        && let Err(e) = desk.signed_in(plan, accepted).await
                    {
                        internal(&e);
                        let failure = Failure::new(FailureCode::Internal, "the sign-in can't be noted down");
                        ended = Some(Err(failure));
                    }
                    desk.ended(number, plan.id, ended);
                }
                Err(failure) => {
                    desk.ended(number, plan.id, None);
                    let _ = began.send(Err(failure));
                }
            }
        });
        asked.await.unwrap_or_else(|_| Err(Failure::new(FailureCode::Internal, "the sign-in didn't start")))
    }

    /// `None` when the operator gave up.
    async fn follow(
        &self,
        number: u64,
        mut call: Call<AskSignIn>,
        mut codes: mpsc::UnboundedReceiver<SignInCode>,
    ) -> Option<Result<SignedIn, Failure>> {
        loop {
            tokio::select! {
                step = call.next() => match step {
                    Ok(Step::Event(event)) => self.happened(number, event),
                    Ok(Step::Done(done)) => return Some(Ok(done)),
                    Err(failure) => return Some(Err(failure)),
                },
                code = codes.recv() => call.say(&code?),
            }
        }
    }

    fn happened(&self, number: u64, event: SignInEvent) {
        let mut desk = self.state();
        if desk.number != number {
            return;
        }
        let Some(running) = &mut desk.running else { return };
        match event {
            SignInEvent::Progress { text } => running.progress = Some(text),
            // It becomes a link in the operator's browser.
            SignInEvent::Open { url, code, wants_code } if url.starts_with("https://") => {
                running.open = Some(Open { url, code, wants_code });
            }
            SignInEvent::Open { .. } => {}
        }
    }

    fn ended(&self, number: u64, plan: PlanId, ended: Option<Result<SignedIn, Failure>>) {
        let mut desk = self.state();
        if desk.number != number {
            return;
        }
        desk.running = None;
        desk.last_end = ended.map(|ended| End {
            plan,
            signed_in: ended.is_ok(),
            message: ended.err().map(|failure| {
                tracing::warn!(module = "helper", code = failure.code.as_str(), "helper.sign_in_failed");
                failure.message
            }),
        });
    }

    async fn signed_in(&self, plan: &Plan, accepted: bool) -> Result<(), audit::AuditError> {
        let mut tx = self.0.hub.db().begin().await?;
        plans::helper::set_signed_in(&mut tx, plan.id, accepted).await?;
        let entry = Entry::new("operator", "settings.ai_plan_signed_in")
            .subject("ai_plan", plan.id.as_str())
            .detail("accepted_risk", accepted);
        audit::append(&mut tx, entry).await?;
        Ok(tx.commit().await?)
    }

    async fn forget(&self, plan: &Plan, deleted: bool) -> Result<(), audit::AuditError> {
        let mut tx = self.0.hub.db().begin().await?;
        if plans::helper::forget_sign_in(&mut tx, plan.id).await? {
            let entry = Entry::new("operator", "settings.ai_plan_signed_out")
                .subject("ai_plan", plan.id.as_str())
                .detail("deleted", deleted);
            audit::append(&mut tx, entry).await?;
        }
        Ok(tx.commit().await?)
    }

    async fn out(&self) -> Result<Json<SignInOut>, Problem> {
        let helper = ready_for(&self.0.hub, AskSignIn::NAME).await?;
        let desk = self.state();
        Ok(Json(SignInOut {
            helper,
            running: desk.running.as_ref().map(|r| RunningOut {
                plan: r.plan,
                progress: r.progress.clone(),
                open: r.open.clone(),
            }),
            last_end: desk.last_end.clone(),
        }))
    }
}

/// The sign-in under way, from memory: the helper isn't asked, so Settings can ask often.
async fn get_plan_sign_in(State(desk): State<SignInDesk>) -> Result<Json<SignInOut>, Problem> {
    desk.out().await
}

/// Starts signing in to a subscription on the operator's computer. Where the provider doesn't clearly
/// allow this use, the operator accepts that in the same request.
async fn start_plan_sign_in(
    State(desk): State<SignInDesk>,
    Path(plan): Path<String>,
    heimdall_http::Json(body): heimdall_http::Json<SignInIn>,
) -> Result<Json<SignInOut>, Problem> {
    let (plan, provider) = helper_plan(&plan)?;
    if plan.standing != Standing::Allowed && !body.accept_risk {
        return Err(Problem::new(422, format!("{} Accept this to use the plan.", plan.says)));
    }
    desk.start(plan, provider, body.accept_risk).await.map_err(problem)?;
    desk.out().await
}

/// Passes on the code the provider's page gave the operator.
async fn send_plan_sign_in_code(
    State(desk): State<SignInDesk>,
    heimdall_http::Json(body): heimdall_http::Json<CodeIn>,
) -> Result<Response, Problem> {
    let code = body.code.trim();
    if code.is_empty() || code.len() > CODE_MAX || code.chars().any(char::is_control) {
        return Err(Problem::new(422, "paste the code from the provider's page"));
    }
    let state = desk.state();
    let waiting = state.running.as_ref().filter(|r| r.open.as_ref().is_some_and(|open| open.wants_code));
    let Some(running) = waiting else {
        return Err(Problem::new(409, "no sign-in is waiting for a code"));
    };
    let _ = running.codes.send(SignInCode { code: code.to_owned() });
    Ok(no_content())
}

/// Gives up the sign-in under way.
async fn stop_plan_sign_in(State(desk): State<SignInDesk>) -> Response {
    // The task sees its codes end, and drops the call.
    let mut state = desk.state();
    state.running = None;
    state.number += 1;
    no_content()
}

/// Deletes a sign-in from the operator's computer. When the helper isn't there it is forgotten here, and
/// the answer says that it wasn't deleted.
async fn sign_out_of_plan(
    State(desk): State<SignInDesk>,
    Path(plan): Path<String>,
) -> Result<Json<SignOutOut>, Problem> {
    let (plan, provider) = helper_plan(&plan)?;
    let asked = async { desk.0.hub.call(Caller::operator(), &AskSignOut { provider }).await?.output().await };
    let deleted = match asked.await {
        Ok(_) => true,
        Err(f) if matches!(f.code, FailureCode::NotPaired | FailureCode::NotConnected) => false,
        Err(failure) => return Err(problem(failure)),
    };
    desk.forget(plan, deleted).await.map_err(|e| internal(&e))?;
    Ok(Json(SignOutOut { deleted }))
}
