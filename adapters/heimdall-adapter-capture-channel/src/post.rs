//! What a run tells: the posts, and the channel they are in.

use heimdall_adapter_sdk::html::{Document, Kind};
use heimdall_adapter_sdk::pystr;
use serde::Serialize;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// The most characters of a post's text that are kept in the result; the saved page has all of it.
pub const MAX_TEXT: usize = 20_000;
/// The most photos, videos and files of one post.
pub const MAX_MEDIA: usize = 20;

/// A photo, video or file of a post.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PostMedia {
    /// `image`, `video`, `audio` or `file`.
    pub kind: String,
    /// Where it is: the file itself, or a page yt-dlp can save it from (then nothing else is set).
    pub url: Option<String>,
    /// The saved file.
    pub sha256: Option<String>,
    pub mime: Option<String>,
    pub size: Option<u64>,
    /// Why it wasn't saved.
    pub left_out: Option<String>,
}

impl PostMedia {
    pub fn at(kind: &str, url: impl Into<String>) -> Self {
        Self { kind: kind.to_owned(), url: Some(url.into()), ..Self::default() }
    }

    pub fn missing(kind: &str, why: &str) -> Self {
        Self { kind: kind.to_owned(), left_out: Some(why.to_owned()), ..Self::default() }
    }
}

/// One post of a channel.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ChannelPost {
    /// The post, the same from run to run: what an earlier run is asked for, and what a monitor
    /// compares by.
    pub key: String,
    /// The channel's address, as [`crate::ChannelInput::channel`].
    pub channel: String,
    pub channel_title: Option<String>,
    /// `telegram`, `youtube` or `feed`.
    pub platform: String,
    /// Its id in the channel.
    pub post_id: String,
    pub url: Option<String>,
    /// In UTC, as the site gives it.
    pub posted_at: Option<String>,
    pub author: Option<String>,
    pub forwarded_from: Option<String>,
    /// Its title, or the start of its text.
    pub title: String,
    pub text: Option<String>,
    pub media: Vec<PostMedia>,
    /// The page or feed it was on, as the site sent it.
    pub evidence_sha256: Option<String>,
    /// Saved by this run; false when an earlier run of the case saved it.
    pub new: bool,
}

/// The channel, last in a run that read it to the end.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FollowedChannel {
    pub key: String,
    pub platform: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub url: String,
    /// Telegram: the highest post number seen. The next run reads back to it.
    pub newest_id: Option<u64>,
    /// Posts read by this run, and how many of them were new.
    pub posts: usize,
    pub new_posts: usize,
    /// There may be posts between those of this run and those of the last that no run saw.
    pub gap: bool,
}

/// Text as it reads on the page: a line per line break and block, spaces collapsed.
pub fn text_of(doc: &Document, id: usize) -> String {
    const BLOCKS: &[&str] = &[
        "p",
        "div",
        "li",
        "ul",
        "ol",
        "blockquote",
        "pre",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "tr",
        "figure",
    ];
    let mut out = String::new();
    // Nodes to enter, and blocks to end once everything in them is written.
    let mut todo = vec![(id, false)];
    while let Some((node, leave)) = todo.pop() {
        if leave {
            out.push('\n');
            continue;
        }
        match &doc.nodes[node].kind {
            Kind::Text(text) => {
                // A line break in the source is only a space.
                out.extend(text.chars().map(|c| if pystr::is_space(c) { ' ' } else { c }));
                continue;
            }
            Kind::Element { local, .. } => match local.as_str() {
                "br" => out.push('\n'),
                "script" | "style" => continue,
                name if BLOCKS.contains(&name) => {
                    out.push('\n');
                    todo.push((node, true));
                }
                _ => {}
            },
            _ => {}
        }
        todo.extend(doc.nodes[node].children.iter().rev().map(|child| (*child, false)));
    }
    tidy(&out)
}

/// Spaces collapsed in each line, and at most one empty line between two.
pub fn tidy(text: &str) -> String {
    let mut out = String::new();
    let mut empty = 0;
    for line in text.lines().map(pystr::collapse_space) {
        let line = pystr::strip(&line);
        if line.is_empty() {
            empty += 1;
            continue;
        }
        if !out.is_empty() {
            out.push_str(if empty > 0 { "\n\n" } else { "\n" });
        }
        empty = 0;
        out.push_str(line);
    }
    out
}

/// `text` when there is any, cut to `max` characters.
pub fn some_text(text: &str, max: usize) -> Option<String> {
    let text = pystr::strip(text);
    (!text.is_empty()).then(|| text.chars().take(max).collect())
}

/// What to call a post without a title: the start of its text, or what is in it.
pub fn title_of(text: Option<&str>, media: &[PostMedia], post_id: &str) -> String {
    if let Some(line) = text.and_then(|t| t.lines().map(str::trim).find(|l| !l.is_empty())) {
        let short: String = line.chars().take(120).collect();
        return if short.len() < line.len() { format!("{}…", short.trim_end()) } else { short };
    }
    let what = match media.first().map(|m| m.kind.as_str()) {
        Some("image") => "Photo",
        Some("video") => "Video",
        Some("audio") => "Recording",
        Some(_) => "File",
        None => "Post",
    };
    format!("{what}, post {post_id}")
}

/// A time in UTC, to the second.
pub fn utc(at: OffsetDateTime) -> Option<String> {
    let at = at.checked_to_offset(time::UtcOffset::UTC)?.replace_nanosecond(0).ok()?;
    at.format(&Rfc3339).ok()
}
