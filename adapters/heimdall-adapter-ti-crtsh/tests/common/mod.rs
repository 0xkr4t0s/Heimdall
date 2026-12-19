//! A crt.sh played on loopback (wiremock) and a `FakeContext` whose `ctx.http` reaches it.
#![allow(clippy::unwrap_used, dead_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use heimdall_adapter_sdk::reqwest;
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_ti_crtsh::adapter;
use serde_json::{Map, Value};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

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

impl Respond for CrtShMock {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let pairs: Vec<(String, String)> =
            request.url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
        self.seen.lock().unwrap().push(pairs.clone());
        let get = |key: &str| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
        let answer = match (get("q"), get("d")) {
            (Some(q), _) => self.answers.get(&q),
            (None, Some(d)) => self.certs.get(&d),
            _ => None,
        };
        let Some(answer) = answer else { return ResponseTemplate::new(404) };
        let mut template = ResponseTemplate::new(answer.status).set_body_bytes(answer.body.clone());
        for (k, v) in &answer.headers {
            template = template.insert_header(k.as_str(), v.as_str());
        }
        if let Some(delay) = answer.delay {
            template = template.set_delay(delay);
        }
        template
    }
}

impl CrtShMock {
    pub fn seen(&self) -> Vec<Vec<(String, String)>> {
        self.seen.lock().unwrap().clone()
    }
}

pub async fn serve(mock: &CrtShMock) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET")).respond_with(mock.clone()).mount(&server).await;
    server
}

/// A client for the loopback mock. In a run the worker hands the adapter clients `heimdall-egress`
/// built for the route; an adapter crate can't depend on egress, and the SDK's test kit has no
/// loopback client, so the test builds one (direct, no proxy, loopback only).
pub fn loopback_client(follow: bool) -> reqwest::Client {
    let policy =
        if follow { reqwest::redirect::Policy::default() } else { reqwest::redirect::Policy::none() };
    #[allow(clippy::disallowed_methods)] // test-only client for a mock on 127.0.0.1
    let client = reqwest::Client::builder().no_proxy().redirect(policy).build().unwrap();
    client
}

/// A context for `ti_crtsh` whose `base_url` is the mock, with `config` laid over the defaults.
pub fn context(server: &MockServer, config: Option<&Map<String, Value>>) -> FakeContext {
    let ctx = FakeContext::new(&adapter());
    let mut merged = ctx.config.clone();
    if let Some(config) = config {
        for (k, v) in config {
            merged.insert(k.clone(), v.clone());
        }
    }
    merged.insert("base_url".to_owned(), Value::String(server.uri()));
    ctx.with_config(merged).with_http(loopback_client(true), loopback_client(false))
}
