//! The first-uploader finder (INV-010, 03 §9): the copies of an image or video that the case knows,
//! ranked by the earliest date somebody other than the poster vouches for, and the account that
//! posted each. Computed on each call from what engines and `media_ingest` stored; reads only.
//!
//! **Copies** are the pages where a reverse search found the picture (every page of a fused group
//! that holds an exact match, or whose thumbnail has the searched picture's pHash), the page the item
//! was downloaded from, and the pages of other downloads that look the same. One post is one copy,
//! however its address is written.
//!
//! **Dates**: a platform's own time of the post, the time in a post's number ([`crate::post`]) and an
//! engine's crawl date are verified. A date that only the page states is not, and ranks after them.

use std::collections::{BTreeMap, HashMap, HashSet};

use heimdall_core::config::FusionSettings;
use heimdall_core::timeutil::utcnow;
use heimdall_ftm::normalize::{canonical_url, username};
use heimdall_geoint_types::datetime::PyDateTime;
use heimdall_graph::routes::output::{opt_time, pydantic_time, time as iso_time};
use serde::Serialize;
use serde_json::Value;
use sqlx::PgConnection;
use time::{Date, Duration, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

use crate::fuse::{Thumb, fuse};
use crate::hits::{HIT_KIND, RevImgHit};
use crate::post::{self, Post};
use crate::store::{live_evidence_of, thumbnails};
use crate::url::domain_of;

/// `media_ingest`'s result.
pub const MEDIA_KIND: &str = "MediaItem";
/// Engines whose date is when their crawler saw the picture, not a date on the page.
pub const CRAWL_DATED: [&str; 1] = ["tineye"];
/// yt-dlp's extractors for pages it has no platform support for: date and name are the page's own.
pub const NO_PLATFORM: [&str; 2] = ["generic", "html5"];
/// `media_ingest`'s platform for a plain link to a file.
pub const DIRECT: &str = "direct";

/// Clocks on earth run from UTC-12 to UTC+14, so a day without a zone is this much wider.
const EASTMOST: Duration = Duration::hours(14);
const WESTMOST: Duration = Duration::hours(12);
/// The pHash of a picture sets about half of its 64 bits. A flat one (a black frame) sets hardly any,
/// and looks like every other flat one.
const FLAT_BITS: u32 = 8;

/// How the case knows that a copy is one. Best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Match {
    /// The case's file was downloaded there.
    SameFile,
    /// A search engine calls it an exact match.
    Exact,
    /// Its pHash is within `fusion.phash_max_distance`.
    LooksSame,
}

/// Where a copy's date comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DateKind {
    /// The platform's time of the post.
    Platform,
    /// The time in the post's number.
    PostId,
    /// When a search engine's crawler found the picture there.
    Crawl,
    /// The page's own word.
    Page,
}

impl DateKind {
    /// Somebody other than the poster or the page vouches for it.
    pub const fn verified(self) -> bool {
        !matches!(self, Self::Page)
    }

    /// It is when the copy was posted, not only a time by which it was there.
    pub const fn posted(self) -> bool {
        matches!(self, Self::Platform | Self::PostId)
    }
}

/// The run and the evidence something was read from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Origin {
    /// The run result; its id.
    pub result_id: String,
    pub adapter: String,
    pub run_id: String,
    pub job_id: String,
    /// Live evidence of the case.
    pub evidence_sha256: Option<String>,
    /// It had evidence that was since deleted.
    pub evidence_deleted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CopyDate {
    pub kind: DateKind,
    pub verified: bool,
    /// As the source gives it.
    pub stated: String,
    /// The first and last moment it can mean; `None` when the copy can be older than the date.
    #[serde(serialize_with = "opt_time")]
    pub from: Option<OffsetDateTime>,
    #[serde(serialize_with = "iso_time")]
    pub until: OffsetDateTime,
    #[serde(flatten)]
    pub origin: Origin,
}

/// Who posted a copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Account {
    /// The platform.
    pub service: String,
    pub username: String,
    /// The name it shows.
    pub name: Option<String>,
    pub url: Option<String>,
    /// The platform names it as the poster; otherwise only the post's address does.
    pub confirmed: bool,
    #[serde(flatten)]
    pub origin: Origin,
    /// Its `UserAccount` in the case's graph.
    pub entity_id: Option<String>,
    /// That entity is linked to the media.
    pub linked: bool,
}

