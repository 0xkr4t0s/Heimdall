//! Card W3.8 (CORE-015, ADR-0042): `capture_channel`, the posts of a public channel.
//!
//! It reads Telegram channels from the web preview Telegram gives them and everything else from its
//! RSS or Atom feed, so no channel needs an account. A post is saved once per case: the page or feed it
//! was on, as the site sent it, and its photos and videos. What an earlier run already saved is told
//! again from that run's result, without fetching or saving anything, so a rerun adds nothing.

pub mod feed;
pub mod fetch;
pub mod input;
pub mod post;
pub mod telegram;

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterMeta, CaptureOptions, RunContext, RunSummary, cancelled, emit_result,
    is_cancelled,
};
use serde_json::{Value, json};

use fetch::{Answer, get};
pub use input::{ChannelInput, Source};
pub use post::{ChannelPost, FollowedChannel, PostMedia};

/// The adapter's manifest.
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("capture_channel's adapter.toml is valid")
});

const PAGE_TIMEOUT: Duration = Duration::from_secs(60);
const FILE_TIMEOUT: Duration = Duration::from_secs(300);
/// A file that fails in passing is asked for once more; the post is saved either way.
const FILE_TRIES: u32 = 2;
const MB: u64 = 1_000_000;

/// What the catalogue holds.
pub fn adapter() -> CaptureChannel {
    CaptureChannel
}

/// The adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct CaptureChannel;

struct Limits {
    pages: usize,
    posts: usize,
    file: u64,
    run: u64,
    page: usize,
}

/// A config value as a whole number (an environment override arrives as text).
fn number(ctx: &dyn RunContext, key: &str) -> Result<u64, AdapterError> {
    let value = ctx.config().get(key);
    value
        .and_then(Value::as_u64)
        .or_else(|| value.and_then(Value::as_str).and_then(|s| s.trim().parse().ok()))
        .filter(|n| *n > 0)
        .ok_or_else(|| AdapterError::not_configured(format!("{key} is not a whole number above 0")))
}

impl Limits {
    fn read(ctx: &dyn RunContext) -> Result<Self, AdapterError> {
        let size = |n: u64| usize::try_from(n).unwrap_or(usize::MAX);
        Ok(Self {
            pages: size(number(ctx, "max_pages")?),
            posts: size(number(ctx, "max_posts")?),
            file: number(ctx, "max_file_mb")?.saturating_mul(MB),
            run: number(ctx, "max_run_mb")?.saturating_mul(MB),
            page: size(number(ctx, "max_page_mb")?.saturating_mul(MB)),
        })
    }
}

/// A page or feed as the site sent it, saved the first time a new post on it needs it.
struct Read {
    answer: Answer,
    name: String,
    mime: &'static str,
    sha256: Option<String>,
}

/// Everything one run read, before any of it is saved.
struct Channel {
    platform: &'static str,
    url: String,
    title: Option<String>,
    description: Option<String>,
    newest_id: Option<u64>,
    gap: bool,
    reads: Vec<Read>,
    /// Newest first, each with the read it was on.
    posts: Vec<(usize, ChannelPost)>,
}

fn short_name(text: &str) -> String {
    let name: String = text
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' })
        .collect();
    let name = name.trim_matches('_');
    name[name.len().saturating_sub(60)..].to_owned()
}

fn host(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_else(|| "feed".to_owned())
}

/// The ending for a file's name; only for the operator, who sees it in the evidence list.
fn ending(mime: Option<&str>, kind: &str) -> &'static str {
    match mime.unwrap_or_default().split(';').next().unwrap_or_default().trim() {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "video/quicktime" => "mov",
        "audio/ogg" | "application/ogg" => "ogg",
        "audio/mpeg" => "mp3",
        _ if kind == "image" => "jpg",
        _ if kind == "video" => "mp4",
        _ => "bin",
    }
}

async fn read_telegram(
    ctx: &dyn RunContext,
    limits: &Limits,
    channel: &str,
    name: &str,
    seen: Option<u64>,
) -> Result<Channel, AdapterError> {
    let base =
        ctx.config().get("telegram_url").and_then(Value::as_str).unwrap_or_default().trim_end_matches('/');
    let first = format!("{base}/s/{name}");
    let mut out = Channel {
        platform: "telegram",
        url: channel.to_owned(),
        title: None,
        description: None,
        newest_id: seen,
        gap: false,
        reads: Vec::new(),
        posts: Vec::new(),
    };
    let mut have = HashSet::new();
    let mut before = None;
    loop {
        let url = before.map_or_else(|| first.clone(), |n: u64| format!("{first}?before={n}"));
        let answer = get(ctx, &url, "Telegram", limits.page, PAGE_TIMEOUT).await?;
        let page = telegram::parse(&String::from_utf8_lossy(&answer.body), channel, &answer.url);
        let Some(page) = page else {
            // Telegram sends the preview of a name that has none on to the name's own page.
            return Err(if answer.url.contains(&format!("/s/{name}")) {
                AdapterError::parse_error("Telegram's page has neither posts nor a channel's name on it")
            } else {
                AdapterError::invalid_input(format!(
                    "Telegram shows no posts of @{name} on the web: it is private, a person or a group, it hides its preview, or it doesn't exist"
                ))
            });
        };
        out.title = out.title.or(page.title);
        out.description = out.description.or(page.description);
        out.newest_id = out.newest_id.max(page.highest);
        let read = out.reads.len();
        out.reads.push(Read {
            answer,
            name: before.map_or_else(|| format!("{name}.html"), |n| format!("{name}_before_{n}.html")),
            mime: "text/html",
            sha256: None,
        });
        out.posts.extend(
            page.posts.into_iter().rev().filter(|p| have.insert(p.key.clone())).map(|post| (read, post)),
        );
        // The first run takes the newest page; later ones read back to where the last one was.
        let Some(seen) = seen else { break };
        let Some(lowest) = page.lowest.filter(|lowest| *lowest > seen + 1 && page.more) else { break };
        if before.is_some_and(|b| lowest >= b) || out.reads.len() >= limits.pages {
            out.gap = true;
            break;
        }
        before = Some(lowest);
    }
    Ok(out)
}

