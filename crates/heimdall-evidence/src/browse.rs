//! A case's evidence as the operator looks through it (UI-010): by search text, kind and origin, as
//! a list or grouped by where it came from.
//!
//! **A group** is one thing that came in with everything made from it: an upload with its crops,
//! frames and text, or what one run fetched from one address (a page capture's screenshot, page,
//! WARC, headers and manifest; a video and its info JSON) with what was made from those. It is
//! worked out on each read from `derived_from_sha256`, `run_id` and `source_url`; nothing is stored.
//! The same bytes are one item per case (05 §2), so a file that a second capture of a page found
//! unchanged stays with the first one.

use std::collections::{BTreeSet, HashMap, HashSet};

use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::service::{EvidenceError, EvidenceItem, ItemRow};
use crate::thumbnail::KEYFRAME_OP;

/// What an item is, for the operator: a coarser cut than its media type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Image,
    Video,
    Audio,
    /// HTML.
    Page,
    /// Text without a layout: OCR results, transcripts, notes, CSV.
    Text,
    /// PDF and office files.
    Document,
    /// The rest: JSON answers, WARC files, ZIPs, time-stamp tokens.
    Other,
}

impl Kind {
    pub const NAMES: [&str; 7] = ["image", "video", "audio", "page", "text", "document", "other"];

    pub fn of(mime: &str) -> Self {
        const OFFICE: [&str; 3] = ["vnd.ms-", "vnd.openxmlformats-officedocument", "vnd.oasis.opendocument"];
        let (family, name) = mime.split_once('/').unwrap_or((mime, ""));
        match (family, name) {
            ("image", _) => Self::Image,
            ("video", _) => Self::Video,
            ("audio", _) => Self::Audio,
            ("text", "html") | ("application", "xhtml+xml") => Self::Page,
            ("text", "rtf") | ("application", "pdf" | "rtf" | "msword" | "epub+zip") => Self::Document,
            ("application", n) if OFFICE.iter().any(|p| n.starts_with(p)) => Self::Document,
            ("text", _) => Self::Text,
            _ => Self::Other,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Page => "page",
            Self::Text => "text",
            Self::Document => "document",
            Self::Other => "other",
        }
    }
}

/// What the operator is looking for. The default leaves everything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    /// Words in an item's text (web-search syntax, as in the global search), or a part of its name
    /// or address, or the first eight or more digits of its hash.
    pub text: Option<String>,
    /// Any of [`Kind::NAMES`].
    pub kinds: Option<Vec<String>>,
    /// Any of [`crate::service::ORIGINS`].
    pub origins: Option<Vec<String>>,
}

impl Filter {
    /// The media types in the case that are of the wanted kinds; `None` when any kind will do.
    async fn mimes(
        &self,
        conn: &mut PgConnection,
        case_id: &str,
    ) -> Result<Option<Vec<String>>, sqlx::Error> {
        let Some(kinds) = &self.kinds else { return Ok(None) };
        let mut mimes = sqlx::query_scalar!(
            "SELECT DISTINCT mime FROM evidence.item WHERE case_id = $1 AND deleted_at IS NULL",
            case_id
        )
        .fetch_all(conn)
        .await?;
        mimes.retain(|m| kinds.iter().any(|k| k == Kind::of(m).as_str()));
        Ok(Some(mimes))
    }
}

