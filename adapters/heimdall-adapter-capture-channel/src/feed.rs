//! RSS and Atom feeds as sites really write them: any encoding, HTML in titles, media named in five
//! ways. Pure. No DTD is read, so no entity can grow a small file into a large one.

use std::sync::LazyLock;

use heimdall_adapter_sdk::css::SelectorList;
use heimdall_adapter_sdk::html::Document;
use heimdall_adapter_sdk::pystr::{prefix, strip};
use heimdall_adapter_sdk::pyurl::urljoin;
use quick_xml::XmlVersion;
use quick_xml::events::{BytesStart, Event};
use quick_xml::reader::Reader;
use time::OffsetDateTime;
use time::format_description::well_known::{Rfc2822, Rfc3339};

use crate::post::{ChannelPost, MAX_MEDIA, MAX_TEXT, PostMedia, some_text, text_of, title_of, utc};

/// Elements nested deeper than this are left out.
const MAX_DEPTH: usize = 64;
/// The most of one entry's HTML that is read.
const MAX_HTML: usize = 200_000;
/// The most characters of an entry's id.
const MAX_ID: usize = 1000;
/// Pictures declared smaller than this are icons and counters.
const MIN_PICTURE: u32 = 100;

/// One feed, newest entry first where the entries have dates.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Feed {
    pub title: Option<String>,
    pub description: Option<String>,
    pub posts: Vec<ChannelPost>,
}

#[derive(Debug, Default)]
struct Element {
    /// As written, prefix and all: feeds use the usual prefixes (`media:`, `content:`, `dc:`, `yt:`).
    name: String,
    attrs: Vec<(String, String)>,
    /// Its own text, without that of its children.
    text: String,
    /// Its content as written, for XHTML in Atom.
    markup: Option<String>,
    children: Vec<Element>,
}

impl Element {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| strip(v)).filter(|v| !v.is_empty())
    }

    fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> {
        self.children.iter().filter(move |c| c.name == name)
    }

    fn child(&self, name: &str) -> Option<&Element> {
        self.children.iter().find(|c| c.name == name)
    }

    /// The text of the first of `names` that has any.
    fn first(&self, names: &[&str]) -> Option<&str> {
        let texts = |name| self.children.iter().filter(move |c| c.name == name).map(|c| strip(&c.text));
        names.iter().find_map(|name| texts(*name).find(|t| !t.is_empty()))
    }

    fn start(tag: &BytesStart<'_>) -> Self {
        let mut attributes = tag.attributes();
        let attrs = attributes.with_checks(false).flatten().map(|a| {
            // An entity only HTML knows leaves the value as written.
            let value = a.normalized_value(XmlVersion::Implicit1_0);
            (a.key.0.to_owned(), value.map_or_else(|_| a.value.to_string(), |v| v.into_owned()))
        });
        Self { name: tag.name().0.to_owned(), attrs: attrs.collect(), ..Self::default() }
    }
}

/// The text of a file whose encoding is in its byte order mark, its first line, or its content type.
pub fn decode(body: &[u8], content_type: Option<&str>) -> String {
    let label = |text: &str, before: &str| {
        let (_, rest) = text.split_once(before)?;
        let rest = rest.trim_start().strip_prefix('=')?.trim_start();
        let name: String = rest
            .trim_start_matches(['"', '\''])
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
            .collect();
        encoding_rs::Encoding::for_label(name.as_bytes())
    };
    let head = String::from_utf8_lossy(&body[..body.len().min(200)]).to_ascii_lowercase();
    let declared = head
        .trim_start()
        .strip_prefix("<?xml")
        .and_then(|rest| rest.split_once("?>"))
        .and_then(|(line, _)| label(line, "encoding"));
    let encoding = content_type
        .and_then(|t| label(&t.to_ascii_lowercase(), "charset"))
        .or(declared)
        .unwrap_or(encoding_rs::UTF_8);
    // The database takes no null character.
    encoding.decode(body).0.replace('\0', "")
}

