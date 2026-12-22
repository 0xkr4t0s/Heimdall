//! Time claims (docs/03 §7): what one source says about when a media item was made, read from what
//! the case already holds. Pure: rows in, claims out.

use heimdall_fusion::copies::{CRAWL_DATED, CopyDate, DIRECT, DateKind, MediaCopy, NO_PLATFORM};
use heimdall_geoint_types::constraint::{Constraint, TimeRangeValue};
use heimdall_geoint_types::datetime::PyDateTime;
use heimdall_graph::routes::output::pydantic_time;
use serde::Serialize;
use serde_json::Value;
use time::macros::date;
use time::{Date, Duration, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

use crate::span::{Span, normalise};

/// How far a claim can be trusted, most first. What each level means is in docs/03 §7.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Trust {
    /// Heimdall's own record.
    High,
    /// Somebody other than the file, its poster or a model says so, or the operator checked it.
    Medium,
    /// The file's own word, a guess, or a date that may belong to something else.
    Low,
}

/// Where a claim comes from. The order is the one claims of equal trust are taken in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// When Heimdall saved the file.
    Capture,
    /// When the platform says it was posted.
    Upload,
    /// The date of a page that shows the same picture (reverse search).
    FirstSeen,
    /// A date inside the file: EXIF, XMP, the container.
    FileMetadata,
    /// When the sun stood as the shadows say.
    SunWindow,
    /// A time range a clue of a geolocation investigation gives.
    SceneClue,
    /// The date of street-level imagery the media was compared with.
    Imagery,
}

/// What a claim says about when the media was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Relation {
    /// It was made then.
    At,
    /// It existed by then.
    Before,
    /// It was made in one of these windows.
    Within,
    /// A date to compare with; it sets no limit.
    Reference,
}

/// Where a stated time's UTC offset comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Zone {
    /// The source gives it.
    Explicit,
    /// The file format says such dates are UTC; the device may not have kept to it.
    AssumedUtc,
    /// Local time somewhere: the windows allow for every time zone.
    Unknown,
}

/// The run a claim was read from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Provenance {
    pub adapter: Option<String>,
    pub run_id: Option<String>,
    pub job_id: Option<String>,
}

/// One claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Claim {
    /// Stable while the row it was read from exists.
    pub id: String,
    pub kind: Kind,
    pub relation: Relation,
    pub trust: Trust,
    /// Why it has that trust, in a sentence.
    pub reason: String,
    /// Who says so: the platform, the page, the tags, the clue.
    pub source: String,
    /// The time as the source gives it (ISO 8601 where it is one).
    pub stated: Option<String>,
    pub zone: Option<Zone>,
    /// The claim in UTC, uncertainty included, in order. Empty when the source looked and found no
    /// time that fits.
    pub windows: Vec<Span>,
    /// It fits the more trusted claims, so the best estimate takes it into account.
    pub used: bool,
    /// Ids of the claims it can't be true together with.
    pub conflicts_with: Vec<String>,
    /// The live evidence item that shows the claim.
    pub evidence_sha256: Option<String>,
    /// The claim rested on evidence that was since deleted.
    pub evidence_deleted: bool,
    pub url: Option<String>,
    #[serde(flatten)]
    pub from: Provenance,
    pub investigation_id: Option<String>,
    pub clue_id: Option<String>,
    /// When the media can have been made if the claim is true; `None` for a reference.
    #[serde(skip)]
    pub allows: Option<Vec<Span>>,
}

impl Claim {
    fn new(id: String, kind: Kind, relation: Relation, trust: Trust, windows: Vec<Span>) -> Self {
        let allows = (relation != Relation::Reference).then(|| windows.clone());
        Self {
            id,
            kind,
            relation,
            trust,
            reason: String::new(),
            source: String::new(),
            stated: None,
            zone: None,
            windows,
            used: false,
            conflicts_with: Vec::new(),
            evidence_sha256: None,
            evidence_deleted: false,
            url: None,
            from: Provenance::default(),
            investigation_id: None,
            clue_id: None,
            allows,
        }
    }
}

// --- reading times --------------------------------------------------------------------------------

