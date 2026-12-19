//! Overpass played by the SDK's scripted server, reached as the proxy of `ctx.http` (the adapter
//! refuses loopback URLs, so the endpoint names the real host over plain HTTP).
#![allow(clippy::unwrap_used, dead_code)]

use heimdall_adapter_geo_overpass::adapter;
use heimdall_adapter_sdk::testing::{FakeContext, Reply, ScriptedServer, SeenRequest};
use serde_json::{Map, Value, json};

/// The endpoint the tests give the adapter: the real host, over HTTP so the proxy sees the request.
pub const ENDPOINT: &str = "http://overpass-api.de/api/interpreter";
/// The reference's endpoint, which the Python fixtures name.
pub const REAL_ENDPOINT: &str = "https://overpass-api.de/api/interpreter";

/// Overpass answering every request with `reply`.
pub async fn serve(reply: Reply) -> ScriptedServer {
    ScriptedServer::start(move |_| reply.clone()).await.unwrap()
}

/// A context for `geo_overpass` whose `ctx.http` goes through `server`, with `config` laid over the
/// defaults and the endpoint switched to [`ENDPOINT`].
pub fn context(server: &ScriptedServer, config: Option<&Map<String, Value>>) -> FakeContext {
    let ctx = FakeContext::new(&adapter());
    let mut merged = ctx.config.clone();
    if let Some(config) = config {
        for (k, v) in config {
            merged.insert(k.clone(), v.clone());
        }
    }
    merged.insert("endpoint".to_owned(), json!(ENDPOINT));
    ctx.with_config(merged).with_proxy_http(&server.url())
}

/// The form fields of a request, decoded, as `parse_qs` gives them.
pub fn form(request: &SeenRequest) -> Map<String, Value> {
    let mut out = Map::new();
    for (k, v) in url::form_urlencoded::parse(&request.body) {
        let entry = out.entry(k.into_owned()).or_insert_with(|| json!([]));
        entry.as_array_mut().unwrap().push(json!(v.into_owned()));
    }
    out
}

/// A URL the adapter used, as the reference would have written it.
pub fn real(url: &str) -> String {
    url.replacen(ENDPOINT, REAL_ENDPOINT, 1)
}