/// One place where the media was posted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MediaCopy {
    /// Stable while the copy is known: `<platform>:<post>`, else the canonical URL.
    pub key: String,
    pub url: String,
    pub title: Option<String>,
    pub domain: Option<String>,
    /// As the engine lists it; served by `GET /thumbs`.
    pub thumb_url: Option<String>,
    #[serde(rename = "match")]
    pub matched: Match,
    pub engines: Vec<String>,
    /// The case's download of it.
    pub media_sha256: Option<String>,
    /// The one it is ranked by, the rest after it.
    pub dates: Vec<CopyDate>,
    pub account: Option<Account>,
    /// It ranks after the first copy, but one of its dates leaves room for it to be older.
    pub may_be_earlier: bool,
    #[serde(skip)]
    best_rank: i64,
}

impl MediaCopy {
    /// The verified time of the post, if that is what it is ranked by.
    pub fn posted(&self) -> Option<&CopyDate> {
        self.dates.first().filter(|d| d.kind.posted())
    }
}

/// An image or video of the case.
struct Item {
    mime: String,
    name: Option<String>,
    derived_from: Option<String>,
    deleted: bool,
    phash: Option<u64>,
}

struct Hit {
    hit: RevImgHit,
    origin: Origin,
}

struct Download {
    item: Value,
    media: String,
    url: String,
    origin: Origin,
}

/// Everything the case holds about copies, read once for any number of its media items.
pub struct CaseCopies {
    items: HashMap<String, Item>,
    /// By the original that was searched for.
    hits: HashMap<String, Vec<Hit>>,
    downloads: Vec<Download>,
    /// By the key of the page and of the address that was given.
    downloads_at: HashMap<String, Vec<usize>>,
    looks: Option<(FusionSettings, HashMap<String, Thumb>)>,
    now: OffsetDateTime,
}

impl CaseCopies {
    /// Without `looks`, only exact matches and the case's own downloads are copies, and pictures
    /// that merely look the same are left out.
    pub async fn read(
        conn: &mut PgConnection,
        case_id: &str,
        looks: Option<&FusionSettings>,
    ) -> Result<Self, sqlx::Error> {
        let items: HashMap<String, Item> = sqlx::query!(
            "SELECT sha256, mime, original_name, derived_from_sha256, deleted_at, phash::text AS phash_bits \
             FROM evidence.item WHERE case_id = $1 AND (mime LIKE 'image/%' OR mime LIKE 'video/%')",
            case_id
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|r| {
            let phash = r.phash_bits.and_then(|bits| u64::from_str_radix(&bits, 2).ok()).filter(not_flat);
            let item = Item {
                mime: r.mime,
                name: r.original_name,
                derived_from: r.derived_from_sha256,
                deleted: r.deleted_at.is_some(),
                phash,
            };
            (r.sha256, item)
        })
        .collect();

        let rows = sqlx::query!(
            "SELECT r.id, r.payload, r.run_id, a.adapter, a.job_id FROM jobs.run_result r \
             JOIN jobs.adapter_run a ON a.id = r.run_id \
             JOIN jobs.job j ON j.id = a.job_id \
             WHERE j.case_id = $1 AND r.kind = $2 AND ($3 OR r.payload ->> 'match_type' = 'exact') \
             ORDER BY r.id",
            case_id,
            HIT_KIND,
            looks.is_some(),
        )
        .fetch_all(&mut *conn)
        .await?;
        let mut hits: HashMap<String, Vec<Hit>> = HashMap::new();
        for r in rows {
            let Ok(hit) = RevImgHit::validate(&r.payload) else { continue };
            let Some(media) = original(&items, &hit.frame_sha256).map(str::to_owned) else { continue };
            let origin = Origin {
                evidence_sha256: hit.evidence_sha256().map(str::to_owned),
                evidence_deleted: false,
                result_id: r.id,
                adapter: r.adapter,
                run_id: r.run_id,
                job_id: r.job_id,
            };
            hits.entry(media).or_default().push(Hit { hit, origin });
        }

        // The newest download of each file per page.
        let mut downloads: Vec<Download> = sqlx::query!(
            r#"SELECT DISTINCT ON (r.payload ->> 'media_sha256', url)
                      r.id, r.payload ->> 'media_sha256' AS "media!", r.payload, r.run_id, a.adapter, a.job_id,
                      coalesce(r.payload ->> 'webpage_url', r.payload ->> 'source_url') AS url
               FROM jobs.run_result r
               JOIN jobs.adapter_run a ON a.id = r.run_id
               JOIN jobs.job j ON j.id = a.job_id
               WHERE j.case_id = $1 AND r.kind = $2 AND r.payload ->> 'media_sha256' IS NOT NULL
                 AND coalesce(r.payload ->> 'webpage_url', r.payload ->> 'source_url') IS NOT NULL
               ORDER BY r.payload ->> 'media_sha256', url, r.id DESC"#,
            case_id,
            MEDIA_KIND,
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .filter_map(|r| Some(Download {
            origin: Origin {
                evidence_sha256: text(&r.payload, "metadata_sha256").map(str::to_owned),
                evidence_deleted: false,
                result_id: r.id,
                adapter: r.adapter,
                run_id: r.run_id,
                job_id: r.job_id,
            },
            item: r.payload,
            media: r.media,
            url: r.url?,
        }))
        .collect();
        downloads.sort_by(|a, b| b.origin.result_id.cmp(&a.origin.result_id));

        let cited: Vec<String> = hits
            .values()
            .flatten()
            .map(|h| &h.origin)
            .chain(downloads.iter().map(|d| &d.origin))
            .filter_map(|o| o.evidence_sha256.clone())
            .collect();
        let live = live_evidence_of(conn, case_id, cited).await?;
        for origin in hits
            .values_mut()
            .flatten()
            .map(|h| &mut h.origin)
            .chain(downloads.iter_mut().map(|d| &mut d.origin))
        {
            let named = origin.evidence_sha256.take();
            origin.evidence_deleted = named.as_ref().is_some_and(|e| !live.contains(e));
            origin.evidence_sha256 = named.filter(|e| live.contains(e));
        }

        let mut downloads_at: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, d) in downloads.iter().enumerate() {
            let given = text(&d.item, "source_url").map(key_of);
            for key in HashSet::from([Some(key_of(&d.url)), given]).into_iter().flatten() {
                downloads_at.entry(key).or_default().push(i);
            }
        }
        let looks = match looks {
            None => None,
            Some(settings) => {
                let all: Vec<RevImgHit> = hits.values().flatten().map(|h| h.hit.clone()).collect();
                Some((settings.clone(), thumbnails(conn, case_id, &all).await?))
            }
        };
        Ok(Self { items, hits, downloads, downloads_at, looks, now: utcnow() })
    }