/// Clocks on earth run from UTC-12 to UTC+14, so a local time of an unknown zone is an instant from
/// 14 hours before to 12 hours after the same reading in UTC.
const EASTMOST: Duration = Duration::hours(14);
const WESTMOST: Duration = Duration::hours(12);
/// How far off a device's clock is taken to be.
const CLOCK_SLACK: Duration = Duration::minutes(5);
/// `geo_suncalc` looks at every minute, so a window can begin or end up to one earlier or later.
const SUN_STEP: Duration = Duration::minutes(1);
/// The dates a clock that was never set starts from: QuickTime, Unix, and DOS or FAT.
const UNSET_CLOCK: [Date; 3] = [date!(1904 - 01 - 01), date!(1970 - 01 - 01), date!(1980 - 01 - 01)];

/// Every instant a wall-clock span can mean when its zone is unknown.
fn anywhere(from: PrimitiveDateTime, to: PrimitiveDateTime) -> Span {
    Span::new(from.assume_utc().saturating_sub(EASTMOST), to.assume_utc().saturating_add(WESTMOST))
}

fn whole_day(day: Date) -> Span {
    let midnight = day.with_time(Time::MIDNIGHT);
    anywhere(midnight, midnight.saturating_add(Duration::DAY))
}

/// A date (`2026-10-03`) or time in ISO 8601, with what it can mean in UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Reading {
    local: PrimitiveDateTime,
    offset: Option<UtcOffset>,
    span: Span,
}

fn read(iso: &str) -> Option<Reading> {
    let at = PyDateTime::parse(iso).ok()?;
    let span = if iso.len() == 10 {
        whole_day(at.local.date())
    } else if at.offset.is_some() {
        Span::new(at.utc(), at.utc())
    } else {
        anywhere(at.local, at.local)
    };
    Some(Reading { local: at.local, offset: at.offset, span })
}

fn widen(span: Span, by: Duration) -> Span {
    Span { start: span.start.map(|t| t.saturating_sub(by)), end: span.end.map(|t| t.saturating_add(by)) }
}