/// The case's live items that `filter` leaves, newest first, `limit` of them, after the `before` key
/// (`(captured_at, sha256)`) when given.
pub async fn list_matching(
    conn: &mut PgConnection,
    case_id: &str,
    filter: &Filter,
    limit: i64,
    before: Option<(OffsetDateTime, &str)>,
) -> Result<Vec<EvidenceItem>, EvidenceError> {
    let (before_at, before_sha) = before.map_or((None, None), |(at, s)| (Some(at), Some(s)));
    let mimes = filter.mimes(conn, case_id).await?;
    let rows = sqlx::query_as!(
        ItemRow,
        "SELECT sha256, case_id, size, mime, original_name, captured_at, source_url, origin, adapter, \
         adapter_version, run_id, derived_from_sha256, transform, phash::text AS phash_bits, \
         archive_urls, deleted_at, tombstone_reason \
         FROM evidence.item WHERE case_id = $1 AND deleted_at IS NULL \
         AND ($2::timestamptz IS NULL OR (captured_at, sha256) < ($2, $3::varchar)) \
         AND ($5::text IS NULL \
              OR text_extracted @@ (websearch_to_tsquery('english'::regconfig, $5) || websearch_to_tsquery('simple'::regconfig, $5)) \
              OR strpos(lower(original_name), lower($5)) > 0 OR strpos(lower(source_url), lower($5)) > 0 \
              OR (length($5) >= 8 AND starts_with(sha256, lower($5)))) \
         AND ($6::text[] IS NULL OR mime = ANY($6)) \
         AND ($7::text[] IS NULL OR origin = ANY($7)) \
         ORDER BY captured_at DESC, sha256 DESC LIMIT $4",
        case_id,
        before_at,
        before_sha,
        limit,
        filter.text,
        mimes.as_deref(),
        filter.origins.as_deref(),
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows.into_iter().map(EvidenceItem::from).collect())
}

/// An item inside a group, with what a tile shows of it.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub item: EvidenceItem,
    pub kind: Kind,
    /// Whether it can be shown as a small picture ([`crate::thumbnail`]).
    pub thumbnail: bool,
    /// Whether it is one of those the filter was looking for; the others came with it.
    pub matches: bool,
    /// The characters of its stored text; 0 when it has none.
    pub text_length: i64,
    /// The first [`EXCERPT_CHARS`] of them.
    pub excerpt: Option<String>,
}

/// One thing that came in, with everything made from it.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    /// The hash of the first item that came in, deleted or not. It stays the same for good.
    pub id: String,
    /// When that was.
    pub captured_at: OffsetDateTime,
    /// The first item itself, deleted or not; `None` when the case has no record of it.
    pub first: Option<EvidenceItem>,
    /// Nothing is left of what came in; the entries were made from it.
    pub source_deleted: bool,
    /// What came in, then what was made from it, each oldest first.
    pub entries: Vec<Entry>,
}

/// One page of groups.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupPage {
    pub groups: Vec<Group>,
    /// How many groups the filter leaves, on all pages.
    pub total: usize,
    pub more: bool,
}

/// A page ends early once it holds this many items; it always holds one whole group.
pub const PAGE_ITEMS: usize = 400;
pub const EXCERPT_CHARS: i32 = 300;

/// What grouping needs to know of an item.
#[derive(Debug, Clone)]
struct Link {
    sha256: String,
    parent: Option<String>,
    run_id: Option<String>,
    source_url: Option<String>,
    captured_at: OffsetDateTime,
    live: bool,
    matches: bool,
}

/// A group before its items are read.
#[derive(Debug, PartialEq, Eq)]
struct Outline {
    id: String,
    captured_at: OffsetDateTime,
    /// What came in, by hash: deleted ones included.
    sources: BTreeSet<String>,
    live: Vec<String>,
    source_deleted: bool,
    matches: bool,
}

