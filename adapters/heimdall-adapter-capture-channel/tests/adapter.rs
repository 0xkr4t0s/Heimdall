//! `capture_channel` against a scripted Telegram and scripted feeds (CORE-015, 08 §2). No network: the
//! server is the proxy of `ctx.http`, because the adapter refuses loopback URLs, so the tests name
//! real hosts over plain HTTP.
#![allow(clippy::unwrap_used)]

use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use heimdall_adapter_capture_channel::{ADAPTER_TOML, ChannelInput, adapter, telegram};
use heimdall_adapter_sdk::reqwest::{Client, redirect::Policy};
use heimdall_adapter_sdk::testing::{FakeContext, Reply, ScriptedServer, SeenRequest, sniff};
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterInput, AdapterMeta, ErrorClass, RunSummary};
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};

const PAGE: &str = include_str!("fixtures/telegram.html");
const YOUTUBE: &str = include_str!("fixtures/youtube.xml");
const MASTODON: &str = include_str!("fixtures/mastodon.xml");
const HARBOUR: &str = "https://t.me/harbour_watch";

fn jpeg() -> Vec<u8> {
    [&[0xff, 0xd8, 0xff, 0xe0][..], b"not really a photo"].concat()
}

fn mp4() -> Vec<u8> {
    [&[0, 0, 0, 0x18][..], b"ftypmp42\0\0\0\0mp42isom"].concat()
}

fn files(request: &SeenRequest) -> Option<Reply> {
    match request.target.as_str() {
        "http://cdn.example.com/file/one.jpg" | "http://files.example.com/night.png" => {
            Some(Reply::ok(jpeg()).header("Content-Type", "image/jpeg"))
        }
        "http://cdn.example.com/file/two.mp4?token=a" => {
            Some(Reply::ok(mp4()).header("Content-Type", "video/mp4"))
        }
        _ => None,
    }
}

fn config(changes: &[(&str, Value)]) -> Map<String, Value> {
    let mut config = AdapterMeta::from_toml(ADAPTER_TOML).unwrap().config;
    config.insert("telegram_url".to_owned(), json!("http://t.me"));
    for (key, value) in changes {
        config.insert((*key).to_owned(), value.clone());
    }
    config
}

struct Run {
    ctx: FakeContext,
    end: Result<RunSummary, AdapterError>,
}

impl Run {
    fn posts(&self) -> Vec<Value> {
        self.ctx.results().into_iter().filter(|r| r.get("post_id").is_some()).collect()
    }

    fn channel(&self) -> Value {
        self.ctx.results().pop().unwrap()
    }

    /// Its results as a later run of the case finds them.
    fn results(&self) -> Vec<(String, Value)> {
        let kind = |r: &Value| if r.get("post_id").is_some() { "ChannelPost" } else { "FollowedChannel" };
        self.ctx.results().into_iter().map(|r| (kind(&r).to_owned(), r)).collect()
    }
}

async fn run(
    server: &ScriptedServer,
    input: Value,
    earlier: Vec<(String, Value)>,
    changes: &[(&str, Value)],
) -> Run {
    let input = ChannelInput::validate(&input).unwrap();
    let ctx = FakeContext::new(&adapter())
        .with_proxy_http(&server.url())
        .with_config(config(changes))
        .with_earlier(earlier);
    let end = adapter().run(&ctx, input).await;
    Run { ctx, end }
}

fn harbour() -> Value {
    json!({"channel": "@harbour_watch"})
}