    /// The image or video that `sha256` is or was taken from, unless it was deleted.
    pub fn original<'a>(&'a self, sha256: &'a str) -> Option<&'a str> {
        original(&self.items, sha256).filter(|o| self.items.get(*o).is_some_and(|i| !i.deleted))
    }

    pub fn is_video(&self, sha256: &str) -> bool {
        self.items.get(sha256).is_some_and(Item::is_video)
    }

    /// The MIME type and file name of an image or video of the case.
    pub fn file(&self, sha256: &str) -> Option<(&str, Option<&str>)> {
        self.items.get(sha256).map(|i| (i.mime.as_str(), i.name.as_deref()))
    }

    /// The copies of the original `media`, earliest first: those with a verified date, then those
    /// that only the page dates, then those without a date.
    pub fn of(&self, media: &str) -> Vec<MediaCopy> {
        let mut copies: BTreeMap<String, MediaCopy> = BTreeMap::new();
        let mut found = self.found(media);
        // A copy's address is the one of its best hit.
        found.sort_by_key(|(h, matched)| (*matched, h.hit.rank));
        for (hit, matched) in found {
            let key = key_of(&hit.hit.page_url);
            copies.entry(key.clone()).or_insert_with(|| MediaCopy::new(key, matched)).see(hit, matched);
        }
        let pages: Vec<String> = copies.keys().cloned().collect();
        for page in pages {
            // The engine found the picture on the page, so the page's download speaks for it whatever
            // file came out.
            let at = self.downloads_at.get(&page).into_iter().flatten();
            for d in at.map(|i| &self.downloads[*i]) {
                if let Some(copy) = copies.get_mut(&page) {
                    copy.download(d);
                }
            }
        }
        for d in &self.downloads {
            let matched = if original(&self.items, &d.media) == Some(media) {
                Match::SameFile
            } else if self.looks_like(media, &d.media) {
                Match::LooksSame
            } else {
                continue;
            };
            let key = key_of(&d.url);
            let copy = copies.entry(key.clone()).or_insert_with(|| MediaCopy::new(key, matched));
            copy.matched = copy.matched.min(matched);
            copy.download(d);
        }
        let mut copies: Vec<MediaCopy> = copies.into_values().collect();
        for copy in &mut copies {
            // A number that gives a time to come is no post's number.
            copy.dates.retain(|d| d.kind != DateKind::PostId || d.until <= self.now);
            copy.dates.sort_by_key(|d| (!d.verified, d.until, d.kind));
        }
        rank(&mut copies);
        copies
    }

