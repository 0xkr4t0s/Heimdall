//! A crt.sh played on loopback (the SDK's scripted server) and a `FakeContext` whose `ctx.http`
//! reaches it.
#![allow(clippy::unwrap_used, dead_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use heimdall_adapter_sdk::testing::{FakeContext, Reply, ScriptedServer, SeenRequest};
use heimdall_adapter_ti_crtsh::adapter;
use serde_json::{Map, Value};

/// The query pairs of each request crt.sh got.
pub type Seen = Arc<Mutex<Vec<Vec<(String, String)>>>>;

/// One canned answer.
#[derive(Clone, Debug)]
pub struct Answer {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub delay: Option<std::time::Duration>,
}

impl Answer {
    pub fn ok(body: &[u8]) -> Self {
        Self { status: 200, headers: Vec::new(), body: body.to_vec(), delay: None }
    }

    pub fn status(status: u16) -> Self {
        Self { status, headers: Vec::new(), body: Vec::new(), delay: None }
    }
}

/// crt.sh: `?q=` answers by query, `?d=` downloads by ID, 404 for anything else. Every request's
/// query pairs are recorded.
#[derive(Clone, Default)]
pub struct CrtShMock {
    pub answers: HashMap<String, Answer>,
    pub certs: HashMap<String, Answer>,
    pub seen: Seen,
}

impl CrtShMock {
    fn respond(&self, request: &SeenRequest) -> Reply {
        if request.method != "GET" {
            return Reply::status(404);
        }
        let pairs = request.query_pairs();
        self.seen.lock().unwrap().push(pairs.clone());
        let get = |key: &str| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
        let answer = match (get("q"), get("d")) {
            (Some(q), _) => self.answers.get(&q),
            (None, Some(d)) => self.certs.get(&d),
            _ => None,
        };
        let Some(answer) = answer else { return Reply::status(404) };
        let mut reply = Reply::status(answer.status).body(answer.body.clone());
        for (k, v) in &answer.headers {
            reply = reply.header(k, v);
        }
        if let Some(delay) = answer.delay {
            reply = reply.delay(delay);
        }
        reply
    }

    pub fn seen(&self) -> Vec<Vec<(String, String)>> {
        self.seen.lock().unwrap().clone()
    }
}

pub async fn serve(mock: &CrtShMock) -> ScriptedServer {
    let mock = mock.clone();
    ScriptedServer::start(move |request| mock.respond(request)).await.unwrap()
}

/// A context for `ti_crtsh` whose `base_url` is the mock, with `config` laid over the defaults.
pub fn context(server: &ScriptedServer, config: Option<&Map<String, Value>>) -> FakeContext {
    let ctx = FakeContext::new(&adapter());
    let mut merged = ctx.config.clone();
    if let Some(config) = config {
        for (k, v) in config {
            merged.insert(k.clone(), v.clone());
        }
    }
    merged.insert("base_url".to_owned(), Value::String(server.url()));
    ctx.with_config(merged).with_loopback_http()
}