/// "It existed by then": the end of what a time can mean.
const fn by_the_end_of(span: Span) -> Span {
    Span { start: None, end: span.end }
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

// --- capture --------------------------------------------------------------------------------------

/// When the case got the file: the media existed by then. `origin` is the evidence item's.
pub fn capture(sha256: &str, captured_at: OffsetDateTime, origin: &str, from: Provenance) -> Claim {
    let mut claim = Claim::new(
        "capture".to_owned(),
        Kind::Capture,
        Relation::Before,
        Trust::High,
        vec![Span::until(captured_at)],
    );
    claim.reason = "Heimdall hashed and logged the file when it saved it.".to_owned();
    claim.source = match origin {
        "upload" => "Your upload".to_owned(),
        _ => from.adapter.clone().unwrap_or_else(|| "Heimdall".to_owned()),
    };
    claim.stated = Some(pydantic_time(captured_at));
    claim.zone = Some(Zone::Explicit);
    claim.evidence_sha256 = Some(sha256.to_owned());
    claim.from = from;
    claim
}

// --- upload ---------------------------------------------------------------------------------------

/// The platform an item was downloaded from, from its `MediaItem` result; `None` for an upload or a
/// plain link.
pub fn platform(item: &Value) -> Option<&str> {
    text(item, "platform").filter(|p| *p != DIRECT)
}

/// When the platform says the media was posted, from a `MediaItem` result; `None` when it says
/// nothing.
pub fn upload(result_id: &str, item: &Value, from: Provenance) -> Option<Claim> {
    let stated = text(item, "timestamp").or_else(|| text(item, "upload_date"))?;
    let reading = read(stated)?;
    let platform = text(item, "platform").unwrap_or("The source");
    let own_word = NO_PLATFORM.contains(&platform.to_lowercase().as_str());
    let mut claim = Claim::new(
        format!("upload:{result_id}"),
        Kind::Upload,
        Relation::Before,
        if own_word { Trust::Low } else { Trust::Medium },
        vec![by_the_end_of(reading.span)],
    );
    claim.reason = if own_word {
        "The page gives this date itself; no platform stands behind it.".to_owned()
    } else {
        format!("{platform} dates the post, not the person who posted it. The media can be older.")
    };
    claim.source = match text(item, "uploader").or_else(|| text(item, "channel")) {
        Some(who) => format!("{platform}, posted by {who}"),
        None => platform.to_owned(),
    };
    claim.stated = Some(stated.to_owned());
    claim.zone = Some(if reading.offset.is_some() { Zone::Explicit } else { Zone::Unknown });
    claim.evidence_sha256 = text(item, "metadata_sha256").map(str::to_owned);
    claim.url = text(item, "webpage_url").or_else(|| text(item, "source_url")).map(str::to_owned);
    claim.from = from;
    Some(claim)
}

/// When a post that shows the same picture was made: `date` is the platform's time of it or the time
/// in its number.
pub fn posted(copy: &MediaCopy, date: &CopyDate) -> Claim {
    let origin = &date.origin;
    let mut claim = Claim::new(
        format!("post:{}", copy.key),
        Kind::Upload,
        Relation::Before,
        Trust::Medium,
        vec![Span::until(date.until)],
    );
    let platform = copy.account.as_ref().map(|a| a.service.as_str()).or(copy.domain.as_deref());
    let platform = platform.unwrap_or("The platform");
    claim.reason = if date.kind == DateKind::PostId {
        format!(
            "The number in the post's address holds the time {platform} gave it. A search engine found the \
                 same picture there."
        )
    } else {
        format!(
            "{platform} dates the post, not the person who posted it. A search engine found the same \
                 picture there."
        )
    };
    claim.source = match &copy.account {
        Some(account) => format!("{platform}, posted by {}", account.username),
        None => platform.to_owned(),
    };
    claim.stated = Some(date.stated.clone());
    claim.zone = Some(if date.from == Some(date.until) { Zone::Explicit } else { Zone::Unknown });
    claim.evidence_sha256.clone_from(&origin.evidence_sha256);
    claim.evidence_deleted = origin.evidence_deleted;
    claim.url = Some(copy.url.clone());
    claim.from = Provenance {
        adapter: Some(origin.adapter.clone()),
        run_id: Some(origin.run_id.clone()),
        job_id: Some(origin.job_id.clone()),
    };
    claim
}

// --- first seen -----------------------------------------------------------------------------------

/// The page of an exact match that a reverse search dated.
#[derive(Debug, Clone, PartialEq)]
pub struct DatedPage {
    pub result_id: String,
    pub engine: String,
    pub page_url: String,
    pub title: Option<String>,
    pub site: Option<String>,
    pub first_seen: PyDateTime,
    pub evidence_sha256: Option<String>,
}

/// A dated page that shows the same picture: the media existed by then, if the picture was on the
/// page from the start.
pub fn first_seen(page: DatedPage, from: Provenance) -> Claim {
    let at = page.first_seen;
    // Engines give a day, stored as midnight UTC.
    let day_only = at.local.time() == Time::MIDNIGHT && at.offset.is_none_or(UtcOffset::is_utc);
    let span = match (day_only, at.offset) {
        (true, _) => whole_day(at.local.date()),
        (false, Some(_)) => Span::new(at.utc(), at.utc()),
        (false, None) => anywhere(at.local, at.local),
    };
    let crawled = CRAWL_DATED.contains(&page.engine.as_str());
    let mut claim = Claim::new(
        format!("first_seen:{}", page.result_id),
        Kind::FirstSeen,
        Relation::Before,
        if crawled { Trust::Medium } else { Trust::Low },
        vec![by_the_end_of(span)],
    );
    claim.reason = if crawled {
        "The search engine found the picture there on this date.".to_owned()
    } else {
        "The search engine dates the page, not the picture. Open the page to check that the picture was \
         there from the start."
            .to_owned()
    };
    claim.source = match (page.title, page.site) {
        (Some(title), Some(site)) => format!("{title} ({site})"),
        (Some(one), None) | (None, Some(one)) => one,
        (None, None) => page.page_url.clone(),
    };
    claim.stated = Some(if day_only { iso_date(at.local.date()) } else { iso_time(&at) });
    claim.zone = Some(if day_only || at.offset.is_none() { Zone::Unknown } else { Zone::Explicit });
    claim.evidence_sha256 = page.evidence_sha256;
    claim.url = Some(page.page_url);
    claim.from = from;
    claim
}

fn iso_date(day: Date) -> String {
    format!("{:04}-{:02}-{:02}", day.year(), u8::from(day.month()), day.day())
}

/// The time as its source gave it, offset or none.
fn iso_time(at: &PyDateTime) -> String {
    let text =
        heimdall_core::timeutil::py_isoformat(at.local.assume_offset(at.offset.unwrap_or(UtcOffset::UTC)));
    match at.offset {
        Some(_) => text,
        None => text.strip_suffix("+00:00").unwrap_or(&text).to_owned(),
    }
}

// --- file metadata --------------------------------------------------------------------------------

/// Dates of the container itself, which whoever last encoded the file wrote. Cameras write them
/// too, but a platform that re-encodes an upload writes its own.
fn is_container(tag: &str) -> bool {
    ["ffprobe:", "QuickTime:", "Track", "Matroska:"].iter().any(|p| tag.starts_with(p))
}

/// Dates in the file, from a `MediaMetadata` result: `timestamps`, `created` and `evidence` of its
/// payload. Tags that give the same time make one claim. `platform` is where the file was
/// downloaded from, if from a platform.
///
/// The best creation tag (the one MV-007 shows as "created") and the GPS time say when the media was
/// made; any other date only says the file existed by then. So does a container date of a platform's
/// copy, which is when the platform encoded it.
pub fn file_metadata(
    result_id: &str,
    metadata: &Value,
    platform: Option<&str>,
    from: &Provenance,
) -> Vec<Claim> {
    struct Group<'a> {
        relation: Relation,
        key: (Date, Time, bool),
        tags: Vec<&'a str>,
        stated: &'a str,
        zone: Zone,
        span: Span,
        unset: bool,
        container: bool,
    }
    let created = metadata.get("created").and_then(|c| text(c, "tag"));
    let mut groups: Vec<Group> = Vec::new();
    for stamp in metadata.get("timestamps").and_then(Value::as_array).into_iter().flatten() {
        let (Some(tag), Some(iso)) = (text(stamp, "tag"), text(stamp, "iso")) else { continue };
        let Some(reading) = read(iso) else { continue };
        let container = is_container(tag);
        let made = Some(tag) == created || text(stamp, "role") == Some("gps");
        let relation =
            if made && !(container && platform.is_some()) { Relation::At } else { Relation::Before };
        let zone = match text(stamp, "zone") {
            Some("explicit") => Zone::Explicit,
            Some("assumed_utc") => Zone::AssumedUtc,
            _ => Zone::Unknown,
        };
        // The same second, whether the tag has fractions or not, and whatever offset it is given in.
        let utc = reading.offset.map(|o| reading.local.assume_offset(o).to_offset(UtcOffset::UTC));
        let (day, clock) = utc.map_or((reading.local.date(), reading.local.time()), |t| (t.date(), t.time()));
        let clock = Time::from_hms(clock.hour(), clock.minute(), clock.second()).unwrap_or(clock);
        let key = (day, clock, utc.is_some());
        if let Some(group) = groups.iter_mut().find(|g| g.key == key) {
            group.tags.push(tag);
            // One tag that says "made then" is enough for all that agree with it.
            if relation == Relation::At && group.relation != Relation::At {
                (group.relation, group.zone, group.stated) = (relation, zone, iso);
            }
            group.container &= container;
            continue;
        }
        groups.push(Group {
            relation,
            key,
            tags: vec![tag],
            stated: iso,
            zone,
            span: widen(reading.span, CLOCK_SLACK),
            unset: UNSET_CLOCK.contains(&day) || UNSET_CLOCK.contains(&reading.local.date()),
            container,
        });
    }
    // The tag shown as "created" first, then the other times it was made, then the limits.
    groups.sort_by_key(|g| (!created.is_some_and(|c| g.tags.contains(&c)), g.relation != Relation::At));
    groups
        .into_iter()
        .enumerate()
        .map(|(n, g)| {
            let relation = if g.unset { Relation::Reference } else { g.relation };
            let window = if relation == Relation::Before { by_the_end_of(g.span) } else { g.span };
            let mut claim = Claim::new(
                format!("file:{result_id}:{n}"),
                Kind::FileMetadata,
                relation,
                Trust::Low,
                vec![window],
            );
            claim.reason = match (g.unset, g.container, platform, relation) {
                (true, ..) => "A clock that was never set gives this date.".to_owned(),
                (_, true, Some(p), _) => {
                    format!("{p} may have written this when it encoded its copy of the file.")
                }
                (_, _, _, Relation::Before) => {
                    "The file says it was saved or changed then. Anyone can edit it.".to_owned()
                }
                _ if g.zone == Zone::AssumedUtc => "The file says so, and anyone can edit it. The format \
                                                    asks for UTC; some cameras write local time."
                    .to_owned(),
                _ => "The file says so, and anyone can edit it.".to_owned(),
            };
            let tool = if g.tags[0].starts_with("ffprobe:") { "ffprobe" } else { "exiftool" };
            claim.source = g.tags.join(", ");
            claim.stated = Some(g.stated.to_owned());
            claim.zone = Some(g.zone);
            claim.evidence_sha256 = metadata.get("evidence").and_then(|e| text(e, tool)).map(str::to_owned);
            claim.from = from.clone();
            claim
        })
        .collect()
}

