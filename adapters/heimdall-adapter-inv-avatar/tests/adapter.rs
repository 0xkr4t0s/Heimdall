//! `inv_avatar` on the SDK's `FakeContext`. The platforms' image hosts are the SDK's scripted server,
//! reached as the run's proxy, since the adapter refuses loopback addresses (06 §8).
#![allow(clippy::unwrap_used)]

use std::io::Cursor;

use heimdall_adapter_inv_avatar::{AccountAvatar, AvatarInput, adapter};
use heimdall_adapter_sdk::testing::{FakeContext, Reply, ScriptedServer};
use heimdall_adapter_sdk::{Adapter, AdapterInput, ErrorClass};
use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn encoded(image: RgbImage, format: ImageFormat) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(image).write_to(&mut out, format).unwrap();
    out.into_inner()
}

/// A picture with something in it.
fn scene(size: u32) -> RgbImage {
    RgbImage::from_fn(size, size, |x, y| {
        let (u, v) = (f64::from(x) / f64::from(size), f64::from(y) / f64::from(size));
        let wave = ((u * 9.0).sin() * (v * 7.0).cos() + 1.0) / 2.0;
        Rgb([(wave * 255.0) as u8, (u * 255.0) as u8, (v * 255.0) as u8])
    })
}

fn input(accounts: &[(&str, &str)]) -> AvatarInput {
    let accounts: Vec<Value> = accounts
        .iter()
        .map(|(account, url)| json!({"account": account, "platform": "P", "username": "alice", "url": url}))
        .collect();
    AvatarInput::validate(&json!({ "accounts": accounts })).unwrap()
}

async fn server() -> ScriptedServer {
    ScriptedServer::start(|request| match request.target.as_str() {
        "http://a.example/me.png" => Reply::ok(encoded(scene(200), ImageFormat::Png)),
        "http://b.example/me.jpg" => Reply::ok(encoded(scene(96), ImageFormat::Jpeg)),
        "http://c.example/letter.png" => {
            Reply::ok(encoded(RgbImage::from_pixel(64, 64, Rgb([9, 99, 199])), ImageFormat::Png))
        }
        "http://d.example/default_avatar.png" => Reply::ok(encoded(scene(64), ImageFormat::Png)),
        "http://e.example/moved" => Reply::status(302).header("Location", "//a.example/me.png"),
        "http://e.example/sneaky" => Reply::status(302).header("Location", "http://redis:6379/"),
        "http://e.example/loop" => Reply::status(302).header("Location", "/loop"),
        "http://f.example/page" => Reply::ok("<html>log in</html>"),
        "http://f.example/huge" => Reply::ok(vec![0; 5_000_001]),
        "http://g.example/busy" => Reply::status(429),
        "http://g.example/down" => Reply::drop_connection(),
        "http://g.example/slow" => Reply::ok("x").delay(std::time::Duration::from_secs(30)),
        _ => Reply::status(404),
    })
    .await
    .unwrap()
}

fn context(server: &ScriptedServer) -> FakeContext {
    FakeContext::new(&adapter()).with_proxy_http(&server.url())
}

fn results(ctx: &FakeContext) -> Vec<AccountAvatar> {
    ctx.results().into_iter().map(|r| serde_json::from_value(r).unwrap()).collect()
}

#[tokio::test]
async fn inv003_avatars_become_evidence_with_their_phash() {
    let server = server().await;
    let ctx = context(&server);
    let accounts = [
        ("hd-1", "http://a.example/me.png"),
        ("hd-2", "http://b.example/me.jpg"),
        ("hd-3", "http://a.example/me.png"),
    ];
    let summary = adapter().run(&ctx, input(&accounts)).await.unwrap();
    assert_eq!(
        (summary.message.as_str(), summary.results, summary.evidence),
        ("2 of 2 avatars fetched", 3, 2)
    );
    let got = results(&ctx);
    assert_eq!(got.iter().map(|r| r.account.as_str()).collect::<Vec<_>>(), ["hd-1", "hd-2", "hd-3"]);
    assert!(got.iter().all(|r| r.compared && r.note.is_none()));
    assert_eq!(got[0].sha256, got[2].sha256);
    assert_eq!((got[1].width, got[1].height), (96, 96));
    // Another size and another format of the same picture.
    let distance = heimdall_imaging::distance(got[0].phash.as_ref().unwrap(), got[1].phash.as_ref().unwrap());
    assert!(distance.unwrap() <= 6);
    let captures = ctx.captures();
    assert_eq!(captures.len(), 2);
    assert_eq!(captures[1].options.source_url.as_deref(), Some("http://b.example/me.jpg"));
    assert_eq!(captures[1].options.mime.as_deref(), Some("image/jpeg"));
}