    /// The hits on pages that show `media`.
    fn found(&self, media: &str) -> Vec<(&Hit, Match)> {
        let Some(hits) = self.hits.get(media) else { return Vec::new() };
        let exact = |h: &Hit| h.hit.match_type == "exact";
        let Some((settings, thumbs)) = &self.looks else {
            return hits.iter().filter(|h| exact(h)).map(|h| (h, Match::Exact)).collect();
        };
        // The dates are read here, not by `fuse`, which refuses to compare some of them.
        let undated: Vec<RevImgHit> =
            hits.iter().map(|h| RevImgHit { first_seen: None, ..h.hit.clone() }).collect();
        let Ok(groups) = fuse(&undated, thumbs, settings) else { return Vec::new() };
        let near = |h: &&Hit| {
            let thumb = h.hit.thumb_url.as_ref().and_then(|u| thumbs.get(u));
            let thumb =
                thumb.and_then(|t| u64::from_str_radix(t.phash.as_deref()?, 16).ok()).filter(not_flat);
            let searched = self.items.get(&h.hit.frame_sha256).and_then(|i| i.phash);
            thumb.zip(searched).is_some_and(|(a, b)| (a ^ b).count_ones() <= settings.phash_max_distance)
        };
        groups
            .iter()
            .flat_map(|group| {
                let urls: HashSet<&str> = group.urls.iter().map(String::as_str).collect();
                let members: Vec<&Hit> =
                    hits.iter().filter(|h| urls.contains(h.hit.canonical_url.as_str())).collect();
                let same = members.iter().any(|h| exact(h) || near(h));
                members.into_iter().filter(move |_| same)
            })
            .map(|h| (h, if exact(h) { Match::Exact } else { Match::LooksSame }))
            .collect()
    }

    /// Two images with nearly one pHash, or two videos of which at least half the keyframes of the
    /// one with fewer (and two, if it has them) are in the other.
    fn looks_like(&self, a: &str, b: &str) -> bool {
        let Some((settings, _)) = &self.looks else { return false };
        let near = |x: u64, y: u64| (x ^ y).count_ones() <= settings.phash_max_distance;
        let (Some(first), Some(second)) = (self.items.get(a), self.items.get(b)) else { return false };
        match (first.is_video(), second.is_video()) {
            (false, false) => first.phash.zip(second.phash).is_some_and(|(x, y)| near(x, y)),
            (true, true) => {
                let (x, y) = (self.frames(a), self.frames(b));
                let (few, many) = if x.len() <= y.len() { (x, y) } else { (y, x) };
                let shared = few.iter().filter(|p| many.iter().any(|q| near(**p, *q))).count();
                shared > 0 && shared * 2 >= few.len() && shared >= few.len().min(2)
            }
            _ => false,
        }
    }

    fn frames(&self, video: &str) -> Vec<u64> {
        let taken = self.items.values().filter(|i| i.derived_from.as_deref() == Some(video));
        taken.filter_map(|i| i.phash).collect()
    }
}

impl Item {
    fn is_video(&self) -> bool {
        self.mime.starts_with("video/")
    }
}

impl MediaCopy {
    fn new(key: String, matched: Match) -> Self {
        Self {
            key,
            url: String::new(),
            title: None,
            domain: None,
            thumb_url: None,
            matched,
            engines: Vec::new(),
            media_sha256: None,
            dates: Vec::new(),
            account: None,
            may_be_earlier: false,
            best_rank: i64::MAX,
        }
    }

    fn at(&mut self, url: &str) {
        if self.url.is_empty() {
            url.clone_into(&mut self.url);
            self.domain = domain_of(url).ok().flatten().filter(|d| !d.is_empty());
        }
    }