/// A Telegram channel with the posts 1 to `newest`, twenty a page.
fn numbered(newest: Arc<AtomicUsize>) -> impl Fn(&SeenRequest) -> Reply {
    move |request| {
        assert!(request.target.starts_with("http://t.me/s/harbour_watch"), "{}", request.target);
        let before = request.query_pairs().into_iter().find(|(k, _)| k == "before");
        let top = before.map_or(newest.load(Ordering::SeqCst), |(_, n)| n.parse::<usize>().unwrap() - 1);
        let from = top.saturating_sub(19).max(1);
        let mut page = String::from(r#"<div class="tgme_channel_info"></div>"#);
        if from > 1 {
            write!(page, r#"<a class="tme_messages_more" data-before="{from}"></a>"#).unwrap();
        }
        for n in from..=top {
            write!(
                page,
                r#"<div class="tgme_widget_message" data-post="harbour_watch/{n}"><div class="tgme_widget_message_text js-message_text">Post {n}</div></div>"#
            )
            .unwrap();
        }
        Reply::ok(page)
    }
}

#[test]
fn a_page_of_telegrams_preview() {
    let page = telegram::parse(PAGE, HARBOUR, "https://t.me/s/harbour_watch").unwrap();
    assert_eq!(page.title.as_deref(), Some("Harbour Watch"));
    assert_eq!(page.description.as_deref(), Some("Ships in and out.\nEvery day."));
    assert_eq!((page.lowest, page.highest, page.more), (Some(101), Some(105), true));
    let of = |i: usize| serde_json::to_value(&page.posts[i]).unwrap();
    // The service message, 102, is no post.
    assert_eq!(page.posts.len(), 3);
    assert_eq!(
        of(0),
        json!({
            "key": "https://t.me/harbour_watch/101", "channel": HARBOUR, "channel_title": "Harbour Watch",
            "platform": "telegram", "post_id": "101", "url": "https://t.me/Harbour_Watch/101",
            "posted_at": "2026-12-20T06:05:00Z", "author": null, "forwarded_from": null,
            "title": "Quiet morning.", "text": "Quiet morning.\n\nTwo tugs out & back.", "media": [],
            "evidence_sha256": null, "new": true,
        })
    );
    let album = of(1);
    assert_eq!((&album["author"], &album["forwarded_from"]), (&json!("Ann"), &json!("Port News")));
    let urls: Vec<_> = page.posts[1].media.iter().map(|m| (m.kind.as_str(), m.url.as_deref())).collect();
    assert_eq!(
        urls,
        [
            ("image", Some("http://cdn.example.com/file/one.jpg")),
            ("video", Some("http://cdn.example.com/file/two.mp4?token=a"))
        ]
    );
    // The quoted post's words aren't this one's, and a video the page can't show says so.
    assert_eq!(of(2)["text"], Value::Null);
    assert_eq!(of(2)["title"], "Video, post 105");
    assert_eq!(of(2)["media"][0]["left_out"], "Telegram shows it only in its app");
    // Nothing of a channel on it.
    assert_eq!(telegram::parse("<html><body>Hello</body></html>", HARBOUR, HARBOUR), None);
}

#[tokio::test]
async fn core015_the_first_run_saves_each_post_with_its_files_and_the_page() {
    let server = ScriptedServer::start(|r| files(r).unwrap_or_else(|| Reply::ok(PAGE))).await.unwrap();
    let run = run(&server, harbour(), vec![], &[]).await;
    let summary = run.end.clone().unwrap();
    assert_eq!(summary.message, "3 new posts, 2 photos, videos and recordings saved");
    assert_eq!((summary.results, summary.evidence), (4, 3));

    let posts = run.posts();
    let ids: Vec<&str> = posts.iter().map(|p| p["post_id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["105", "103", "101"], "newest first");
    let captures = run.ctx.captures();
    assert_eq!(captures.len(), 3);
    // The page once, as the site sent it.
    assert_eq!(run.ctx.blob(&captures[0].sha256).unwrap(), PAGE.as_bytes());
    assert_eq!(captures[0].options.source_url.as_deref(), Some("http://t.me/s/harbour_watch"));
    assert!(
        posts.iter().all(|p| p["evidence_sha256"] == json!(captures[0].sha256) && p["new"] == json!(true))
    );
    // The files, each with the post it came from.
    let photo = &captures[1];
    assert_eq!(run.ctx.blob(&photo.sha256).unwrap(), jpeg());
    assert_eq!(photo.options.source_url.as_deref(), Some("https://t.me/Harbour_Watch/103"));
    assert_eq!(photo.options.origin.as_deref(), Some("download"));
    assert_eq!(photo.options.original_name.as_deref(), Some("harbour_watch_103_1.jpg"));
    assert_eq!(posts[1]["media"][0]["sha256"], json!(photo.sha256));
    assert_eq!(posts[1]["media"][0]["mime"], json!(sniff(&jpeg())));
    assert_eq!(posts[1]["media"][1]["kind"], "video");
    assert_eq!(
        run.channel(),
        json!({"key": HARBOUR, "platform": "telegram", "title": "Harbour Watch",
               "description": "Ships in and out.\nEvery day.", "url": HARBOUR, "newest_id": 105,
               "posts": 3, "new_posts": 3, "gap": false})
    );
    // Only the newest page, however many older ones there are.
    assert_eq!(server.targets().iter().filter(|t| t.contains("/s/")).count(), 1);
}

#[tokio::test]
async fn core015_a_rerun_saves_nothing_and_tells_the_same_posts() {
    let server = ScriptedServer::start(|r| files(r).unwrap_or_else(|| Reply::ok(PAGE))).await.unwrap();
    let first = run(&server, harbour(), vec![], &[]).await;
    let asked = server.targets().len();
    let second = run(&server, harbour(), first.results(), &[]).await;
    assert_eq!(second.end.clone().unwrap().message, "No new posts, 3 posts already saved");
    assert!(second.ctx.captures().is_empty());
    assert_eq!(server.targets().len(), asked + 1, "only the page is asked for again");
    let mut told = first.posts();
    told.iter_mut().for_each(|p| p["new"] = json!(false));
    assert_eq!(second.posts(), told);
}

#[tokio::test]
async fn core015_a_later_run_reads_back_to_the_last_post_seen() {
    let newest = Arc::new(AtomicUsize::new(30));
    let server = ScriptedServer::start(numbered(newest.clone())).await.unwrap();
    let first = run(&server, harbour(), vec![], &[]).await;
    assert_eq!(first.posts().len(), 20);

    newest.store(75, Ordering::SeqCst);
    let second = run(&server, harbour(), first.results(), &[]).await;
    let new: Vec<Value> = second.posts().into_iter().filter(|p| p["new"] == json!(true)).collect();
    assert_eq!(new.len(), 45, "31 to 75, each once");
    assert_eq!(second.channel()["gap"], json!(false));
    assert_eq!(second.channel()["newest_id"], json!(75));
    assert_eq!(server.targets()[1..].len(), 3);

    // A channel that posted more than a run reads: it says that some may be missing.
    newest.store(500, Ordering::SeqCst);
    let third = run(&server, harbour(), second.results(), &[("max_pages", json!(2))]).await;
    assert_eq!(third.posts().len(), 40);
    assert_eq!(third.channel()["gap"], json!(true));
    assert!(third.end.unwrap().message.contains("didn't reach"));
}

#[tokio::test]
async fn core015_a_run_that_failed_leaves_the_next_one_to_read_as_far() {
    let newest = Arc::new(AtomicUsize::new(30));
    let down = Arc::new(AtomicBool::new(false));
    let (pages, off) = (numbered(newest.clone()), down.clone());
    let server = ScriptedServer::start(move |r| {
        if off.load(Ordering::SeqCst) && r.target.contains("before=") { Reply::status(502) } else { pages(r) }
    })
    .await
    .unwrap();
    let first = run(&server, harbour(), vec![], &[]).await;
    newest.store(60, Ordering::SeqCst);
    down.store(true, Ordering::SeqCst);
    let failed = run(&server, harbour(), first.results(), &[]).await;
    assert_eq!(failed.end.as_ref().unwrap_err().class, ErrorClass::SourceUnavailable);
    down.store(false, Ordering::SeqCst);
    let mut earlier = first.results();
    earlier.extend(failed.results());
    let third = run(&server, harbour(), earlier, &[]).await;
    assert_eq!(third.posts().iter().filter(|p| p["new"] == json!(true)).count(), 30);
}

#[tokio::test]
async fn core015_a_file_that_cannot_be_saved_says_why_and_the_post_is_saved() {
    let tries = Arc::new(AtomicUsize::new(0));
    let tried = tries.clone();
    let server = ScriptedServer::start(move |r| match r.target.as_str() {
        "http://cdn.example.com/file/one.jpg" => {
            // Once is passing trouble.
            if tried.fetch_add(1, Ordering::SeqCst) == 0 { Reply::status(503) } else { Reply::ok(jpeg()) }
        }
        "http://cdn.example.com/file/two.mp4?token=a" => Reply::ok(vec![0; 1_000_001]),
        _ => Reply::ok(PAGE),
    })
    .await
    .unwrap();
    let run = run(&server, harbour(), vec![], &[("max_file_mb", json!(1))]).await;
    run.end.clone().unwrap();
    let media = run.posts()[1]["media"].clone();
    assert!(media[0]["sha256"].is_string());
    assert_eq!(media[1]["left_out"], "the file: bigger than 1 MB");
    assert_eq!(tries.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn core015_files_can_be_left_out_and_stop_at_the_runs_limit() {
    let server = ScriptedServer::start(|r| match r.target.as_str() {
        "http://cdn.example.com/file/one.jpg" => Reply::ok([jpeg(), vec![0; 1_000_000 - 22]].concat()),
        _ => files(r).unwrap_or_else(|| Reply::ok(PAGE)),
    })
    .await
    .unwrap();
    let without = json!({"channel": "@harbour_watch", "save_media": false});
    let run_without = run(&server, without, vec![], &[]).await;
    assert_eq!(run_without.ctx.captures().len(), 1);
    assert_eq!(run_without.posts()[1]["media"][0]["left_out"], "this run was asked to save only the posts");
    assert!(server.targets().iter().all(|t| t.contains("/s/")));

    let limited = run(&server, harbour(), vec![], &[("max_run_mb", json!(1))]).await;
    let media = limited.posts()[1]["media"].clone();
    assert!(media[0]["sha256"].is_string());
    assert_eq!(media[1]["left_out"], "this run reached its limit for files");
}

#[tokio::test]
async fn core015_a_channel_without_a_public_preview_is_refused_in_words() {
    let server = ScriptedServer::start(|r| match r.target.as_str() {
        "http://t.me/s/harbour_watch" => Reply::status(302).header("Location", "/harbour_watch"),
        "http://t.me/harbour_watch" => Reply::ok("<div class=\"tgme_page\">Contact @harbour_watch</div>"),
        _ => Reply::status(404),
    })
    .await
    .unwrap();
    let error = run(&server, harbour(), vec![], &[]).await.end.unwrap_err();
    assert_eq!(error.class, ErrorClass::InvalidInput);
    assert!(error.message.contains("shows no posts of @harbour_watch"), "{}", error.message);
}

#[tokio::test]
async fn core015_how_a_site_refuses_decides_whether_to_try_again() {
    for (reply, class) in [
        (Reply::status(429).header("Retry-After", "30"), ErrorClass::RateLimited),
        (Reply::status(403), ErrorClass::Blocked),
        (Reply::status(410), ErrorClass::InvalidInput),
        (Reply::status(500), ErrorClass::SourceUnavailable),
        (Reply::drop_connection(), ErrorClass::SourceUnavailable),
        (Reply::ok("<html></html>"), ErrorClass::ParseError),
        // A redirect inwards is not followed.
        (Reply::status(302).header("Location", "http://127.0.0.1:9000/"), ErrorClass::InvalidInput),
    ] {
        let server = ScriptedServer::start(move |_| reply.clone()).await.unwrap();
        let run = run(&server, harbour(), vec![], &[]).await;
        assert_eq!(run.end.unwrap_err().class, class);
        assert!(run.ctx.results().is_empty() && run.ctx.captures().is_empty());
    }
}

#[tokio::test]
async fn core015_a_youtube_channel_names_its_videos_for_yt_dlp() {
    let input =
        ChannelInput::validate(&json!({"channel": "https://www.youtube.com/channel/UCfixture"})).unwrap();
    // The feed is on HTTPS, which the scripted proxy can't answer; the same feed on another address.
    assert_eq!(input.channel, "https://www.youtube.com/channel/UCfixture");
    let server = ScriptedServer::start(|_| Reply::ok(YOUTUBE)).await.unwrap();
    let run = run(&server, json!({"channel": "http://feeds.example.com/yt.xml"}), vec![], &[]).await;
    run.end.clone().unwrap();
    let post = run.posts().remove(0);
    assert_eq!((&post["platform"], &post["title"]), (&json!("youtube"), &json!("Ferry & crane")));
    assert_eq!(post["text"], "Filmed from the pier.\nSecond line.");
    assert_eq!(
        post["media"],
        json!([{"kind": "video", "url": "https://www.youtube.com/watch?v=abcdefghijk", "sha256": null,
                "mime": null, "size": null, "left_out": null}])
    );
    assert_eq!(server.targets().len(), 1, "no file is fetched");
    assert_eq!(run.channel()["platform"], "youtube");
}

#[tokio::test]
async fn core015_a_page_leads_to_its_feed_and_a_rerun_adds_only_what_is_new() {
    let grown = Arc::new(AtomicBool::new(false));
    let more = grown.clone();
    let server = ScriptedServer::start(move |r| match r.target.as_str() {
        "http://social.example.com/@harbour" => {
            Reply::ok(r#"<link rel="alternate" type="application/rss+xml" href="/@harbour.rss">"#)
        }
        "http://social.example.com/@harbour.rss" if more.load(Ordering::SeqCst) => {
            Reply::ok(MASTODON.replacen("<item>", "<item><guid>3</guid><title>Third</title><pubDate>Tue, 22 Dec 2026 08:00:00 +0000</pubDate></item><item>", 1))
        }
        "http://social.example.com/@harbour.rss" => Reply::ok(MASTODON),
        _ => files(r).unwrap_or_else(|| Reply::status(404)),
    })
    .await
    .unwrap();
    let input = json!({"channel": "http://social.example.com/@harbour"});
    let first = run(&server, input.clone(), vec![], &[]).await;
    assert_eq!(first.end.clone().unwrap().message, "2 new posts, 1 photo, video or recording saved");
    let posts = first.posts();
    assert_eq!(posts[0]["title"], "Night at the port");
    assert_eq!(posts[0]["text"], "Night at the port\n#port");
    assert_eq!(posts[0]["posted_at"], "2026-12-21T15:04:05Z");
    assert!(posts[0]["media"][0]["sha256"].is_string());
    assert_eq!(first.ctx.captures()[0].options.original_name.as_deref(), Some("social_example_com.xml"));

    grown.store(true, Ordering::SeqCst);
    let second = run(&server, input.clone(), first.results(), &[]).await;
    assert_eq!(second.end.clone().unwrap().message, "1 new post, 2 already saved");
    assert_eq!(second.ctx.captures().len(), 1, "the feed the new post is in");
    assert_eq!(second.channel()["gap"], json!(false));

    // Every post it held is gone from it: some may have come and gone in between.
    let marker = first.results().into_iter().filter(|(kind, _)| kind == "FollowedChannel").collect();
    let third = run(&server, input, marker, &[]).await;
    assert_eq!(third.channel()["gap"], json!(true));
}

#[tokio::test]
async fn core015_a_page_without_a_feed_and_a_broken_feed_are_told_apart() {
    for (body, class, words) in [
        ("<html><p>Hello</p></html>", ErrorClass::InvalidInput, "names none"),
        ("<rss><channel><item>", ErrorClass::ParseError, "breaks off"),
    ] {
        let server = ScriptedServer::start(move |_| Reply::ok(body)).await.unwrap();
        let end =
            run(&server, json!({"channel": "http://a.example.com/"}), vec![], &[]).await.end.unwrap_err();
        assert_eq!(end.class, class);
        assert!(end.message.contains(words), "{}", end.message);
    }
}

#[tokio::test]
async fn a_cancelled_run_stops() {
    let server =
        ScriptedServer::start(|_| Reply::ok(PAGE).delay(std::time::Duration::from_secs(20))).await.unwrap();
    let ctx = FakeContext::new(&adapter()).with_proxy_http(&server.url()).with_config(config(&[]));
    heimdall_adapter_sdk::RunContext::cancelled(&ctx).set();
    let end = adapter().run(&ctx, ChannelInput::validate(&harbour()).unwrap()).await;
    assert!(heimdall_adapter_sdk::is_cancelled(&end.unwrap_err()));
}

/// What the site sends today, through the machine's own connection.
/// As t.me sends it (seen 2026-12-22).
#[test]
fn core015_a_forward_without_a_name_is_still_a_forward() {
    let page = r#"<div class="tgme_widget_message" data-post="harbour/1"><div class="tgme_widget_message_forwarded_from">Forwarded from&nbsp;<span class="tgme_widget_message_forwarded_from_name"><span dir="auto"></span></span></div><div class="tgme_widget_message_text js-message_text">Fog</div></div>"#;
    let posts = telegram::parse(page, "https://t.me/harbour", "https://t.me/s/harbour").unwrap().posts;
    assert_eq!(posts[0].forwarded_from.as_deref(), Some("a source Telegram doesn't name"));
}

/// As t.me sends them (seen 2026-12-22): the notice next to a text with custom emoji is for old
/// browsers and hides nothing; the one on its own is all there is of the post's file.
#[test]
fn core015_a_notice_beside_a_text_that_is_shown_is_no_missing_file() {
    let notice = r#"<div class="message_media_not_supported_wrap"><div class="message_media_not_supported"><div class="message_media_not_supported_label">Please open Telegram to view this post</div></div></div>"#;
    let page = format!(
        r#"<div class="tgme_widget_message" data-post="harbour/1"><div class="media_supported_cont"><div class="tgme_widget_message_text js-message_text">Fog <tg-emoji><i class="emoji"><b>x</b></i></tg-emoji></div></div><div class="media_not_supported_cont">{notice}</div></div>
        <div class="tgme_widget_message" data-post="harbour/2">{notice}</div>"#
    );
    let posts = telegram::parse(&page, "https://t.me/harbour", "https://t.me/s/harbour").unwrap().posts;
    assert_eq!((posts[0].text.as_deref(), posts[0].media.len()), (Some("Fog x"), 0));
    assert_eq!(posts[1].media[0].left_out.as_deref(), Some("Telegram shows it only in its app"));
}

/// The canaries' own client: outside CI it may need the machine's proxy.
#[allow(clippy::disallowed_methods)]
fn web(redirects: Policy) -> Client {
    Client::builder().timeout(std::time::Duration::from_secs(30)).redirect(redirects).build().unwrap()
}

async fn live(channel: &str, save_media: bool) -> Run {
    let input = ChannelInput::validate(&json!({"channel": channel, "save_media": save_media})).unwrap();
    let ctx = FakeContext::new(&adapter()).with_http(web(Policy::limited(20)), web(Policy::none()));
    let end = adapter().run(&ctx, input).await;
    Run { ctx, end }
}

#[tokio::test]
#[ignore = "live: t.me, cdn4.telesco.pe"]
async fn canary_telegram() {
    let run = live("https://t.me/durov", true).await;
    run.end.clone().unwrap();
    let posts = run.posts();
    assert!(posts.len() > 5);
    assert!(posts.iter().all(|p| p["posted_at"].is_string()));
    assert!(posts.iter().any(|p| p["text"].is_string()));
    let media: Vec<&Value> = posts.iter().flat_map(|p| p["media"].as_array().unwrap()).collect();
    assert!(media.iter().any(|m| m["kind"] == "image" && m["sha256"].is_string()));
}

#[tokio::test]
#[ignore = "live: www.youtube.com"]
async fn canary_youtube() {
    let run = live("https://www.youtube.com/channel/UCBR8-60-B28hp2BmDPdntcQ", true).await;
    run.end.clone().unwrap();
    assert!(run.posts().iter().all(|p| p["platform"] == "youtube" && p["media"][0]["url"].is_string()));
}

#[tokio::test]
#[ignore = "live: mastodon.social"]
async fn canary_feed() {
    let run = live("https://mastodon.social/@Mastodon", false).await;
    run.end.clone().unwrap();
    assert!(!run.posts().is_empty());
}

#[tokio::test]
#[ignore = "live: bsky.app"]
async fn canary_bluesky() {
    let run = live("https://bsky.app/profile/bsky.app", false).await;
    run.end.clone().unwrap();
    assert!(!run.posts().is_empty());
}
