//! The Python tests of `media_thumbs/test_adapter.py`, redone on the SDK's `FakeContext` (04 §8,
//! 08 §2). The made-up CDN of `common` stands in for `httpx.MockTransport`.
#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeMap;

use common::{Cdn, Routes, fixture, images};
use heimdall_adapter_media_thumbs::{Thumbnail, ThumbsInput, adapter};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterInput, ErrorClass};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const CDN: &str = "http://avatars.example-cdn.net";

fn input(urls: &[&str]) -> ThumbsInput {
    ThumbsInput::validate(&json!({ "urls": urls })).unwrap()
}

fn pictures() -> BTreeMap<String, Vec<u8>> {
    images(&fixture("images.json"))
}

fn routes(pairs: &[(&str, Value)]) -> Routes {
    pairs.iter().map(|(url, spec)| ((*url).to_owned(), spec.clone())).collect()
}

fn results(ctx: &FakeContext) -> Vec<Thumbnail> {
    ctx.results().into_iter().map(|r| serde_json::from_value(r).unwrap()).collect()
}

fn source_urls(ctx: &FakeContext) -> Vec<String> {
    ctx.captures().iter().map(|c| c.options.source_url.clone().unwrap()).collect()
}

#[tokio::test]
async fn mv004_thumbnails_are_captured_with_their_phash() {
    let png = json!({"image": "png_rgb"});
    let cdn = Cdn::start(
        routes(&[(&format!("{CDN}/i?id=1"), png.clone()), (&format!("{CDN}/i?id=2"), png)]),
        pictures(),
    )
    .await;
    let ctx = cdn.context(None);
    let summary = adapter()
        .run(&ctx, input(&[&format!("{CDN}/i?id=1"), &format!("{CDN}/i?id=2"), &format!("{CDN}/i?id=1")]))
        .await
        .unwrap();
    assert_eq!(summary.results, 2, "the repeated URL is fetched once");
    assert_eq!(source_urls(&ctx), [format!("{CDN}/i?id=1"), format!("{CDN}/i?id=2")]);
    assert!(ctx.captures().iter().all(|c| c.options.origin.as_deref() == Some("download")));
    let first = &results(&ctx)[0];
    let image = &pictures()["png_rgb"];
    assert_eq!(first.phash, Some(heimdall_imaging::phash(image).unwrap()));
    assert_eq!((first.width, first.height), (64, 48));
}

#[tokio::test]
async fn mv004_failed_and_non_image_thumbnails_are_skipped() {
    let cdn = Cdn::start(
        routes(&[
            (&format!("{CDN}/gone"), json!({"status": 404})),
            (&format!("{CDN}/html"), json!({"body": "PGh0bWw+bm9wZTwvaHRtbD4="})),
            (&format!("{CDN}/big"), json!({"zeros": 3_000_000})),
            (&format!("{CDN}/ok"), json!({"image": "png_rgb"})),
        ]),
        pictures(),
    )
    .await;
    let ctx = cdn.context(None);
    let urls = ["gone", "html", "big", "ok"].map(|p| format!("{CDN}/{p}"));
    let summary = adapter().run(&ctx, input(&urls.each_ref().map(String::as_str))).await.unwrap();
    assert_eq!(summary.results, 1);
    assert_eq!(summary.message, "1 of 4 thumbnails fetched");
    assert_eq!(source_urls(&ctx), [format!("{CDN}/ok")]);
}

#[tokio::test]
async fn mv004_redirects_are_followed_but_never_to_internal_hosts() {
    let cdn = Cdn::start(
        routes(&[
            (&format!("{CDN}/moved"), json!({"status": 302, "headers": [["Location", "/final"]]})),
            (
                &format!("{CDN}/sneaky"),
                json!({"status": 302, "headers": [["Location", "http://redis:6379/"]]}),
            ),
            (&format!("{CDN}/final"), json!({"image": "png_rgb"})),
        ]),
        pictures(),
    )
    .await;
    let ctx = cdn.context(None);
    let summary =
        adapter().run(&ctx, input(&[&format!("{CDN}/moved"), &format!("{CDN}/sneaky")])).await.unwrap();
    assert_eq!(summary.results, 1);
    assert_eq!(source_urls(&ctx), [format!("{CDN}/moved")], "recorded as the engine listed it");
    assert!(!cdn.requested().contains(&"http://redis:6379/".to_owned()));
}