    fn see(&mut self, found: &Hit, matched: Match) {
        let Hit { hit, origin } = found;
        self.at(&hit.page_url);
        self.matched = self.matched.min(matched);
        self.best_rank = self.best_rank.min(hit.rank);
        let filled = |t: &Option<String>| t.clone().filter(|t| !t.is_empty());
        self.title = self.title.take().or_else(|| filled(&hit.page_title));
        self.thumb_url = self.thumb_url.take().or_else(|| filled(&hit.thumb_url));
        if !self.engines.contains(&hit.engine) {
            self.engines.push(hit.engine.clone());
            self.engines.sort();
        }
        if let Some(at) = &hit.first_seen {
            let crawled = CRAWL_DATED.contains(&hit.engine.as_str());
            self.date(if crawled { DateKind::Crawl } else { DateKind::Page }, seen_at(at), origin);
        }
        if let Some(post) = post::read(&hit.page_url) {
            self.post(&post, origin);
        }
    }

    fn download(&mut self, d: &Download) {
        self.at(&d.url);
        if self.media_sha256.is_none() {
            self.media_sha256 = Some(d.media.clone());
            // The platform's title over the engine's cut of it.
            self.title = text(&d.item, "title").map(str::to_owned).or_else(|| self.title.take());
        }
        let platform = text(&d.item, "platform");
        let own_word = platform.is_none_or(|p| NO_PLATFORM.contains(&p.to_lowercase().as_str()));
        if let Some(read) = text(&d.item, "timestamp").or_else(|| text(&d.item, "upload_date")).and_then(read)
        {
            self.date(if own_word { DateKind::Page } else { DateKind::Platform }, read, &d.origin);
        }
        let post = post::read(&d.url);
        if !own_word
            && self.account.as_ref().is_none_or(|a| !a.confirmed)
            && let Some(account) = poster(&d.item, post.as_ref(), &d.origin)
        {
            self.account = Some(account);
        }
        if let Some(post) = post {
            self.post(&post, &d.origin);
        }
    }

    /// What the post's address says.
    fn post(&mut self, post: &Post, origin: &Origin) {
        if let Some(at) = post.at {
            let stated = Stated { text: pydantic_time(at), from: at, until: at };
            self.date(DateKind::PostId, stated, origin);
        }
        if self.account.is_none()
            && let Some(username) = &post.username
        {
            self.account = Some(Account {
                service: post.service.to_owned(),
                url: post::profile_url(post.service, username),
                username: username.clone(),
                name: None,
                confirmed: false,
                origin: origin.clone(),
                entity_id: None,
                linked: false,
            });
        }
    }

    /// Adds a date, unless the copy has one of its kind that is as early.
    fn date(&mut self, kind: DateKind, stated: Stated, origin: &Origin) {
        let date = CopyDate {
            kind,
            verified: kind.verified(),
            stated: stated.text,
            from: (kind != DateKind::Crawl).then_some(stated.from),
            until: stated.until,
            origin: origin.clone(),
        };
        match self.dates.iter_mut().find(|d| d.kind == kind) {
            Some(known) if known.until <= date.until => {}
            Some(known) => *known = date,
            None => self.dates.push(date),
        }
    }
}

/// Sorts copies whose own dates are in order, and marks those that can be older than the first.
fn rank(copies: &mut [MediaCopy]) {
    let place = |c: &MediaCopy| match c.dates.first() {
        Some(d) => (u8::from(!d.verified), d.until),
        None => (2, OffsetDateTime::UNIX_EPOCH),
    };
    copies.sort_by(|a, b| {
        place(a)
            .cmp(&place(b))
            .then(a.matched.cmp(&b.matched))
            .then(a.best_rank.cmp(&b.best_rank))
            .then_with(|| a.key.cmp(&b.key))
    });
    let Some((first, rest)) = copies.split_first_mut() else { return };
    let Some(first) = first.dates.first().filter(|d| d.verified) else { return };
    for copy in rest {
        copy.may_be_earlier = copy.dates.iter().any(|d| d.from.is_none_or(|from| from < first.until));
    }
}

/// The first copy with a verified date.
pub fn first(copies: &[MediaCopy]) -> Option<&MediaCopy> {
    copies.first().filter(|c| c.dates.first().is_some_and(|d| d.verified))
}