/// The root element, or None when the text isn't XML at all (a web page).
fn tree(text: &str) -> Result<Option<Element>, String> {
    let mut reader = Reader::from_str(text);
    let config = reader.config_mut();
    config.check_end_names = false;
    config.allow_dangling_amp = true;
    config.allow_unmatched_ends = true;
    let broken = |at: u64| format!("the feed breaks off or isn't valid XML at byte {at}");
    let position = |at: u64| usize::try_from(at).unwrap_or(usize::MAX);
    // The open elements, each with where its content starts.
    let mut open: Vec<(Element, usize)> = Vec::new();
    let mut skipped = 0_usize;
    loop {
        let before = reader.buffer_position();
        let event = reader.read_event().map_err(|_| broken(reader.error_position()))?;
        let mut done = None;
        match event {
            Event::Start(_) if open.len() >= MAX_DEPTH => skipped += 1,
            Event::Start(tag) => {
                let element = Element::start(&tag);
                if open.is_empty() && !is_feed(&element.name) {
                    return Ok(None);
                }
                open.push((element, position(reader.buffer_position())));
            }
            Event::Empty(tag) if open.len() < MAX_DEPTH => done = Some(Element::start(&tag)),
            Event::End(_) if skipped > 0 => skipped -= 1,
            Event::End(_) => {
                done = open.pop().map(|(mut element, from)| {
                    if element.attr("type") == Some("xhtml") {
                        element.markup = text
                            .get(from..position(before))
                            .map(|markup| prefix(markup, MAX_HTML).to_owned());
                    }
                    element
                });
            }
            Event::Text(t) => {
                if let Some((element, _)) = open.last_mut() {
                    element.text.push_str(&t.xml10_content());
                }
            }
            Event::CData(t) => {
                if let Some((element, _)) = open.last_mut() {
                    element.text.push_str(&t);
                }
            }
            Event::GeneralRef(r) => {
                if let Some((element, _)) = open.last_mut() {
                    match (r.resolve_char_ref(), &*r) {
                        (Ok(Some(c)), _) => element.text.push(c),
                        (_, "lt") => element.text.push('<'),
                        (_, "gt") => element.text.push('>'),
                        (_, "amp") => element.text.push('&'),
                        (_, "quot") => element.text.push('"'),
                        (_, "apos") => element.text.push('\''),
                        (_, "nbsp") => element.text.push(' '),
                        // HTML's own: read where the text is read as HTML.
                        (_, other) => element.text.push_str(&format!("&{other};")),
                    }
                }
            }
            Event::Eof if open.is_empty() => return Ok(None),
            Event::Eof => return Err(broken(before)),
            _ => {}
        }
        if let Some(element) = done {
            match open.last_mut() {
                Some((parent, _)) => parent.children.push(element),
                None => return Ok(is_feed(&element.name).then_some(element)),
            }
        }
    }
}

fn is_feed(root: &str) -> bool {
    matches!(root.rsplit(':').next(), Some("rss" | "RDF" | "feed"))
}