#[tokio::test]
async fn mv004_internal_urls_are_refused_before_any_request() {
    let cdn = Cdn::start(Routes::new(), pictures()).await;
    let ctx = cdn.context(None);
    let summary = adapter().run(&ctx, input(&["http://127.0.0.1/x.png", "http://api:8000/x"])).await.unwrap();
    assert_eq!(summary.results, 0);
    assert!(cdn.requested().is_empty());
}

#[tokio::test]
async fn mv004_cdn_down_for_every_thumbnail_is_unavailable_and_429_is_rate_limited() {
    let url = format!("{CDN}/a");
    let cdn = Cdn::start(routes(&[(&url, json!({"error": "connect"}))]), pictures()).await;
    let error = adapter().run(&cdn.context(None), input(&[&url])).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::SourceUnavailable);

    let cdn = Cdn::start(routes(&[(&url, json!({"status": 429}))]), pictures()).await;
    let error = adapter().run(&cdn.context(None), input(&[&url])).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::RateLimited);
}

#[tokio::test]
async fn core005_cancelled_run_stops_cleanly() {
    let url = format!("{CDN}/a");
    let cdn = Cdn::start(routes(&[(&url, json!({"image": "png_rgb"}))]), pictures()).await;
    let ctx = cdn.context(None);
    ctx.cancelled.set();
    let summary = adapter().run(&ctx, input(&[&url])).await.unwrap();
    assert_eq!(summary.results, 0);
    assert!(ctx.captures().is_empty());
}

// Added by the port: what the reference leaves to the runner and the test kit.

#[tokio::test]
async fn mv004_every_request_takes_a_rate_token() {
    let cdn = Cdn::start(
        routes(&[
            (&format!("{CDN}/m"), json!({"status": 301, "headers": [["Location", "/f"]]})),
            (&format!("{CDN}/f"), json!({"image": "gif"})),
        ]),
        pictures(),
    )
    .await;
    let ctx = cdn.context(None);
    adapter().run(&ctx, input(&[&format!("{CDN}/m")])).await.unwrap();
    assert_eq!(ctx.tokens(), 2);
    assert_eq!(ctx.progress_calls.lock().unwrap().clone(), [(100.0, "1 of 1 thumbnails".to_owned())]);
}

#[test]
fn mv004_input_dump_and_schema() {
    let inp = ThumbsInput::validate(&json!({"urls": ["HTTP://Example.com"]})).unwrap();
    assert_eq!(inp.dump(), Some(json!({"urls": ["http://example.com/"]})));
    assert_eq!(ThumbsInput::json_schema()["required"], json!(["urls"]));
    assert!(ThumbsInput::validate(&json!({"urls": []})).is_err());
}

#[tokio::test]
#[ignore = "live: a Wikimedia Commons thumbnail stands in for an engine's CDN (needs network)"]
async fn canary() {
    // The live route is the worker's (heimdall-egress builds it); this test client goes direct.
    #[allow(clippy::disallowed_methods)]
    let client =
        || heimdall_adapter_sdk::reqwest::Client::builder().user_agent("Mozilla/5.0").build().unwrap();
    let ctx = FakeContext::new(&adapter()).with_http(client(), client());
    let url = "https://upload.wikimedia.org/wikipedia/commons/thumb/a/a8/Tour_Eiffel_Wikimedia_Commons.jpg/120px-Tour_Eiffel_Wikimedia_Commons.jpg";
    let summary = adapter().run(&ctx, input(&[url])).await.unwrap();
    assert_eq!(summary.results, 1);
    assert!(results(&ctx)[0].phash.is_some());
}
