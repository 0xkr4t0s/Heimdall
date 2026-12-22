//! Telegram's web preview of a public channel, `t.me/s/<name>`: about twenty posts a page, oldest
//! first, and older ones with `?before=<post number>`. Pure.

use std::sync::LazyLock;

use heimdall_adapter_sdk::css::SelectorList;
use heimdall_adapter_sdk::html::Document;
use heimdall_adapter_sdk::pyurl::urljoin;
use regex::Regex;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::post::{ChannelPost, MAX_MEDIA, MAX_TEXT, PostMedia, some_text, text_of, title_of, utc};

const TOO_BIG: &str = "Telegram shows it only in its app";
/// The preview often says that a post was forwarded and leaves the name empty.
const UNNAMED: &str = "a source Telegram doesn't name";

/// One page of the preview.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Page {
    pub title: Option<String>,
    pub description: Option<String>,
    /// As on the page, oldest first.
    pub posts: Vec<ChannelPost>,
    /// The lowest and highest post number on the page, service messages included.
    pub lowest: Option<u64>,
    pub highest: Option<u64>,
    /// There are older posts than these.
    pub more: bool,
}

macro_rules! selectors {
    ($($name:ident = $text:literal;)*) => {
        $(static $name: LazyLock<SelectorList> = LazyLock::new(|| {
            #[allow(clippy::expect_used)] // a constant selector; the tests use each one
            SelectorList::parse($text).expect($text)
        });)*
    };
}

selectors! {
    MESSAGE = ".tgme_widget_message[data-post]";
    CHANNEL_INFO = ".tgme_channel_info, .tgme_channel_history";
    CHANNEL_TITLE = ".tgme_channel_info_header_title";
    CHANNEL_DESCRIPTION = ".tgme_channel_info_description";
    MORE = "a.tme_messages_more[data-before]";
    // The quoted post of a reply has the same class without the js- one.
    TEXT = ".tgme_widget_message_text.js-message_text";
    TIME = ".tgme_widget_message_date time[datetime]";
    AUTHOR = ".tgme_widget_message_from_author";
    OWNER = ".tgme_widget_message_owner_name";
    FORWARDED = ".tgme_widget_message_forwarded_from_name";
    MEDIA = ".tgme_widget_message_photo_wrap, .tgme_widget_message_video_player, .tgme_widget_message_roundvideo_player, .tgme_widget_message_voice_player, .tgme_widget_message_document_wrap";
    PLAYED = "video[src], audio[src]";
    UNSUPPORTED = ".message_media_not_supported";
    // Around the text of a post with custom emoji, next to a notice for browsers that can't draw them.
    // The post is shown in full.
    SHOWN = ".media_supported_cont";
}

fn has_class(doc: &Document, id: usize, class: &str) -> bool {
    doc.attr(id, "class").is_some_and(|all| all.split_ascii_whitespace().any(|c| c == class))
}

/// The address in `background-image:url('…')`.
fn background(style: &str) -> Option<&str> {
    static URL: LazyLock<Regex> = LazyLock::new(|| {
        #[allow(clippy::expect_used)] // a constant pattern
        Regex::new(r#"background-image\s*:\s*url\(\s*['"]?([^'")]+)"#).expect("a valid pattern")
    });
    URL.captures(style).and_then(|c| c.get(1)).map(|m| m.as_str().trim())
}

fn media(doc: &Document, message: usize, page_url: &str) -> Vec<PostMedia> {
    let absolute = |url: &str| urljoin(page_url, url).unwrap_or_else(|_| url.to_owned());
    let mut out: Vec<PostMedia> = Vec::new();
    for id in doc.select(message, &MEDIA) {
        let played = || {
            doc.select_first(id, &PLAYED)
                .and_then(|v| doc.attr(v, "src"))
                .filter(|src| !src.trim().is_empty())
        };
        let found = if has_class(doc, id, "tgme_widget_message_photo_wrap") {
            match doc.attr(id, "style").and_then(background) {
                Some(url) => PostMedia::at("image", absolute(url)),
                None => PostMedia::missing("image", TOO_BIG),
            }
        } else if has_class(doc, id, "tgme_widget_message_document_wrap") {
            PostMedia::missing("file", TOO_BIG)
        } else {
            let kind = if has_class(doc, id, "tgme_widget_message_voice_player") { "audio" } else { "video" };
            played()
                .map_or_else(|| PostMedia::missing(kind, TOO_BIG), |src| PostMedia::at(kind, absolute(src)))
        };
        if found.url.is_none() || !out.iter().any(|m| m.url == found.url) {
            out.push(found);
        }
    }
    if out.is_empty()
        && doc.select_first(message, &UNSUPPORTED).is_some()
        && doc.select_first(message, &SHOWN).is_none()
    {
        out.push(PostMedia::missing("file", TOO_BIG));
    }
    out.truncate(MAX_MEDIA);
    out
}

/// Reads a page. `None` when it isn't a channel's preview.
pub fn parse(html: &str, channel: &str, page_url: &str) -> Option<Page> {
    let doc = Document::parse(html);
    let root = doc.root();
    let messages = doc.select(root, &MESSAGE);
    if messages.is_empty() && doc.select_first(root, &CHANNEL_INFO).is_none() {
        return None;
    }
    let line = |id: usize| some_text(&text_of(&doc, id).replace('\n', " "), 300);
    let first = |from: usize, selector: &SelectorList| doc.select_first(from, selector).and_then(line);
    let mut page = Page {
        title: first(root, &CHANNEL_TITLE).or_else(|| first(root, &OWNER)),
        description: doc
            .select_first(root, &CHANNEL_DESCRIPTION)
            .and_then(|id| some_text(&text_of(&doc, id), MAX_TEXT)),
        more: doc.select_first(root, &MORE).is_some(),
        ..Page::default()
    };
    for id in messages {
        // "durov/272", the name as the channel writes it.
        let Some((name, number)) = doc.attr(id, "data-post").and_then(|p| p.rsplit_once('/')) else {
            continue;
        };
        let Ok(number) = number.parse::<u64>() else { continue };
        page.lowest = Some(page.lowest.map_or(number, |n| n.min(number)));
        page.highest = Some(page.highest.map_or(number, |n| n.max(number)));
        // "Channel created", "photo updated".
        if has_class(&doc, id, "service_message") {
            continue;
        }
        let text = doc.select_first(id, &TEXT).and_then(|t| some_text(&text_of(&doc, t), MAX_TEXT));
        let media = media(&doc, id, page_url);
        let posted_at = doc
            .select_first(id, &TIME)
            .and_then(|t| doc.attr(t, "datetime"))
            .and_then(|t| OffsetDateTime::parse(t.trim(), &Rfc3339).ok())
            .and_then(utc);
        let post_id = number.to_string();
        page.posts.push(ChannelPost {
            key: format!("{channel}/{number}"),
            channel: channel.to_owned(),
            channel_title: page.title.clone(),
            platform: "telegram".to_owned(),
            url: Some(format!("https://t.me/{name}/{number}")),
            posted_at,
            author: first(id, &AUTHOR),
            forwarded_from: doc
                .select_first(id, &FORWARDED)
                .map(|from| line(from).unwrap_or_else(|| UNNAMED.to_owned())),
            title: title_of(text.as_deref(), &media, &post_id),
            post_id,
            text,
            media,
            evidence_sha256: None,
            new: true,
        });
    }
    Some(page)
}