fn is_web(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

fn html_text(html: &str) -> String {
    let doc = Document::parse(prefix(html, MAX_HTML));
    text_of(&doc, doc.root())
}

/// A title, which RSS says is plain text and most sites write as HTML.
fn title(element: Option<&Element>) -> Option<String> {
    let element = element?;
    let text = match (&element.markup, element.attr("type")) {
        (Some(markup), _) => html_text(markup),
        (None, Some("html")) => html_text(&element.text),
        (None, Some("text")) => element.text.clone(),
        _ if element.text.contains("</") || (element.text.contains('&') && element.text.contains(';')) => {
            html_text(&element.text)
        }
        _ => element.text.clone(),
    };
    some_text(&heimdall_adapter_sdk::pystr::collapse_space(&text), 300)
}

/// What an entry says, as HTML: the whole of it where the feed has it, else its summary.
fn content(entry: &Element) -> Option<String> {
    ["content:encoded", "content", "description", "summary"].iter().find_map(|name| {
        let element = entry.all(name).find(|c| c.markup.is_some() || !strip(&c.text).is_empty())?;
        Some(match (&element.markup, element.attr("type")) {
            (Some(markup), _) => markup.clone(),
            (None, None | Some("text")) if *name == "content" || *name == "summary" => {
                element.text.replace('&', "&amp;").replace('<', "&lt;").replace('\n', "<br>")
            }
            _ => element.text.clone(),
        })
    })
}

fn posted_at(entry: &Element) -> Option<OffsetDateTime> {
    let text = entry.first(&["pubDate", "published", "dc:date", "updated"])?;
    OffsetDateTime::parse(text, &Rfc2822).or_else(|_| OffsetDateTime::parse(text, &Rfc3339)).ok()
}

/// Atom's `<link rel="…" href="…">`, or RSS's `<link>…</link>`.
fn link(entry: &Element) -> Option<&str> {
    let alternate = entry
        .all("link")
        .find(|l| matches!(l.attr("rel"), None | Some("alternate")) && l.attr("href").is_some());
    alternate.and_then(|l| l.attr("href")).or_else(|| entry.first(&["link"]))
}

/// `image`, `video`, `audio` or `file`, from the type a feed gives or the end of the address.
fn kind_of(declared: Option<&str>, url: &str) -> &'static str {
    let declared = declared.unwrap_or_default().to_ascii_lowercase();
    for kind in ["image", "video", "audio"] {
        if declared == kind || declared.strip_prefix(kind).is_some_and(|rest| rest.starts_with('/')) {
            return kind;
        }
    }
    let path = url.split(['?', '#']).next().unwrap_or_default().to_ascii_lowercase();
    match path.rsplit_once('.').map(|(_, end)| end) {
        Some("jpg" | "jpeg" | "png" | "webp" | "gif" | "avif" | "heic") => "image",
        Some("mp4" | "m4v" | "mov" | "webm" | "mkv") => "video",
        Some("mp3" | "m4a" | "ogg" | "oga" | "opus" | "wav") => "audio",
        _ => "file",
    }
}