// --- sun ------------------------------------------------------------------------------------------

/// A finished `times` run of `geo_suncalc` in an investigation of the media.
#[derive(Debug, Clone, PartialEq)]
pub struct SunCheck {
    pub result_id: String,
    /// The run's input: the place, the dates searched and what was measured.
    pub input: Value,
    /// The result's `windows` and `windows_total`.
    pub windows: Value,
    pub total: i64,
    /// The place is where the investigation confirmed the media was made.
    pub place_confirmed: bool,
    pub investigation_id: String,
}

/// When the sun stood as the shadows say. The check covers the dates it searched and says nothing
/// about the rest of time, so those stay possible.
pub fn sun_window(check: &SunCheck, from: Provenance) -> Option<Claim> {
    let searched = Span::new(
        read(text(&check.input, "time_from")?)?.span.start?,
        read(text(&check.input, "time_to")?)?.span.end?,
    );
    let list = check.windows.as_array()?;
    let mut windows = Vec::with_capacity(list.len());
    for w in list {
        let (from, to) = (read(text(w, "time_from")?)?.span.start?, read(text(w, "time_to")?)?.span.end?);
        windows.push(widen(Span::new(from, to), SUN_STEP));
    }
    let windows = normalise(windows);
    // Past its limit the adapter keeps only the windows that fit best: the others would fit too.
    let partial = check.total > i64::try_from(list.len()).unwrap_or(i64::MAX);
    let mut claim = Claim::new(
        format!("sun:{}", check.result_id),
        Kind::SunWindow,
        if partial { Relation::Reference } else { Relation::Within },
        if check.place_confirmed { Trust::Medium } else { Trust::Low },
        windows,
    );
    if !partial {
        let mut allows = claim.windows.clone();
        allows.extend([
            Span { start: None, end: searched.start.map(|t| t.saturating_sub(SUN_STEP)) },
            Span { start: searched.end.map(|t| t.saturating_add(SUN_STEP)), end: None },
        ]);
        claim.allows = Some(normalise(allows));
    }
    claim.reason = match (partial, check.place_confirmed) {
        (true, _) => format!(
            "The sun fits at {} times in the dates searched, too many to narrow it down.",
            check.total
        ),
        (_, true) => "Worked out from the shadows at the confirmed location.".to_owned(),
        (_, false) => "Worked out from the shadows for a location that isn't confirmed.".to_owned(),
    };
    claim.source = "Sun and shadow check".to_owned();
    claim.stated = Some(format!(
        "{} between {} and {}",
        match check.total {
            0 => "No match".to_owned(),
            1 => "1 window".to_owned(),
            n => format!("{n} windows"),
        },
        searched.start.map(pydantic_time)?,
        searched.end.map(pydantic_time)?,
    ));
    claim.zone = Some(Zone::Explicit);
    claim.from = from;
    claim.investigation_id = Some(check.investigation_id.clone());
    Some(claim)
}