/// A case's evidence in groups, the one that came in last first. A group is on a page when one of
/// its items passes the filter, and then it is there with all its items. `before` is the key
/// `(captured_at, id)` of the last group of the page before.
pub async fn list_groups(
    conn: &mut PgConnection,
    case_id: &str,
    filter: &Filter,
    limit: usize,
    before: Option<(OffsetDateTime, &str)>,
) -> Result<GroupPage, EvidenceError> {
    let mimes = filter.mimes(conn, case_id).await?;
    let links = sqlx::query_as!(
        Link,
        r#"SELECT sha256, derived_from_sha256 AS parent, run_id, source_url, captured_at,
             deleted_at IS NULL AS "live!",
             coalesce(deleted_at IS NULL
               AND ($2::text IS NULL
                    OR text_extracted @@ (websearch_to_tsquery('english'::regconfig, $2) || websearch_to_tsquery('simple'::regconfig, $2))
                    OR strpos(lower(original_name), lower($2)) > 0 OR strpos(lower(source_url), lower($2)) > 0
                    OR (length($2) >= 8 AND starts_with(sha256, lower($2))))
               AND ($3::text[] IS NULL OR mime = ANY($3))
               AND ($4::text[] IS NULL OR origin = ANY($4)), false) AS "matches!"
           FROM evidence.item WHERE case_id = $1"#,
        case_id,
        filter.text,
        mimes.as_deref(),
        filter.origins.as_deref(),
    )
    .fetch_all(&mut *conn)
    .await?;
    let matching: HashSet<String> = links.iter().filter(|l| l.matches).map(|l| l.sha256.clone()).collect();
    let mut outlines = outline(&links);
    drop(links);
    outlines.retain(|g| g.matches);
    let total = outlines.len();
    outlines.sort_by(|a, b| (b.captured_at, &b.id).cmp(&(a.captured_at, &a.id)));
    let rest: Vec<Outline> = outlines
        .into_iter()
        .skip_while(|g| before.is_some_and(|key| (g.captured_at, g.id.as_str()) >= key))
        .collect();
    let taken = page_length(rest.iter().map(|g| g.live.len()), limit);
    let more = taken < rest.len();
    let page: Vec<Outline> = rest.into_iter().take(taken).collect();

    let wanted: Vec<String> =
        page.iter().flat_map(|g| g.live.iter().chain(std::iter::once(&g.id))).cloned().collect();
    let mut items = read_items(conn, case_id, &wanted).await?;
    let groups = page.into_iter().map(|g| fill(g, &mut items, &matching)).collect();
    Ok(GroupPage { groups, total, more })
}

/// How many groups of these sizes fit on a page.
fn page_length(sizes: impl Iterator<Item = usize>, limit: usize) -> usize {
    let mut held = 0;
    sizes
        .take(limit)
        .enumerate()
        .take_while(|(i, size)| {
            held += size;
            *i == 0 || held <= PAGE_ITEMS
        })
        .count()
}

/// The item at the start of a chain of derived items. A parent the case has no record of is a start
/// as well. Items that name each other in a circle share the smallest hash among them.
fn start_of<'a>(sha256: &'a str, by_hash: &HashMap<&'a str, &'a Link>) -> &'a str {
    let mut at = sha256;
    let mut path: Vec<&str> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    while seen.insert(at) {
        path.push(at);
        match by_hash.get(at).and_then(|l| l.parent.as_deref()) {
            Some(parent) => at = parent,
            None => return at,
        }
    }
    let circle = path.iter().position(|p| *p == at).unwrap_or(0);
    path[circle..].iter().min().copied().unwrap_or(at)
}

/// Groups all items of a case.
fn outline(links: &[Link]) -> Vec<Outline> {
    /// What the starts of one group share.
    #[derive(PartialEq, Eq, Hash)]
    enum Key<'a> {
        Fetched { run_id: &'a str, source_url: &'a str },
        Item(&'a str),
    }
    let by_hash: HashMap<&str, &Link> = links.iter().map(|l| (l.sha256.as_str(), l)).collect();
    let mut groups: HashMap<Key<'_>, Vec<(&str, &Link)>> = HashMap::new();
    for link in links {
        let start = start_of(&link.sha256, &by_hash);
        let key = match by_hash.get(start) {
            Some(Link { run_id: Some(run_id), source_url: Some(source_url), .. }) => {
                Key::Fetched { run_id, source_url }
            }
            _ => Key::Item(start),
        };
        groups.entry(key).or_default().push((start, link));
    }
    groups
        .into_values()
        .filter_map(|members| {
            let sources: BTreeSet<String> = members.iter().map(|(start, _)| (*start).to_owned()).collect();
            let came_in = |l: &Link| sources.contains(&l.sha256);
            // Without a record of what came in, the first thing made from it says when.
            let first = members
                .iter()
                .map(|(start, l)| {
                    (!came_in(l), l.captured_at, if came_in(l) { l.sha256.as_str() } else { *start })
                })
                .min()?;
            Some(Outline {
                id: first.2.to_owned(),
                captured_at: first.1,
                live: members.iter().filter(|(_, l)| l.live).map(|(_, l)| l.sha256.clone()).collect(),
                source_deleted: !members.iter().any(|(_, l)| l.live && came_in(l)),
                matches: members.iter().any(|(_, l)| l.matches),
                sources,
            })
        })
        .collect()
}

struct Read {
    item: EvidenceItem,
    text_length: i64,
    excerpt: Option<String>,
}