/// The copy whose account posted first, of those with an account and a verified time of posting.
pub fn first_account(copies: &[MediaCopy]) -> Option<&MediaCopy> {
    copies.iter().find(|c| c.account.is_some() && c.posted().is_some())
}

/// One post, or one page.
fn key_of(url: &str) -> String {
    match post::read(url) {
        Some(post) => format!("{}:{}", post.service.to_lowercase(), post.id),
        None => canonical_url(url),
    }
}

/// Who the platform says posted a download.
fn poster(item: &Value, post: Option<&Post>, origin: &Origin) -> Option<Account> {
    let platform = text(item, "platform").filter(|p| *p != DIRECT)?;
    let service = post.map_or(platform, |p| p.service);
    // yt-dlp puts the account's name in a different field for each platform; elsewhere the id is the
    // best there is.
    let named = |fields: &[&str]| {
        fields.iter().filter_map(|f| text(item, f)).find_map(|v| username(v).ok()).filter(|v| !v.is_empty())
    };
    let in_address = || post.and_then(|p| p.username.clone());
    let (handle, name) = match service.to_lowercase().as_str() {
        "tiktok" => (named(&["uploader"]), "channel"),
        "instagram" => (named(&["channel"]), "uploader"),
        "reddit" => (named(&["uploader"]), "uploader"),
        "telegram" | "facebook" | "threads" => (in_address().or_else(|| named(&["uploader_id"])), "uploader"),
        _ => (named(&["uploader_id", "uploader", "channel"]), "uploader"),
    };
    let handle = handle.or_else(in_address)?;
    let url = post::profile_url(service, &handle)
        .or_else(|| text(item, "uploader_url").map(str::to_owned))
        .filter(|u| u.starts_with("http"));
    Some(Account {
        service: service.to_owned(),
        name: text(item, name).or_else(|| text(item, "channel")).filter(|n| *n != handle).map(str::to_owned),
        username: handle,
        url,
        confirmed: true,
        origin: origin.clone(),
        entity_id: None,
        linked: false,
    })
}

// --- reading dates --------------------------------------------------------------------------------

/// A date as stated and the moments it can mean, as the timeline reads it (03 §7).
struct Stated {
    text: String,
    from: OffsetDateTime,
    until: OffsetDateTime,
}

fn anywhere(from: PrimitiveDateTime, until: PrimitiveDateTime, text: String) -> Stated {
    let from = from.assume_utc().saturating_sub(EASTMOST);
    Stated { text, from, until: until.assume_utc().saturating_add(WESTMOST) }
}

fn day(day: Date) -> Stated {
    let midnight = day.with_time(Time::MIDNIGHT);
    let text = format!("{:04}-{:02}-{:02}", day.year(), u8::from(day.month()), day.day());
    anywhere(midnight, midnight.saturating_add(Duration::DAY), text)
}

fn moment(at: &PyDateTime, text: String) -> Stated {
    match at.offset {
        Some(_) => Stated { text, from: at.utc(), until: at.utc() },
        None => anywhere(at.local, at.local, text),
    }
}

/// `YYYY-MM-DD` or an ISO 8601 time, as `media_ingest` writes them.
fn read(text: &str) -> Option<Stated> {
    let at = PyDateTime::parse(text).ok()?;
    Some(if text.len() == 10 { day(at.local.date()) } else { moment(&at, text.to_owned()) })
}

/// An engine's date. A day is stored as its midnight in UTC.
fn seen_at(at: &PyDateTime) -> Stated {
    let day_only = at.local.time() == Time::MIDNIGHT && at.offset.is_none_or(UtcOffset::is_utc);
    if day_only { day(at.local.date()) } else { moment(at, at.to_string()) }
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

#[expect(clippy::trivially_copy_pass_by_ref, reason = "a predicate for Option::filter")]
const fn not_flat(phash: &u64) -> bool {
    let set = phash.count_ones();
    set >= FLAT_BITS && set <= 64 - FLAT_BITS
}

/// The original a frame, crop or still was taken from, itself if it is one.
fn original<'a>(items: &'a HashMap<String, Item>, sha256: &'a str) -> Option<&'a str> {
    let mut at = sha256;
    // The chain can't be longer than the case has items, even if rows pointed in a circle.
    for _ in 0..=items.len() {
        match items.get(at)?.derived_from.as_deref().filter(|p| items.contains_key(*p)) {
            Some(parent) => at = parent,
            None => return Some(at),
        }
    }
    None
}