// --- scene clues ----------------------------------------------------------------------------------

/// A clue of an investigation of the media that wasn't rejected.
#[derive(Debug, Clone, PartialEq)]
pub struct Clue {
    pub id: String,
    pub investigation_id: String,
    pub kind: String,
    pub summary: String,
    pub accepted: bool,
    pub constraints: Value,
    /// Its own evidence, else the frame it was seen in, else the subject.
    pub evidence_sha256: String,
}

/// The `time_range` constraints of a clue. A `sun` constraint's own window is what a check assumed,
/// not what it found, so it makes no claim.
pub fn scene_clues(clue: &Clue, from: &Provenance) -> Vec<Claim> {
    let constraints = clue.constraints.as_array().map(Vec::as_slice).unwrap_or_default();
    constraints
        .iter()
        .enumerate()
        .filter_map(|(n, c)| {
            // A constraint that no longer reads is left out, as the solver leaves it out.
            let Ok(Constraint::TimeRange(range)) = serde_json::from_value::<Constraint>(c.clone()) else {
                return None;
            };
            let TimeRangeValue { earliest, latest } = range;
            let window = Span { start: earliest.map(|t| t.utc()), end: latest.map(|t| t.utc()) };
            let mut claim = Claim::new(
                format!("scene:{}:{n}", clue.id),
                Kind::SceneClue,
                Relation::Within,
                if clue.accepted { Trust::Medium } else { Trust::Low },
                vec![window],
            );
            claim.reason = if clue.accepted {
                "You accepted this clue.".to_owned()
            } else {
                "Proposed by the geolocation agent and not checked yet.".to_owned()
            };
            claim.source =
                if clue.summary.is_empty() { clue.kind.replace('_', " ") } else { clue.summary.clone() };
            claim.zone = Some(Zone::Explicit);
            claim.evidence_sha256 = Some(clue.evidence_sha256.clone());
            claim.from = from.clone();
            claim.investigation_id = Some(clue.investigation_id.clone());
            claim.clue_id = Some(clue.id.clone());
            Some(claim)
        })
        .collect()
}