async fn read_items(
    conn: &mut PgConnection,
    case_id: &str,
    hashes: &[String],
) -> Result<HashMap<String, Read>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT sha256, case_id, size, mime, original_name, captured_at, source_url, origin, adapter,
             adapter_version, run_id, derived_from_sha256, transform, phash::text AS phash_bits,
             archive_urls, deleted_at, tombstone_reason,
             coalesce(length(text_content), 0) AS "text_length!", left(text_content, $3) AS excerpt
           FROM evidence.item WHERE case_id = $1 AND sha256 = ANY($2)"#,
        case_id,
        hashes,
        EXCERPT_CHARS,
    )
    .fetch_all(conn)
    .await?;
    let read = rows.into_iter().map(|r| {
        let item = EvidenceItem::from(ItemRow {
            sha256: r.sha256,
            case_id: r.case_id,
            size: r.size,
            mime: r.mime,
            original_name: r.original_name,
            captured_at: r.captured_at,
            source_url: r.source_url,
            origin: r.origin,
            adapter: r.adapter,
            adapter_version: r.adapter_version,
            run_id: r.run_id,
            derived_from_sha256: r.derived_from_sha256,
            transform: r.transform,
            phash_bits: r.phash_bits,
            archive_urls: r.archive_urls,
            deleted_at: r.deleted_at,
            tombstone_reason: r.tombstone_reason,
        });
        let read =
            Read { text_length: r.text_length.into(), excerpt: r.excerpt.filter(|t| !t.is_empty()), item };
        (read.item.sha256.clone(), read)
    });
    Ok(read.collect())
}

/// An outline with its items. One deleted since the outline was read is left out.
fn fill(outline: Outline, items: &mut HashMap<String, Read>, matching: &HashSet<String>) -> Group {
    let first = items.get(&outline.id).map(|r| r.item.clone());
    let mut read: Vec<Read> = outline.live.iter().filter_map(|sha| items.remove(sha)).collect();
    read.retain(|r| r.item.deleted_at.is_none());
    let framed: HashSet<String> = read
        .iter()
        .filter(|r| r.item.phash.is_some())
        .filter(|r| r.item.transform.as_ref().is_some_and(|t| t["op"] == KEYFRAME_OP))
        .filter_map(|r| r.item.derived_from_sha256.clone())
        .collect();
    let mut entries: Vec<Entry> = read
        .into_iter()
        .map(|Read { item, text_length, excerpt }| {
            let kind = Kind::of(&item.mime);
            let thumbnail = match kind {
                Kind::Image => item.phash.is_some(),
                Kind::Video => framed.contains(&item.sha256),
                _ => false,
            };
            Entry { kind, thumbnail, matches: matching.contains(&item.sha256), text_length, excerpt, item }
        })
        .collect();
    entries.sort_by(|a, b| {
        let key = |e: &Entry| (!outline.sources.contains(&e.item.sha256), e.item.captured_at);
        key(a).cmp(&key(b)).then_with(|| a.item.sha256.cmp(&b.item.sha256))
    });
    Group {
        id: outline.id,
        captured_at: outline.captured_at,
        first,
        source_deleted: outline.source_deleted,
        entries,
    }
}

/// A part of an item's stored text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextPart {
    pub case_id: String,
    pub mime: String,
    /// The characters of the whole text; 0 when the item has none.
    pub length: i64,
    pub text: String,
}