#[tokio::test]
async fn inv003_pictures_that_say_nothing_are_kept_but_not_compared() {
    let server = server().await;
    let ctx = context(&server);
    let accounts = [("hd-1", "http://c.example/letter.png"), ("hd-2", "http://d.example/default_avatar.png")];
    adapter().run(&ctx, input(&accounts)).await.unwrap();
    let got = results(&ctx);
    assert_eq!(ctx.captures().len(), 2);
    assert!(got.iter().all(|r| !r.compared));
    assert_eq!(got[0].note.as_deref(), Some("a plain picture, such as an initial on a colour"));
    assert_eq!(got[1].note.as_deref(), Some("the platform's picture for accounts without an avatar"));
}

#[tokio::test]
async fn inv003_what_cannot_be_fetched_is_left_out() {
    let server = server().await;
    let ctx = context(&server);
    let urls = [
        "http://e.example/moved",
        "http://e.example/sneaky",
        "http://e.example/loop",
        "http://f.example/page",
        "http://f.example/huge",
        "http://g.example/busy",
        "http://g.example/down",
        "http://127.0.0.1/x.png",
        "http://api:8000/x",
        "http://h.example/gone",
    ];
    let accounts: Vec<(&str, &str)> = urls.iter().map(|u| ("hd-1", *u)).collect();
    let summary = adapter().run(&ctx, input(&accounts)).await.unwrap();
    assert_eq!(summary.message, "1 of 10 avatars fetched");
    assert_eq!(results(&ctx)[0].url, "http://e.example/moved", "recorded as the search listed it");
    assert!(
        !server
            .targets()
            .iter()
            .any(|t| t.contains("redis") || t.contains("127.0.0.1") || t.contains("api:"))
    );
    let skipped = ctx.log_lines().iter().filter(|l| l.1 == "avatar.skipped").count();
    assert_eq!(skipped, 9);
}

#[tokio::test]
async fn inv003_a_run_that_got_nothing_is_tried_again_only_when_that_may_help() {
    let server = server().await;
    let ctx = context(&server);
    let down = [("hd-1", "http://g.example/busy"), ("hd-2", "http://g.example/down")];
    let error = adapter().run(&ctx, input(&down)).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::SourceUnavailable);
    let ctx = context(&server);
    let gone = [("hd-1", "http://g.example/busy"), ("hd-2", "http://h.example/gone")];
    assert_eq!(adapter().run(&ctx, input(&gone)).await.unwrap().results, 0);
}

#[tokio::test]
async fn inv003_a_slow_host_does_not_cost_the_run_what_it_has() {
    let server = server().await;
    let ctx = context(&server);
    let mut config = adapter().meta().config.clone();
    config.insert("fetch_budget_s".into(), json!("1")); // as the environment gives it
    let ctx = ctx.with_config(config);
    let accounts = [("hd-1", "http://a.example/me.png"), ("hd-2", "http://g.example/slow")];
    let started = std::time::Instant::now();
    assert_eq!(adapter().run(&ctx, input(&accounts)).await.unwrap().results, 1);
    assert!(started.elapsed().as_secs() < 10);
}

#[tokio::test]
async fn core005_a_cancelled_run_stops_cleanly() {
    let server = server().await;
    let ctx = context(&server);
    ctx.cancelled.set();
    let summary = adapter().run(&ctx, input(&[("hd-1", "http://a.example/me.png")])).await.unwrap();
    assert_eq!(summary.results, 0);
    assert!(server.targets().is_empty());
}

#[test]
fn inv003_input_is_checked() {
    let errors = |raw: Value| -> Vec<String> {
        AvatarInput::validate(&raw).unwrap_err().iter().map(ToString::to_string).collect()
    };
    assert_eq!(errors(json!({})).len(), 1);
    assert_eq!(errors(json!({"accounts": []})).len(), 1);
    let one = json!({"account": "hd-1", "platform": "P", "username": "a", "url": "https://x.example/a.png"});
    assert_eq!(errors(json!({"accounts": vec![one.clone(); 101]})).len(), 1);
    let bad = json!({"account": "", "platform": 1, "url": "file:///etc/passwd"});
    assert_eq!(errors(json!({"accounts": [one.clone(), bad]})).len(), 4);
    let good = AvatarInput::validate(&json!({"accounts": [one]})).unwrap();
    assert_eq!(AvatarInput::validate(&good.dump().unwrap()).unwrap(), good);
}

/// A real avatar, straight from its platform: GitHub's mascot account, whose picture is public.
#[tokio::test]
#[ignore = "live: avatars.githubusercontent.com"]
async fn canary_avatar() {
    let ctx = FakeContext::new(&adapter()).with_loopback_http();
    let summary = adapter()
        .run(&ctx, input(&[("hd-1", "https://avatars.githubusercontent.com/u/583231?v=4")]))
        .await
        .unwrap();
    assert_eq!(summary.results, 1);
    assert!(results(&ctx)[0].compared, "{:?}", results(&ctx)[0]);
}
