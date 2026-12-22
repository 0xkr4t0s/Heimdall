//! Copernicus played by the SDK's scripted server, reached as the proxy of `ctx.http`: the adapter
//! refuses loopback URLs, so the config names the real hosts over plain HTTP.
#![allow(clippy::unwrap_used, dead_code)]

use std::io::Cursor;

use heimdall_adapter_geo_cdse::adapter;
use heimdall_adapter_sdk::testing::{FakeContext, Reply, ScriptedServer, SeenRequest};
use image::{ImageFormat, Rgba, RgbaImage};
use serde_json::{Value, json};

pub const SEARCH: &str = "http://stac.dataspace.copernicus.eu/v1/search";
pub const TOKEN: &str =
    "http://identity.dataspace.copernicus.eu/auth/realms/CDSE/protocol/openid-connect/token";
pub const PROCESS: &str = "http://sh.dataspace.copernicus.eu/process/v1";
pub const SECRET: &str = "s3cret+/=&value";

pub const S2: &str = "S2B_MSIL2A_20261114T221759_N0513_R115_T04VDL_20261114T223616";
pub const S1: &str = "S1C_EW_GRDM_1SDH_20261129T175651_20261129T175752_010555_0151AF_1822_COG";

pub fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

pub fn body(request: &SeenRequest) -> Value {
    serde_json::from_slice(&request.body).unwrap()
}

/// A picture as Sentinel Hub would send it: grey, its left `empty` columns without data.
pub fn picture(width: u32, height: u32, empty: u32) -> Vec<u8> {
    let picture = RgbaImage::from_fn(width, height, |x, _| {
        if x < empty { Rgba([0, 0, 0, 0]) } else { Rgba([90, 90, 90, 255]) }
    });
    let mut out = Cursor::new(Vec::new());
    picture.write_to(&mut out, ImageFormat::Png).unwrap();
    out.into_inner()
}

/// What each service answers when nothing goes wrong. The picture has the size asked for.
pub fn well(request: &SeenRequest) -> Reply {
    let json = |name: &str| Reply::ok(fixture(name)).header("Content-Type", "application/geo+json");
    match request.target.as_str() {
        SEARCH if body(request)["collections"] == json!(["sentinel-1-grd"]) => json("search_sentinel1.json"),
        SEARCH => json("search_sentinel2.json"),
        TOKEN => json("token.json"),
        PROCESS => {
            let output = &body(request)["output"];
            let side = |name: &str| u32::try_from(output[name].as_u64().unwrap()).unwrap();
            Reply::ok(picture(side("width"), side("height"), 0))
                .header("Content-Type", "image/png")
                .header("x-processingunits-spent", "1.25")
        }
        t if t.ends_with(&format!("/collections/sentinel-2-l2a/items/{S2}")) => json("item_sentinel2.json"),
        t if t.ends_with(&format!("/collections/sentinel-1-grd/items/{S1}")) => json("item_sentinel1.json"),
        _ => Reply::status(404).body(&br#"{"code":"NotFoundError","description":"no such item"}"#[..]),
    }
}

pub async fn serve(handler: impl Fn(&SeenRequest) -> Reply + Send + Sync + 'static) -> ScriptedServer {
    ScriptedServer::start(handler).await.unwrap()
}

/// A context whose requests reach `server`, with `config` over the defaults.
pub fn context(server: &ScriptedServer, config: &Value) -> FakeContext {
    let ctx = FakeContext::new(&adapter());
    let mut merged = ctx.config.clone();
    for key in ["stac_url", "token_url", "process_url"] {
        let url = merged[key].as_str().unwrap().replacen("https://", "http://", 1);
        merged.insert(key.to_owned(), json!(url));
    }
    merged.extend(config.as_object().unwrap().clone());
    ctx.with_config(merged).with_proxy_http(&server.url())
}

/// The same, with an account.
pub fn with_account(server: &ScriptedServer) -> FakeContext {
    context(server, &json!({"client_id": "sh-fixture", "client_secret": SECRET}))
}