fn media(entry: &Element, html: Option<&str>, base: &str) -> Vec<PostMedia> {
    static SHOWN: LazyLock<SelectorList> = LazyLock::new(|| {
        #[allow(clippy::expect_used)] // a constant selector; the tests use it
        SelectorList::parse("img[src], video[src], video source[src]").expect("a valid selector")
    });
    let mut found: Vec<(&'static str, String)> = Vec::new();
    let mut add = |declared: Option<&str>, url: &str| {
        // Each is compared with those before it, so a list without an end would never be done.
        if found.len() >= MAX_MEDIA {
            return;
        }
        let url = urljoin(base, url).unwrap_or_else(|_| url.to_owned());
        if is_web(&url) && !found.iter().any(|(_, u)| *u == url) {
            found.push((kind_of(declared, &url), url));
        }
    };
    for e in entry.all("enclosure") {
        if let Some(url) = e.attr("url") {
            add(e.attr("type"), url);
        }
    }
    for e in entry.all("link").filter(|l| l.attr("rel") == Some("enclosure")) {
        if let Some(url) = e.attr("href") {
            add(e.attr("type"), url);
        }
    }
    for e in entry.all("media:content") {
        if let Some(url) = e.attr("url") {
            add(e.attr("medium").or(e.attr("type")), url);
        }
    }
    // The contents of a group are one thing in several sizes.
    for group in entry.all("media:group") {
        let mut sizes = group.all("media:content").filter(|c| c.attr("url").is_some());
        let first = sizes.next();
        let chosen = sizes.find(|c| c.attr("isDefault") == Some("true")).or(first);
        if let Some((e, url)) = chosen.and_then(|e| Some((e, e.attr("url")?))) {
            add(e.attr("medium").or(e.attr("type")), url);
        }
    }
    if let Some(html) = html {
        let doc = Document::parse(prefix(html, MAX_HTML));
        for id in doc.select(doc.root(), &SHOWN) {
            let small = |name| {
                doc.attr(id, name).and_then(|v| v.trim().parse::<u32>().ok()).is_some_and(|n| n < MIN_PICTURE)
            };
            let class = doc.attr(id, "class").unwrap_or_default();
            if small("width") || small("height") || class.contains("emoji") || class.contains("smiley") {
                continue;
            }
            if let Some(src) = doc.attr(id, "src").map(strip).filter(|s| !s.is_empty()) {
                let is_picture = matches!(&doc.nodes[id].kind, heimdall_adapter_sdk::html::Kind::Element { local, .. } if local == "img");
                add(Some(if is_picture { "image" } else { "video" }), src);
            }
        }
    }
    found.into_iter().map(|(kind, url)| PostMedia::at(kind, url)).collect()
}

fn post(entry: &Element, channel: &str, feed_title: Option<&String>, base: &str) -> Option<ChannelPost> {
    let url = link(entry).and_then(|l| urljoin(base, l).ok()).filter(|l| is_web(l));
    let video = entry.first(&["yt:videoId"]);
    let html = content(entry);
    let text = html.as_deref().map(html_text).and_then(|t| some_text(&t, MAX_TEXT));
    let (text, media) = match video {
        // The feed names a player, not a file; yt-dlp saves the video from its page.
        Some(id) => (
            entry
                .child("media:group")
                .and_then(|g| g.first(&["media:description"]))
                .and_then(|t| some_text(t, MAX_TEXT)),
            vec![PostMedia::at("video", format!("https://www.youtube.com/watch?v={id}"))],
        ),
        None => (text, media(entry, html.as_deref(), url.as_deref().unwrap_or(base))),
    };
    let at = posted_at(entry).and_then(utc);
    let named = title(entry.child("title"));
    let post_id = entry
        .first(&["guid", "id"])
        .or(entry.attr("rdf:about"))
        .map(str::to_owned)
        .or_else(|| url.clone())
        .or_else(|| Some(format!("{} {}", at.as_deref()?, named.as_deref()?)))?;
    let post_id: String = post_id.chars().take(MAX_ID).collect();
    Some(ChannelPost {
        key: format!("{channel} {post_id}"),
        channel: channel.to_owned(),
        channel_title: feed_title.cloned(),
        platform: if video.is_some() { "youtube" } else { "feed" }.to_owned(),
        url,
        posted_at: at,
        author: entry
            .child("author")
            .and_then(|a| a.first(&["name"]))
            .or_else(|| entry.first(&["dc:creator", "author"]))
            .and_then(|a| some_text(a, 300)),
        forwarded_from: None,
        title: named.unwrap_or_else(|| title_of(text.as_deref(), &media, &post_id)),
        post_id,
        text,
        media,
        evidence_sha256: None,
        new: true,
    })
}

/// Reads a feed. `Ok(None)` when the text isn't one; the error says where it is broken.
pub fn parse(text: &str, channel: &str, feed_url: &str) -> Result<Option<Feed>, String> {
    let Some(root) = tree(text)? else { return Ok(None) };
    let head = root.child("channel").unwrap_or(&root);
    // RSS 1.0 has its items beside the channel.
    let entries = head
        .all("item")
        .chain(head.all("entry"))
        .chain(root.all("item").filter(|_| root.child("channel").is_some()));
    let name = title(head.child("title"));
    let mut posts: Vec<ChannelPost> =
        entries.filter_map(|e| post(e, channel, name.as_ref(), feed_url)).collect();
    // Some feeds have the oldest first. The times are all in UTC, so their text sorts as they do.
    if posts.iter().all(|p| p.posted_at.is_some()) {
        posts.sort_by(|a, b| b.posted_at.cmp(&a.posted_at));
    }
    Ok(Some(Feed {
        title: name,
        description: head
            .first(&["description", "subtitle"])
            .and_then(|t| some_text(&html_text(t), MAX_TEXT)),
        posts,
    }))
}

/// The feed a web page names in its head.
pub fn named_in(html: &str, page_url: &str) -> Option<String> {
    static FEED: LazyLock<SelectorList> = LazyLock::new(|| {
        #[allow(clippy::expect_used)] // a constant selector; the tests use it
        SelectorList::parse(
            r#"link[rel~="alternate"][type="application/rss+xml"][href], link[rel~="alternate"][type="application/atom+xml"][href]"#,
        )
        .expect("a valid selector")
    });
    let doc = Document::parse(html);
    let href = doc.select_first(doc.root(), &FEED).and_then(|id| doc.attr(id, "href"))?;
    urljoin(page_url, strip(href)).ok()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    const AT: &str = "https://a.example/feed";

    fn feed(text: &str) -> Feed {
        parse(text, "https://a.example/", AT).unwrap().unwrap()
    }

    fn item(inner: &str) -> ChannelPost {
        feed(&format!("<rss><channel><title>A</title><item>{inner}</item></channel></rss>")).posts.remove(0)
    }

    #[test]
    fn core015_titles_written_as_html_read_as_text() {
        for (written, read) in [
            ("Ships &amp; harbours", "Ships & harbours"),
            ("The mayor&amp;#8217;s car", "The mayor’s car"),
            ("<![CDATA[<b>Fire</b> at the port]]>", "Fire at the port"),
            ("5 < 6 & 7", "5 < 6 & 7"),
            ("Caf&eacute;", "Café"),
        ] {
            let written = written.replace("5 < 6", "5 &lt; 6");
            assert_eq!(item(&format!("<guid>1</guid><title>{written}</title>")).title, read, "{written}");
        }
    }

    #[test]
    fn core015_a_post_is_named_by_its_guid_then_link_then_time_and_title() {
        assert_eq!(item("<guid>x1</guid><link>https://a.example/1</link>").key, "https://a.example/ x1");
        assert_eq!(item("<link>/1</link>").key, "https://a.example/ https://a.example/1");
        let dated = item("<title>T</title><pubDate>Tue, 22 Dec 2026 10:00:00 +0200</pubDate>");
        assert_eq!(dated.key, "https://a.example/ 2026-12-22T08:00:00Z T");
        // One that can't be told from others is left out.
        assert!(feed("<rss><channel><item><title>T</title></item></channel></rss>").posts.is_empty());
    }

    #[test]
    fn core015_media_are_found_wherever_a_feed_puts_them_each_once() {
        let post = item(
            r#"<guid>1</guid><link>https://a.example/p/1</link>
            <enclosure url="https://a.example/a.jpg" type="image/jpeg" length="1"/>
            <enclosure url="https://a.example/talk.mp3" type="audio/mpeg"/>
            <media:content url="https://a.example/b.mp4" medium="video"/>
            <media:group><media:content url="https://a.example/s.jpg"/><media:content url="https://a.example/l.jpg" isDefault="true"/></media:group>
            <content:encoded><![CDATA[<p>Text</p><img src="https://a.example/a.jpg"><img src="/c.png">
              <img src="/dot.gif" width="1" height="1"><img class="wp-smiley" src="/smile.png">
              <video><source src="d.webm"></video><img src="data:image/png;base64,AAAA">]]></content:encoded>"#,
        );
        let found: Vec<(&str, &str)> =
            post.media.iter().map(|m| (m.kind.as_str(), m.url.as_deref().unwrap())).collect();
        assert_eq!(
            found,
            [
                ("image", "https://a.example/a.jpg"),
                ("audio", "https://a.example/talk.mp3"),
                ("video", "https://a.example/b.mp4"),
                ("image", "https://a.example/l.jpg"),
                ("image", "https://a.example/c.png"),
                ("video", "https://a.example/p/d.webm"),
            ]
        );
        assert_eq!(post.text.as_deref(), Some("Text"));
    }

    #[test]
    fn an_atom_entry_with_xhtml_and_one_with_plain_text() {
        let feed = feed(
            r#"<?xml version="1.0"?><feed xmlns="http://www.w3.org/2005/Atom"><title type="text">A &lt;b&gt;</title>
            <entry><id>1</id><link rel="self" href="/self"/><link href="/1"/><updated>2026-12-22T08:00:00.5Z</updated>
              <author><name>Ann</name></author>
              <content type="xhtml"><div xmlns="http://www.w3.org/1999/xhtml"><p>One</p><p>Two <img src="/x.jpg"/></p></div></content></entry>
            <entry><id>2</id><updated>2026-12-22T09:00:00Z</updated><summary>a &lt; b</summary></entry></feed>"#,
        );
        assert_eq!(feed.title.as_deref(), Some("A <b>"));
        // The newest first, though the feed has it last.
        assert_eq!(feed.posts[0].text.as_deref(), Some("a < b"));
        let first = &feed.posts[1];
        assert_eq!(first.url.as_deref(), Some("https://a.example/1"));
        assert_eq!(first.text.as_deref(), Some("One\n\nTwo"));
        assert_eq!(first.author.as_deref(), Some("Ann"));
        assert_eq!(first.posted_at.as_deref(), Some("2026-12-22T08:00:00Z"));
        assert_eq!(first.media, [PostMedia::at("image", "https://a.example/x.jpg")]);
    }

    #[test]
    fn rss_1_has_its_items_beside_the_channel() {
        let feed = feed(
            r#"<rdf:RDF><channel rdf:about="c"><title>Old</title></channel>
            <item rdf:about="https://a.example/1"><title>One</title><dc:date>2026-12-22T08:00:00Z</dc:date></item></rdf:RDF>"#,
        );
        assert_eq!((feed.title.as_deref(), feed.posts.len()), (Some("Old"), 1));
        assert_eq!(feed.posts[0].post_id, "https://a.example/1");
    }

    #[test]
    fn a_feed_in_another_encoding_is_read() {
        let (bytes, ..) =
            encoding_rs::WINDOWS_1251.encode("<?xml version='1.0' encoding='windows-1251'?><r>Порт</r>");
        assert!(decode(&bytes, None).contains("Порт"));
        assert!(decode(&bytes, Some("text/xml; charset=\"windows-1251\"")).contains("Порт"));
        assert!(
            decode("\u{feff}<rss>Порт</rss>".as_bytes(), Some("text/xml; charset=latin1"))
                .starts_with("<rss>Порт")
        );
    }

    #[test]
    fn what_is_not_a_feed_and_what_is_broken_are_told_apart() {
        assert_eq!(parse("<!doctype html><html><p>Hi<br></html>", "c", AT), Ok(None));
        assert_eq!(parse("", "c", AT), Ok(None));
        assert!(parse("<rss><channel><item><title>cut o", "c", AT).unwrap_err().contains("breaks off"));
    }

    #[test]
    fn a_hostile_feed_neither_grows_nor_overflows() {
        let deep = format!(
            "<rss><channel><title>T</title>{}{}</channel></rss>",
            "<a>".repeat(200_000),
            "</a>".repeat(200_000)
        );
        assert_eq!(feed(&deep).title.as_deref(), Some("T"));
        let bomb = r#"<!DOCTYPE rss [<!ENTITY a "aaaaaaaaaa"><!ENTITY b "&a;&a;&a;">]><rss><channel><title>&b;</title></channel></rss>"#;
        assert_eq!(feed(bomb).title.as_deref(), Some("&b;"));
        // A hundred thousand files on one post, and content kept once per level it is nested in.
        let files: String =
            (0..100_000).map(|n| format!(r#"<enclosure url="https://a.example/{n}.jpg"/>"#)).collect();
        assert_eq!(item(&format!("<guid>1</guid>{files}")).media.len(), MAX_MEDIA);
        let nested = format!(
            r#"<feed><entry><id>1</id>{}{}{}</entry></feed>"#,
            r#"<content type="xhtml">"#.repeat(50),
            "x".repeat(MAX_HTML * 2),
            "</content>".repeat(50)
        );
        assert!(feed(&nested).posts[0].text.as_ref().is_some_and(|t| t.len() <= MAX_TEXT));
        assert_eq!(decode(b"<rss>a\0b</rss>", None), "<rss>ab</rss>");
    }

    #[test]
    fn a_page_names_its_feed() {
        let page = r#"<head><link rel="alternate" hreflang="de" href="/de"><link rel="alternate" type="application/rss+xml" href="/feed.xml"></head>"#;
        assert_eq!(named_in(page, "https://a.example/blog/").as_deref(), Some("https://a.example/feed.xml"));
        assert_eq!(named_in("<p>nothing</p>", AT), None);
    }
}
