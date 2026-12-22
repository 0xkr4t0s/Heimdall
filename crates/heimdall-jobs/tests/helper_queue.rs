//! AI-014: a worker asks the local helper through the API, over Redis.
#![allow(clippy::unwrap_used)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use heimdall_ai::plans::{HelperCaller, HelperDesk};
use heimdall_core::secret::Secret;
use heimdall_core::vault::new_master_key;
use heimdall_helper_protocol::{Failure, FailureCode};
use heimdall_jobs::helper_queue::{RedisHelperDesk, serve_on};
use pretty_assertions::assert_eq;
use redis::AsyncCommands;
use serde_json::{Value, json};
use tokio::time::{sleep, timeout};
use ulid::Ulid;

fn client() -> redis::Client {
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/0".to_owned());
    redis::Client::open(url).unwrap()
}

fn caller() -> HelperCaller {
    HelperCaller { actor: "adapter:ai_extract".into(), case_id: Some("c1".into()) }
}

/// The API's side of the helper.
#[derive(Default)]
struct Helper {
    seen: Mutex<Vec<(HelperCaller, String, Value)>>,
    hangs: bool,
    dropped: Arc<AtomicBool>,
}

struct SetOnDrop(Arc<AtomicBool>);

impl Drop for SetOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

#[async_trait]
impl HelperDesk for Helper {
    async fn call(&self, caller: &HelperCaller, action: &str, input: Value) -> Result<Value, Failure> {
        let prompt = input["prompt"].as_str().unwrap_or_default().to_owned();
        self.seen.lock().unwrap().push((caller.clone(), action.to_owned(), input));
        if self.hangs {
            let _dropped = SetOnDrop(self.dropped.clone());
            std::future::pending::<()>().await;
        }
        match prompt.as_str() {
            "fail" => Err(Failure::new(FailureCode::PlanLimit, "used up")),
            _ => Ok(json!({"length": prompt.len()})),
        }
    }
}

struct Bench {
    queue: String,
    master: Secret,
    helper: Arc<Helper>,
    serving: tokio::task::JoinHandle<()>,
}

impl Bench {
    fn new(helper: Helper) -> Self {
        let (queue, master) = (format!("test:helper:{}", Ulid::generate()), new_master_key());
        let helper = Arc::new(helper);
        let (q, m, h) = (queue.clone(), master.clone(), helper.clone());
        let serving = tokio::spawn(async move { serve_on(&q, client(), Some(m), h).await });
        Self { queue, master, helper, serving }
    }

    fn desk(&self) -> RedisHelperDesk {
        RedisHelperDesk::new(client(), Some(self.master.clone())).on(&self.queue, Duration::from_secs(2))
    }

    async fn keys(&self) -> Vec<String> {
        let mut conn = client().get_multiplexed_async_connection().await.unwrap();
        conn.keys(format!("{}*", self.queue)).await.unwrap()
    }
}

#[tokio::test]
async fn ai014_a_worker_gets_the_helpers_answer_and_nothing_stays_behind() {
    let b = Bench::new(Helper::default());
    let desk = b.desk();
    // As large as a prompt with pictures gets.
    let input = json!({"prompt": "x".repeat(20 << 20)});
    let answer = timeout(Duration::from_secs(60), desk.call(&caller(), "ask", input)).await.unwrap();
    assert_eq!(answer, Ok(json!({"length": 20 << 20})));
    let failed = desk.call(&caller(), "ask", json!({"prompt": "fail"})).await;
    assert_eq!(failed, Err(Failure::new(FailureCode::PlanLimit, "used up")));
    let seen =
        b.helper.seen.lock().unwrap().iter().map(|(c, a, _)| (c.clone(), a.clone())).collect::<Vec<_>>();
    assert_eq!(seen, [(caller(), "ask".to_owned()), (caller(), "ask".to_owned())]);
    for _ in 0..50 {
        if b.keys().await.is_empty() {
            break;
        }
        sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(b.keys().await, Vec::<String>::new());
    b.serving.abort();
}

#[tokio::test]
async fn ai014_a_worker_can_ask_for_nothing_else() {
    let b = Bench::new(Helper::default());
    for action in ["code_session", "ask_sign_in", "ask_sign_out", "test_container"] {
        let refused = b.desk().call(&caller(), action, json!({})).await.unwrap_err();
        assert_eq!(refused.code, FailureCode::NotAllowed, "{action}");
    }
    // Nor can whoever reaches Redis without the key.
    let stranger =
        RedisHelperDesk::new(client(), Some(new_master_key())).on(&b.queue, Duration::from_secs(1));
    assert!(stranger.call(&caller(), "ask", json!({"prompt": "x"})).await.is_err());
    assert!(b.helper.seen.lock().unwrap().is_empty());
    b.serving.abort();
}

#[tokio::test]
async fn ai014_what_waits_on_redis_is_sealed_and_a_cancelled_run_stops_the_helper() {
    // Nobody serves yet, so the call lies on Redis.
    let (queue, master) = (format!("test:helper:{}", Ulid::generate()), new_master_key());
    let desk = RedisHelperDesk::new(client(), Some(master.clone())).on(&queue, Duration::from_secs(1));
    let asking = tokio::spawn({
        let desk = desk.clone();
        async move { desk.call(&caller(), "ask", json!({"prompt": "a very private question"})).await }
    });
    sleep(Duration::from_millis(400)).await;
    let mut conn = client().get_multiplexed_async_connection().await.unwrap();
    let request: Vec<String> = conn.keys(format!("{queue}:*:request")).await.unwrap();
    let text: String = conn.get(&request[0]).await.unwrap();
    assert!(!text.contains("private") && !text.contains("prompt"), "{text}");
    let gone = asking.await.unwrap().unwrap_err();
    assert_eq!(gone.code, FailureCode::NotConnected);

    let b = Bench::new(Helper { hangs: true, ..Helper::default() });
    let desk = b.desk();
    let asking = tokio::spawn(async move { desk.call(&caller(), "ask", json!({"prompt": "x"})).await });
    let holds = async |what: &dyn Fn() -> bool| {
        for _ in 0..500 {
            if what() {
                return true;
            }
            sleep(Duration::from_millis(20)).await;
        }
        false
    };
    assert!(holds(&|| !b.helper.seen.lock().unwrap().is_empty()).await);
    assert!(!b.helper.dropped.load(Ordering::Relaxed));
    asking.abort();
    assert!(holds(&|| b.helper.dropped.load(Ordering::Relaxed)).await);
    b.serving.abort();
}

#[tokio::test]
async fn ai014_a_run_doesnt_wait_for_an_api_that_is_gone() {
    let b = Bench::new(Helper { hangs: true, ..Helper::default() });
    let desk = b.desk();
    let asking = tokio::spawn(async move { desk.call(&caller(), "ask", json!({"prompt": "x"})).await });
    // Longer than the worker's patience: a slow answer is waited for.
    sleep(Duration::from_secs(5)).await;
    assert_eq!(b.helper.seen.lock().unwrap().len(), 1);
    assert!(!asking.is_finished());

    b.serving.abort();
    let gone = timeout(Duration::from_secs(40), asking).await.unwrap().unwrap().unwrap_err();
    assert_eq!(gone.code, FailureCode::NotConnected);
    assert!(gone.message.contains("stopped before"), "{}", gone.message);
}
