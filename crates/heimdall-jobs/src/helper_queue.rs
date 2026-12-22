//! The way from a worker to the local helper, whose connection ends in the API process (AI-014, card S2,
//! ADR-0062). [`RedisHelperDesk`] leaves a call on Redis and waits; the API's [`serve`] takes it, asks
//! the helper, and leaves the answer.
//!
//! - A call holds a prompt and its pictures, and Redis writes to disk, so call and answer are sealed with
//!   `HEIMDALL_SECRETS_KEY`. Each is deleted when it is read and runs out by itself.
//! - Only [`PASSED_ON`] goes through. A worker that was taken over can't start a coding session.
//! - The worker says every few seconds that it still waits. When it stops saying so, because the run was
//!   cancelled or the worker is gone, the API drops the call and the helper removes the container.
//! - The API says the same of itself, so that a run doesn't wait for an answer that a restarted API will
//!   never give.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use heimdall_ai::plans::{HelperAccess, HelperCaller, HelperDesk, NoHelper};
use heimdall_core::config::Settings;
use heimdall_core::secret::Secret;
use heimdall_core::vault::Vault;
use heimdall_helper_protocol::ask::Ask;
use heimdall_helper_protocol::{Action, Failure, FailureCode};
use redis::AsyncCommands;
use redis::aio::MultiplexedConnection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep};
use ulid::Ulid;

/// What a worker may ask of the helper.
pub const PASSED_ON: [&str; 1] = [Ask::NAME];
pub const HELPER_QUEUE: &str = "heimdall:helper-calls";

/// How often each side looks.
const POLL: Duration = Duration::from_millis(200);
/// How often a worker says that it still waits, and for how long that holds. The API's word holds as long.
const SAY_EVERY: Duration = Duration::from_secs(5);
const SAID_FOR_S: u64 = 20;
/// The helper's own limit is 15 minutes by default; an update builds its image first.
const LONGEST: Duration = Duration::from_secs(60 * 60);
/// How long an answer waits to be read.
const ANSWER_KEEP_S: u64 = 60;
/// How long the API may take to pick a call up, and be silent after that.
const PICK_UP: Duration = Duration::from_secs(20);

/// What is sealed under the call's id.
#[derive(Serialize, Deserialize)]
struct Request {
    caller: HelperCaller,
    action: String,
    input: Value,
}

type Answer = Result<Value, Failure>;

/// The keys of one call.
struct Keys {
    request: String,
    answer: String,
    waits: String,
    works: String,
}

impl Keys {
    fn of(queue: &str, id: &str) -> Self {
        let key = |what: &str| format!("{queue}:{id}:{what}");
        Self { request: key("request"), answer: key("answer"), waits: key("waits"), works: key("works") }
    }
}

fn internal(e: &dyn std::fmt::Display) -> Failure {
    tracing::warn!(module = "jobs", error = %e, "helper_queue.failed");
    Failure::new(FailureCode::Internal, "the local helper can't be asked: Redis or the secrets key fails")
}

fn sealed(vault: &Vault, name: &str, value: &impl Serialize) -> Result<String, Failure> {
    vault.seal(name, &serde_json::to_string(value).map_err(|e| internal(&e))?).map_err(|e| internal(&e))
}

fn opened<T: serde::de::DeserializeOwned>(vault: &Vault, name: &str, text: &str) -> Result<T, Failure> {
    let text = vault.open(name, text).map_err(|e| internal(&e))?;
    serde_json::from_str(text.expose()).map_err(|e| internal(&e))
}

/// A connection for waiting and for large values: neither fits the client's default time limit.
async fn connection(client: &redis::Client) -> Result<MultiplexedConnection, redis::RedisError> {
    let config = redis::AsyncConnectionConfig::new().set_response_timeout(None);
    client.get_multiplexed_async_connection_with_config(&config).await
}

/// Asks the API process for the helper (the worker's side).
#[derive(Clone)]
pub struct RedisHelperDesk {
    client: redis::Client,
    master: Option<Secret>,
    queue: String,
    pick_up: Duration,
}

impl RedisHelperDesk {
    pub fn new(client: redis::Client, master: Option<Secret>) -> Self {
        Self { client, master, queue: HELPER_QUEUE.to_owned(), pick_up: PICK_UP }
    }

    /// Another queue, and less patience (tests).
    #[must_use]
    pub fn on(mut self, queue: &str, pick_up: Duration) -> Self {
        queue.clone_into(&mut self.queue);
        self.pick_up = pick_up;
        self
    }
}

/// How `caller` asks the helper from a process other than the API.
pub fn access(settings: &Settings, caller: HelperCaller) -> HelperAccess {
    match redis::Client::open(settings.redis_url.expose()) {
        Ok(client) => {
            let desk = RedisHelperDesk::new(client, settings.secrets_key.clone());
            HelperAccess { desk: Arc::new(desk), caller }
        }
        // The rest of Heimdall reports a Redis address that can't be read.
        Err(_) => HelperAccess { desk: Arc::new(NoHelper), caller },
    }
}

/// Removes what a call left when it is over or given up.
struct Left {
    conn: MultiplexedConnection,
    keys: Keys,
}

impl Drop for Left {
    fn drop(&mut self) {
        let mut conn = self.conn.clone();
        let Keys { request, answer, waits, works } = &self.keys;
        let keys = [request, waits, answer, works].map(String::clone);
        // Outside a runtime there is nothing to run it; the keys run out by themselves.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let _: Result<(), _> = conn.del(&keys[..]).await;
            });
        }
    }
}