async fn read_feed(
    ctx: &dyn RunContext,
    limits: &Limits,
    channel: &str,
    url: &str,
) -> Result<Channel, AdapterError> {
    let mut answer = get(ctx, url, "the channel's page", limits.page, PAGE_TIMEOUT).await?;
    let mut linked = false;
    let feed = loop {
        let text = feed::decode(&answer.body, answer.content_type.as_deref());
        if let Some(feed) = feed::parse(&text, channel, &answer.url).map_err(AdapterError::parse_error)? {
            break feed;
        }
        let named = feed::named_in(&text, &answer.url).filter(|_| !linked).ok_or_else(|| {
            AdapterError::invalid_input(
                "this page is no RSS or Atom feed and names none; give the address of the channel's feed (for YouTube, youtube.com/channel/…)",
            )
        })?;
        linked = true;
        answer = get(ctx, &named, "the channel's feed", limits.page, PAGE_TIMEOUT).await?;
    };
    let mut have = HashSet::new();
    let posts: Vec<(usize, ChannelPost)> = feed
        .posts
        .into_iter()
        .filter(|p| have.insert(p.key.clone()))
        .take(limits.posts)
        .map(|post| (0, post))
        .collect();
    let youtube = posts.first().is_some_and(|(_, p)| p.platform == "youtube");
    Ok(Channel {
        platform: if youtube { "youtube" } else { "feed" },
        url: channel.to_owned(),
        title: feed.title,
        description: feed.description,
        newest_id: None,
        gap: false,
        reads: vec![Read {
            name: format!("{}.xml", short_name(&host(&answer.url))),
            answer,
            mime: "application/xml",
            sha256: None,
        }],
        posts,
    })
}

impl Read {
    async fn save(&mut self, ctx: &dyn RunContext) -> Result<(String, bool), AdapterError> {
        if let Some(sha256) = &self.sha256 {
            return Ok((sha256.clone(), false));
        }
        let options = CaptureOptions {
            mime: Some(self.mime.to_owned()),
            source_url: Some(self.answer.url.clone()),
            original_name: Some(self.name.clone()),
            ..CaptureOptions::default()
        };
        let sha256 = ctx.capture(self.answer.body.clone().into(), options).await?.sha256.to_string();
        self.sha256 = Some(sha256.clone());
        Ok((sha256, true))
    }
}

