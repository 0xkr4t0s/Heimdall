//! Nominatim played by the SDK's scripted server, reached as the proxy of `ctx.http` (the adapter
//! refuses loopback URLs, so the endpoint names the real host over plain HTTP).
#![allow(clippy::unwrap_used, dead_code)]

use heimdall_adapter_geo_nominatim::GeoNominatim;
use heimdall_adapter_sdk::testing::{FakeContext, Reply, ScriptedServer};
use serde_json::{Map, Value, json};

/// The endpoint the tests give the adapter: the real host, over HTTP so the proxy sees the request.
pub const ENDPOINT: &str = "http://nominatim.openstreetmap.org";
/// The reference's endpoint, which the Python fixtures name.
pub const REAL_ENDPOINT: &str = "https://nominatim.openstreetmap.org";

/// Nominatim answering every request with `reply`.
pub async fn serve(reply: Reply) -> ScriptedServer {
    ScriptedServer::start(move |_| reply.clone()).await.unwrap()
}

/// A context for `adapter` whose `ctx.http` goes through `server`, with `config` laid over the
/// defaults and the endpoint switched to [`ENDPOINT`].
pub fn context(
    adapter: &GeoNominatim,
    server: &ScriptedServer,
    config: Option<&Map<String, Value>>,
) -> FakeContext {
    let ctx = FakeContext::new(adapter);
    let mut merged = ctx.config.clone();
    if let Some(config) = config {
        for (k, v) in config {
            merged.insert(k.clone(), v.clone());
        }
    }
    merged.insert("endpoint".to_owned(), json!(ENDPOINT));
    ctx.with_config(merged).with_proxy_http(&server.url())
}

/// A URL the adapter used, as the reference would have written it.
pub fn real(url: &str) -> String {
    url.replacen(ENDPOINT, REAL_ENDPOINT, 1)
}

/// A recorded answer from `tests/fixtures/reference/`.
pub fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/reference/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}