#[async_trait]
impl HelperDesk for RedisHelperDesk {
    async fn call(&self, caller: &HelperCaller, action: &str, input: Value) -> Answer {
        let vault = Vault::new(self.master.as_ref())
            .map_err(|e| Failure::new(FailureCode::NotAllowed, e.to_string()))?;
        let id = Ulid::generate().to_string();
        let keys = Keys::of(&self.queue, &id);
        let request = Request { caller: caller.clone(), action: action.to_owned(), input };
        let body = sealed(&vault, &keys.request, &request)?;
        drop(request);
        let failed = |e: redis::RedisError| internal(&e);
        let conn = connection(&self.client).await.map_err(failed)?;
        let left = Left { conn: conn.clone(), keys };
        let (keys, mut conn) = (&left.keys, conn);
        let _: () = conn.set_ex(&keys.waits, 1, SAID_FOR_S).await.map_err(failed)?;
        let _: () = conn.set_ex(&keys.request, body, 60).await.map_err(failed)?;
        let _: i64 = conn.rpush(&self.queue, &id).await.map_err(failed)?;
        let (started, mut said, mut heard) = (Instant::now(), Instant::now(), Instant::now());
        loop {
            let answer: Option<String> = conn.get_del(&keys.answer).await.map_err(failed)?;
            if let Some(answer) = answer {
                return opened::<Answer>(&vault, &keys.answer, &answer)?;
            }
            if heard.elapsed() >= self.pick_up {
                if !conn.exists::<_, bool>(&keys.works).await.map_err(failed)? {
                    let left = conn.exists::<_, bool>(&keys.request).await.map_err(failed)?;
                    let what = if left {
                        "Heimdall's API didn't take the request; check that it is running"
                    } else {
                        "Heimdall's API stopped before the local helper answered; start this again"
                    };
                    return Err(Failure::new(FailureCode::NotConnected, what));
                }
                heard = Instant::now();
            }
            if started.elapsed() >= LONGEST {
                return Err(Failure::new(FailureCode::TimedOut, "the local helper took too long"));
            }
            if said.elapsed() >= SAY_EVERY {
                said = Instant::now();
                let _: () = conn.set_ex(&keys.waits, 1, SAID_FOR_S).await.map_err(failed)?;
            }
            sleep(POLL).await;
        }
    }
}

/// Passes what the workers ask on to `desk` until it is dropped (the API's side).
pub async fn serve(client: redis::Client, master: Option<Secret>, desk: Arc<dyn HelperDesk>) {
    serve_on(HELPER_QUEUE, client, master, desk).await;
}

/// [`serve`] on another queue (tests).
pub async fn serve_on(queue: &str, client: redis::Client, master: Option<Secret>, desk: Arc<dyn HelperDesk>) {
    // Without the key no helper can be paired either.
    let Ok(vault) = Vault::new(master.as_ref()).map(Arc::new) else { return };
    // Dropped with this future, and the calls with them.
    let mut calls = JoinSet::new();
    loop {
        let waited: Result<(), redis::RedisError> = async {
            let mut conn = connection(&client).await?;
            loop {
                while calls.try_join_next().is_some() {}
                let popped: Option<(String, String)> =
                    redis::cmd("BLPOP").arg(queue).arg(5).query_async(&mut conn).await?;
                if let Some((_, id)) = popped {
                    // `BLPOP` holds its connection up, so each call gets another.
                    let own = connection(&client).await?;
                    calls.spawn(pass_on(Keys::of(queue, &id), own, Arc::clone(&vault), Arc::clone(&desk)));
                }
            }
        }
        .await;
        if let Err(e) = waited {
            tracing::warn!(module = "jobs", error = %e, "helper_queue.wait_failed");
            sleep(Duration::from_secs(1)).await;
        }
    }
}

async fn pass_on(keys: Keys, mut conn: MultiplexedConnection, vault: Arc<Vault>, desk: Arc<dyn HelperDesk>) {
    let body: Option<String> = match conn.get_del(&keys.request).await {
        Ok(body) => body,
        Err(e) => {
            tracing::warn!(module = "jobs", error = %e, "helper_queue.read_failed");
            return;
        }
    };
    // Given up before it was read.
    let Some(body) = body else { return };
    // Redis failing for a moment is no reason to stop: it is said again soon.
    let _: Result<(), _> = conn.set_ex(&keys.works, 1, SAID_FOR_S).await;
    let answer = match opened::<Request>(&vault, &keys.request, &body) {
        Ok(Request { action, .. }) if !PASSED_ON.contains(&action.as_str()) => {
            Err(Failure::new(FailureCode::NotAllowed, "a worker can't ask the local helper for this"))
        }
        Ok(Request { caller, action, input }) => {
            let work = desk.call(&caller, &action, input);
            tokio::pin!(work);
            loop {
                tokio::select! {
                    answer = &mut work => break answer,
                    () = sleep(POLL * 5) => {
                        if matches!(conn.exists::<_, bool>(&keys.waits).await, Ok(false)) {
                            return;
                        }
                        let _: Result<(), _> = conn.set_ex(&keys.works, 1, SAID_FOR_S).await;
                    }
                }
            }
        }
        Err(failure) => Err(failure),
    };
    let left = match sealed(&vault, &keys.answer, &answer) {
        Ok(body) => conn.set_ex::<_, _, ()>(&keys.answer, body, ANSWER_KEEP_S).await,
        Err(_) => return,
    };
    if let Err(e) = left {
        tracing::warn!(module = "jobs", error = %e, "helper_queue.answer_failed");
    }
}