/// Saves the photos, videos and recordings of a new post; what can't be saved says why. Returns how
/// many were.
async fn save_media(
    ctx: &dyn RunContext,
    limits: &Limits,
    post: &mut ChannelPost,
    left: &mut u64,
) -> Result<i64, AdapterError> {
    let mut saved = 0;
    let name = match post.platform.as_str() {
        "telegram" => short_name(post.key.trim_start_matches("https://t.me/")),
        _ => format!("{}_{}", short_name(&host(&post.channel)), short_name(&post.post_id)),
    };
    for (i, item) in post.media.iter_mut().enumerate() {
        // YouTube names only a page: the new_video recipe saves the video from there with yt-dlp.
        if item.left_out.is_some() || post.platform == "youtube" {
            continue;
        }
        let Some(url) = item.url.clone() else { continue };
        if item.kind == "file" {
            item.left_out = Some("only photos, videos and recordings are saved".to_owned());
            continue;
        }
        if *left == 0 {
            item.left_out = Some("this run reached its limit for files".to_owned());
            continue;
        }
        let most = usize::try_from(limits.file.min(*left)).unwrap_or(usize::MAX);
        let mut tried = 1;
        let answer = loop {
            match get(ctx, &url, "the file", most, FILE_TIMEOUT).await {
                Err(e) if is_cancelled(&e) => return Err(e),
                Err(e) if e.retryable() && tried < FILE_TRIES => tried += 1,
                answer => break answer,
            }
        };
        let answer = match answer {
            Ok(answer) => answer,
            Err(e) => {
                item.left_out = Some(e.message);
                continue;
            }
        };
        if answer.body.is_empty()
            || answer.content_type.as_deref().is_some_and(|t| t.starts_with("text/html"))
        {
            item.left_out = Some("the site sent a page instead of the file".to_owned());
            continue;
        }
        *left = left.saturating_sub(answer.body.len() as u64);
        let options = CaptureOptions {
            source_url: Some(post.url.clone().unwrap_or(url)),
            origin: Some("download".to_owned()),
            original_name: Some(format!(
                "{name}_{}.{}",
                i + 1,
                ending(answer.content_type.as_deref(), &item.kind)
            )),
            ..CaptureOptions::default()
        };
        let evidence = ctx.capture(answer.body.into(), options).await?;
        // What the file is, whatever the channel called it.
        if let Some((kind @ ("image" | "video" | "audio"), _)) = evidence.mime.split_once('/') {
            item.kind = kind.to_owned();
        }
        item.sha256 = Some(evidence.sha256.to_string());
        item.mime = Some(evidence.mime);
        item.size = Some(evidence.size);
        saved += 1;
    }
    Ok(saved)
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

#[async_trait]
impl Adapter for CaptureChannel {
    type Input = ChannelInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: ChannelInput) -> Result<RunSummary, AdapterError> {
        let limits = Limits::read(ctx)?;
        // Written only at the end of a run that read everything, so one that failed is read again.
        let last = ctx.earlier_results("FollowedChannel", std::slice::from_ref(&input.channel)).await?.pop();
        ctx.progress(5.0, "reading the channel").await?;
        let mut channel = match &input.source {
            Source::Telegram(name) => {
                let seen = last.as_ref().and_then(|l| l.get("newest_id")).and_then(Value::as_u64);
                read_telegram(ctx, &limits, &input.channel, name, seen).await?
            }
            Source::Feed(url) => read_feed(ctx, &limits, &input.channel, url).await?,
        };
        let keys: Vec<String> = channel.posts.iter().map(|(_, p)| p.key.clone()).collect();
        let mut known: HashMap<String, Value> = ctx
            .earlier_results("ChannelPost", &keys)
            .await?
            .into_iter()
            .filter_map(|v| Some((v.get("key")?.as_str()?.to_owned(), v)))
            .collect();
        // A feed has no numbers to tell by; that it holds nothing known says some may have passed.
        if input.source_is_feed() && last.is_some() && known.is_empty() && !channel.posts.is_empty() {
            channel.gap = true;
        }

        let total = channel.posts.len();
        let (mut new_posts, mut files, mut evidence) = (0, 0, 0);
        let mut left = limits.run;
        for (i, (read, mut post)) in std::mem::take(&mut channel.posts).into_iter().enumerate() {
            if ctx.cancelled().is_set() {
                return Err(cancelled());
            }
            if let Some(mut earlier) = known.remove(&post.key) {
                earlier["new"] = json!(false);
                ctx.result_of("ChannelPost", earlier).await?;
                continue;
            }
            #[allow(clippy::cast_precision_loss)] // a few hundred posts
            let done = 10.0 + 85.0 * i as f64 / total as f64;
            ctx.progress(done, &format!("saving post {} of {total}", i + 1)).await?;
            let (sha256, fresh) = channel.reads[read].save(ctx).await?;
            post.evidence_sha256 = Some(sha256);
            evidence += i64::from(fresh);
            if input.save_media {
                let saved = save_media(ctx, &limits, &mut post, &mut left).await?;
                files += saved;
                evidence += saved;
            } else if post.platform != "youtube" {
                for item in post.media.iter_mut().filter(|m| m.left_out.is_none()) {
                    item.left_out = Some("this run was asked to save only the posts".to_owned());
                }
            }
            new_posts += 1;
            emit_result(ctx, &post).await?;
        }
        let result = FollowedChannel {
            key: input.channel,
            platform: channel.platform.to_owned(),
            title: channel.title,
            description: channel.description,
            url: channel.url,
            newest_id: channel.newest_id,
            posts: total,
            new_posts,
            gap: channel.gap,
        };
        emit_result(ctx, &result).await?;

        let mut message = if new_posts == 0 {
            format!("No new posts, {} already saved", count(total, "post", "posts"))
        } else {
            let mut text = count(new_posts, "new post", "new posts");
            if files > 0 {
                text.push_str(&format!(
                    ", {}",
                    count(
                        usize::try_from(files).unwrap_or(0),
                        "photo, video or recording saved",
                        "photos, videos and recordings saved"
                    )
                ));
            }
            if total > new_posts {
                text.push_str(&format!(", {} already saved", total - new_posts));
            }
            text
        };
        if result.gap {
            message.push_str(". There may be older posts since the last check that this one didn't reach");
        }
        let results = i64::try_from(total + 1).unwrap_or(i64::MAX);
        Ok(RunSummary { message, results, evidence, tool_version: None })
    }
}

impl ChannelInput {
    fn source_is_feed(&self) -> bool {
        matches!(self.source, Source::Feed(_))
    }
}