// --- imagery --------------------------------------------------------------------------------------

/// The date of a street view that an investigation of the media looked at, from a `StreetView`
/// result; `None` for a look that found nothing or shows no date. It says how old the picture used
/// for the comparison is, and nothing by itself about the media: what the comparison shows (a
/// building that isn't there yet) is a clue with a `time_range`.
pub fn imagery(result_id: &str, view: &Value, investigation_id: &str, from: Provenance) -> Option<Claim> {
    let stated = text(view, "capture_date")?;
    let (year, month) = stated.split_once('-')?;
    let month = time::Month::try_from(month.parse::<u8>().ok()?).ok()?;
    let first = Date::from_calendar_date(year.parse().ok()?, month, 1).ok()?;
    let start = first.with_time(Time::MIDNIGHT).assume_utc();
    let end = start.saturating_add(Duration::days(i64::from(month.length(first.year()))));
    let contributed = view.get("contributed").and_then(Value::as_bool).unwrap_or(false);
    let mut claim = Claim::new(
        format!("imagery:{result_id}"),
        Kind::Imagery,
        Relation::Reference,
        if contributed { Trust::Low } else { Trust::Medium },
        vec![Span::new(start, end)],
    );
    claim.reason = if contributed {
        "A visitor's photo sphere; the date is the visitor's.".to_owned()
    } else {
        "The street view provider dates its own picture. It sets no limit on the media by itself.".to_owned()
    };
    claim.source = match text(view, "source") {
        Some("google") | None => "Google Street View".to_owned(),
        Some(other) => other.to_owned(),
    };
    claim.stated = Some(stated.to_owned());
    claim.evidence_sha256 = text(view, "evidence_sha256").map(str::to_owned);
    claim.url = text(view, "url").map(str::to_owned);
    claim.from = from;
    claim.investigation_id = Some(investigation_id.to_owned());
    Some(claim)
}