/// `limit` characters from `offset` on of a live item's `text_content`, in the given case or in any.
/// The text is the one search and the AI tools read, and a character is a Unicode code point, so the
/// offsets of a proposal's passage (AI-002) count in it.
pub async fn text_part(
    conn: &mut PgConnection,
    sha256: &str,
    case_id: Option<&str>,
    offset: i32,
    limit: i32,
) -> Result<Option<TextPart>, sqlx::Error> {
    sqlx::query_as!(
        TextPart,
        r#"SELECT case_id, mime, coalesce(length(text_content), 0)::bigint AS "length!",
             coalesce(substr(text_content, $3 + 1, $4), '') AS "text!"
           FROM evidence.item
           WHERE sha256 = $1 AND deleted_at IS NULL AND ($2::varchar IS NULL OR case_id = $2)
           ORDER BY case_id LIMIT 1"#,
        sha256,
        case_id,
        offset,
        limit,
    )
    .fetch_optional(conn)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(sha: &str, parent: Option<&str>, at: i64) -> Link {
        Link {
            sha256: sha.into(),
            parent: parent.map(Into::into),
            run_id: None,
            source_url: None,
            captured_at: OffsetDateTime::from_unix_timestamp(at).unwrap_or(OffsetDateTime::UNIX_EPOCH),
            live: true,
            matches: true,
        }
    }

    fn fetched(sha: &str, run: &str, url: &str, at: i64) -> Link {
        Link { run_id: Some(run.into()), source_url: Some(url.into()), ..link(sha, None, at) }
    }

    /// `id: live items`, sorted.
    fn shape(links: &[Link]) -> Vec<(String, Vec<String>)> {
        let mut out: Vec<_> = outline(links)
            .into_iter()
            .map(|mut g| {
                g.live.sort();
                (g.id, g.live)
            })
            .collect();
        out.sort();
        out
    }

    fn group(id: &str, live: &[&str]) -> (String, Vec<String>) {
        (id.into(), live.iter().map(|s| (*s).to_owned()).collect())
    }

    #[test]
    fn ui010_kinds_of_media_types() {
        for (mime, kind) in [
            ("image/svg+xml", "image"),
            ("video/mp4", "video"),
            ("audio/ogg", "audio"),
            ("text/html", "page"),
            ("application/xhtml+xml", "page"),
            ("text/vtt", "text"),
            ("text/csv", "text"),
            ("text/rtf", "document"),
            ("application/pdf", "document"),
            ("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", "document"),
            ("application/vnd.ms-excel", "document"),
            ("application/vnd.tcpdump.pcap", "other"),
            ("application/json", "other"),
            ("", "other"),
        ] {
            assert_eq!(Kind::of(mime).as_str(), kind, "{mime}");
            assert!(Kind::NAMES.contains(&kind));
        }
    }

    #[test]
    fn ui010_a_chain_is_one_group_and_one_fetch_is_one_group() {
        let links = [
            link("up", None, 1),
            link("crop", Some("up"), 5),
            link("ocr", Some("crop"), 6),
            fetched("shot", "r1", "https://a/", 2),
            fetched("page", "r1", "https://a/", 3),
            link("words", Some("page"), 4),
            // The same run, another address; the same address, another run.
            fetched("post", "r1", "https://b/", 3),
            fetched("again", "r2", "https://a/", 9),
        ];
        let want = [
            group("again", &["again"]),
            group("post", &["post"]),
            group("shot", &["page", "shot", "words"]),
            group("up", &["crop", "ocr", "up"]),
        ];
        assert_eq!(shape(&links), want);
    }

    #[test]
    fn ui010_a_deleted_or_unknown_original_still_holds_its_group_together() {
        let mut gone = link("up", None, 1);
        gone.live = false;
        gone.matches = false;
        let links = [gone, link("a", Some("up"), 2), link("b", Some("up"), 3), link("c", Some("never"), 4)];
        assert_eq!(shape(&links), [group("never", &["c"]), group("up", &["a", "b"])]);
        assert!(outline(&links).iter().all(|g| g.source_deleted));
        assert_eq!(outline(&links).iter().map(|g| g.captured_at.unix_timestamp()).max(), Some(4));
    }

    #[test]
    fn ui010_a_circle_of_items_ends() {
        let links = [
            link("b", Some("a"), 1),
            link("a", Some("b"), 2),
            link("c", Some("b"), 3),
            link("s", Some("s"), 4),
        ];
        assert_eq!(shape(&links), [group("a", &["a", "b", "c"]), group("s", &["s"])]);
    }

    #[test]
    fn ui010_a_page_holds_whole_groups_and_at_least_one() {
        assert_eq!(page_length([1, 1, 1].into_iter(), 2), 2);
        assert_eq!(page_length([PAGE_ITEMS * 3, 1].into_iter(), 10), 1);
        assert_eq!(page_length([1, PAGE_ITEMS, 1].into_iter(), 10), 1);
        assert_eq!(page_length([1, PAGE_ITEMS - 1, 1].into_iter(), 10), 2);
        assert_eq!(page_length([].into_iter(), 10), 0);
    }
}
