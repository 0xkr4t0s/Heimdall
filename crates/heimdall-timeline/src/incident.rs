//! The incident view (MV-019): the images and videos of one event, each with its confirmed
//! locations and its time estimate, and what they say together. The rules are in docs/03 §8.
//!
//! An incident is an `Event` entity of the graph, whoever wrote it. Its media are the documents its
//! `proof` property names that stand for an image or a video of the case (`contentHash`). Nothing
//! else is stored: places come from the confirmed `HdGeolocation` entities and times from the
//! case's timeline, read on each call.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use ::time::OffsetDateTime;
use heimdall_ftm::{Props, model};
use heimdall_graph::models::{Entity, Statement};
use heimdall_graph::routes::output::time;
use heimdall_graph::service::{
    Source, WriteOptions, lock_case, retract_statement, root_of, roots_of, write_entity,
};
use heimdall_graph::{GraphError, queries};
use serde::Serialize;
use sqlx::PgConnection;

use crate::span::{Span, intersect};
use crate::store::{Items, MediaTimeline, case_exists, live_original, media, timelines};

type Result<T, E = GraphError> = std::result::Result<T, E>;

/// The schema an incident is made as. Its descendants (`HdConflictEvent`, `Trip`) are incidents too.
const EVENT: &str = "Event";
/// The FtM property that links an event to the documents that show it.
const PROOF: &str = "proof";
const GEOLOCATION: &str = "HdGeolocation";

/// A case lists at most this many incidents; `total` says how many there are.
const LISTED: usize = 500;

const EARTH_RADIUS_M: f64 = 6_371_008.8;

/// One line of the case's incidents.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IncidentSummary {
    pub entity_id: String,
    pub schema: String,
    pub name: String,
    /// Its images and videos.
    pub media: usize,
    /// How many of them have a confirmed location.
    pub located: usize,
    #[serde(serialize_with = "time")]
    pub updated_at: OffsetDateTime,
}

/// The incidents of a case, those with media first, then by their newest change.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IncidentList {
    pub items: Vec<IncidentSummary>,
    pub total: usize,
}

/// One event with its media.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Incident {
    pub entity_id: String,
    pub schema: String,
    pub name: String,
    pub summary: Vec<String>,
    /// The event's own dates and places, as the graph states them. Nothing here is checked against
    /// the media.
    pub start_date: Vec<String>,
    pub end_date: Vec<String>,
    pub date: Vec<String>,
    pub location: Vec<String>,
    /// Sorted as the case's timeline is.
    pub media: Vec<IncidentMedia>,
    /// What else the event cites: documents, and media the case no longer has.
    pub other_documents: Vec<OtherDocument>,
    /// `None` with fewer than two media items.
    pub together: Option<Together>,
    /// The distance between the two confirmed locations that are farthest apart, in metres; `None`
    /// with fewer than two.
    pub spread_m: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IncidentMedia {
    pub media: MediaTimeline,
    /// The confirmed locations, newest first: more than one when several investigations found one.
    pub locations: Vec<ConfirmedLocation>,
    /// The media items (SHA-256) of the incident that can't be from the same moment as this one.
    pub apart_from: Vec<String>,
}

/// A location the operator confirmed for a media item, one of its frames or a crop of it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ConfirmedLocation {
    pub entity_id: String,
    pub name: String,
    pub latitude: f64,
    pub longitude: f64,
    pub accuracy_m: Option<f64>,
    pub method: Option<String>,
    /// As the graph states it.
    pub confirmed_at: Option<String>,
    /// `None` when the case has no such investigation (an imported location).
    pub investigation_id: Option<String>,
    /// What the location cites, while the case has it.
    pub evidence_sha256: Option<String>,
    /// The picture that was located: the media item, or the frame or crop of it.
    pub subject_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OtherDocument {
    pub entity_id: String,
    pub schema: String,
    pub caption: String,
}

/// When all media items can be from the same moment. Empty: never.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Together {
    /// From each item's best estimate.
    pub best: Vec<Span>,
    /// From the estimates without low-trust claims.
    pub firm: Vec<Span>,
}

fn event_schemata() -> Vec<String> {
    model().schemata().filter(|s| s.is_a(EVENT)).map(|s| s.name.clone()).collect()
}

/// The case's incidents; `None` when there is no such case.
pub async fn case_incidents(conn: &mut PgConnection, case_id: &str) -> Result<Option<IncidentList>> {
    if !case_exists(conn, case_id).await? {
        return Ok(None);
    }
    let items = media(conn, case_id).await?;
    let pictures = Pictures::read(conn, case_id, &items).await?;
    let located: HashSet<String> = locations(conn, case_id, &items, &pictures).await?.into_keys().collect();

    let events = sqlx::query!(
        "SELECT e.id, e.schema, e.caption, e.updated_at FROM graph.entity e \
         WHERE e.case_id = $1 AND e.schema = ANY($2::varchar[]) AND e.merged_into IS NULL \
           AND EXISTS (SELECT 1 FROM graph.statement st WHERE st.entity_id = e.id AND st.retracted_at IS NULL \
                       AND (st.ai_status IS NULL OR st.ai_status = 'accepted'))",
        case_id,
        &event_schemata() as &[String],
    )
    .fetch_all(&mut *conn)
    .await?;
    let proofs = sqlx::query!(
        "SELECT entity_id, value FROM graph.statement \
         WHERE case_id = $1 AND prop = $2 AND retracted_at IS NULL \
           AND (ai_status IS NULL OR ai_status = 'accepted')",
        case_id,
        PROOF,
    )
    .fetch_all(&mut *conn)
    .await?;
    let roots = roots_of(conn, proofs.iter().flat_map(|p| [p.entity_id.clone(), p.value.clone()])).await?;
    let mut shown: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    for p in &proofs {
        if let (Some(event), Some(document)) = (roots.get(&p.entity_id), roots.get(&p.value)) {
            shown.entry(event).or_default().extend(pictures.originals(&items, document));
        }
    }

    let mut out: Vec<IncidentSummary> = events
        .into_iter()
        .map(|e| {
            let media = shown.get(e.id.as_str());
            IncidentSummary {
                media: media.map_or(0, BTreeSet::len),
                located: media.map_or(0, |m| m.iter().filter(|sha| located.contains(**sha)).count()),
                entity_id: e.id,
                schema: e.schema,
                name: e.caption,
                updated_at: e.updated_at,
            }
        })
        .collect();
    out.sort_by(|a, b| {
        (a.media == 0, b.updated_at, &a.entity_id).cmp(&(b.media == 0, a.updated_at, &b.entity_id))
    });
    let total = out.len();
    out.truncate(LISTED);
    Ok(Some(IncidentList { items: out, total }))
}

/// One incident of the case; `None` when there is none with that id. An event that was merged into
/// another shows as that one.
pub async fn incident(conn: &mut PgConnection, case_id: &str, event_id: &str) -> Result<Option<Incident>> {
    let Some(event) = find(conn, case_id, event_id).await? else { return Ok(None) };
    let items = media(conn, case_id).await?;
    let pictures = Pictures::read(conn, case_id, &items).await?;
    let statements = live_statements(conn, &event.id).await?;
    let stated = |prop: &str| -> Vec<String> {
        let mut seen = HashSet::new();
        let values = statements.iter().filter(|s| s.prop == prop).map(|s| s.value.clone());
        values.filter(|v| seen.insert(v.clone())).collect()
    };

    let mut members: BTreeSet<String> = BTreeSet::new();
    let mut others: BTreeSet<String> = BTreeSet::new();
    for document in roots_of(conn, stated(PROOF)).await?.into_values() {
        let shas: Vec<&str> = pictures.originals(&items, &document).collect();
        if shas.is_empty() {
            others.insert(document);
        } else {
            members.extend(shas.into_iter().map(str::to_owned));
        }
    }
    let mut places = locations(conn, case_id, &items, &pictures).await?;
    let mut shown: Vec<IncidentMedia> = timelines(conn, case_id, &items, &members)
        .await?
        .into_iter()
        .filter(|m| members.contains(&m.sha256))
        .map(|media| IncidentMedia {
            locations: places.remove(&media.sha256).unwrap_or_default(),
            media,
            apart_from: Vec::new(),
        })
        .collect();
    mark_apart(&mut shown);

    Ok(Some(Incident {
        summary: stated("summary"),
        start_date: stated("startDate"),
        end_date: stated("endDate"),
        date: stated("date"),
        location: stated("location"),
        together: together(&shown),
        spread_m: spread_m(shown.iter().flat_map(|m| &m.locations)),
        media: shown,
        other_documents: named(conn, others).await?,
        entity_id: event.id,
        schema: event.schema,
        name: event.caption,
    }))
}

/// A media item with the locations the operator confirmed for it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LocatedMedia {
    pub media: MediaTimeline,
    /// Newest first.
    pub locations: Vec<ConfirmedLocation>,
}

/// The case's images and videos that have a confirmed location, or are among `also` (SHA-256), with
/// their time claims (GEO-030). A frame or crop in `also` counts for its original.
pub async fn located_media(
    conn: &mut PgConnection,
    case_id: &str,
    also: &[String],
) -> Result<Vec<LocatedMedia>> {
    let items = media(conn, case_id).await?;
    let pictures = Pictures::read(conn, case_id, &items).await?;
    let mut places = locations(conn, case_id, &items, &pictures).await?;
    let also = also.iter().filter_map(|sha| live_original(&items, sha)).map(str::to_owned);
    let wanted: BTreeSet<String> = places.keys().cloned().chain(also).collect();
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let all = timelines(conn, case_id, &items, &wanted).await?;
    let wanted = all.into_iter().filter(|m| wanted.contains(&m.sha256));
    Ok(wanted
        .map(|media| LocatedMedia { locations: places.remove(&media.sha256).unwrap_or_default(), media })
        .collect())
}

/// A new event with these images and videos; returns its id.
pub async fn create_incident(
    conn: &mut PgConnection,
    case_id: &str,
    name: &str,
    summary: Option<&str>,
    media: &[String],
) -> Result<String> {
    if !case_exists(conn, case_id).await? {
        return Err(GraphError::new(404, "case not found"));
    }
    lock_case(conn, case_id).await?;
    let mut props = Props::new();
    props.set("name", [name]);
    if let Some(summary) = summary {
        props.set("summary", [summary]);
    }
    let written =
        write_entity(conn, case_id, EVENT, &props, &Source::operator(), WriteOptions::default()).await?;
    add_media(conn, case_id, &written.entity.id, media).await?;
    Ok(written.entity.id)
}

/// Links images and videos of the case to the event, each as a statement that cites the item. A
/// frame or crop stands for its original, and one that is already there stays as it is.
pub async fn add_media(
    conn: &mut PgConnection,
    case_id: &str,
    event_id: &str,
    media_shas: &[String],
) -> Result<()> {
    lock_case(conn, case_id).await?;
    let event = existing(conn, case_id, event_id).await?;
    let items = media(conn, case_id).await?;
    let mut wanted: Vec<&str> = Vec::new();
    for sha in media_shas {
        let Some(original) = live_original(&items, sha) else {
            return Err(GraphError::new(422, format!("no such image or video in this case: {sha}")));
        };
        if !wanted.contains(&original) {
            wanted.push(original);
        }
    }
    let pictures = Pictures::read(conn, case_id, &items).await?;
    let linked: Vec<String> = live_statements(conn, &event.id)
        .await?
        .into_iter()
        .filter(|s| s.prop == PROOF)
        .map(|s| s.value)
        .collect();
    let linked = roots_of(conn, linked).await?;
    let present: HashSet<&str> = linked.values().flat_map(|d| pictures.originals(&items, d)).collect();
    for sha in wanted.into_iter().filter(|sha| !present.contains(sha)) {
        let document = match pictures.entity_of(sha) {
            Some(id) => id.to_owned(),
            None => media_entity(conn, case_id, &items, sha).await?,
        };
        let mut props = Props::new();
        props.set(PROOF, [document]);
        let source = Source { evidence_sha256: Some(sha.to_owned()), ..Source::operator() };
        let onto = WriteOptions { entity_id: Some(event.id.clone()), ..WriteOptions::default() };
        write_entity(conn, case_id, &event.schema, &props, &source, onto).await?;
    }
    Ok(())
}

/// Takes an image or video off the event: every statement that links it, or a frame or crop of it,
/// is retracted. The item, its entity and what is known about it stay.
pub async fn remove_media(
    conn: &mut PgConnection,
    case_id: &str,
    event_id: &str,
    sha256: &str,
) -> Result<()> {
    lock_case(conn, case_id).await?;
    let event = existing(conn, case_id, event_id).await?;
    let items = media(conn, case_id).await?;
    let pictures = Pictures::read(conn, case_id, &items).await?;
    let proofs: Vec<Statement> =
        live_statements(conn, &event.id).await?.into_iter().filter(|s| s.prop == PROOF).collect();
    let roots = roots_of(conn, proofs.iter().map(|s| s.value.clone())).await?;
    let mut found = false;
    for s in &proofs {
        if roots.get(&s.value).is_some_and(|d| pictures.originals(&items, d).any(|o| o == sha256)) {
            retract_statement(conn, s.id, "operator", Some(&event.id)).await?;
            found = true;
        }
    }
    if found { Ok(()) } else { Err(GraphError::new(404, "the incident has no such image or video")) }
}

/// The event an id stands for, once merges are followed.
async fn find(conn: &mut PgConnection, case_id: &str, event_id: &str) -> Result<Option<Entity>> {
    let root = root_of(conn, event_id).await?;
    let entity = match queries::get_entity(conn, &root).await {
        Ok(entity) => entity,
        Err(GraphError::Refused { status: 404, .. }) => return Ok(None),
        Err(e) => return Err(e),
    };
    let is_event = model().get(&entity.schema).is_some_and(|s| s.is_a(EVENT));
    Ok((entity.case_id == case_id && is_event).then_some(entity))
}

async fn existing(conn: &mut PgConnection, case_id: &str, event_id: &str) -> Result<Entity> {
    find(conn, case_id, event_id).await?.ok_or_else(|| GraphError::new(404, "incident not found"))
}

/// What the entity and those merged into it state, proposals and retracted values left out.
async fn live_statements(conn: &mut PgConnection, entity_id: &str) -> Result<Vec<Statement>> {
    let mut all = queries::statements_of(conn, entity_id, false).await?;
    all.retain(Statement::is_live);
    Ok(all)
}

/// The entity of an image or video that has none yet, as confirming a location makes it
/// (`heimdall-geoint`).
async fn media_entity(conn: &mut PgConnection, case_id: &str, items: &Items, sha256: &str) -> Result<String> {
    let mut props = Props::new();
    props.set("contentHash", [sha256]);
    let mut schema = "Image";
    if let Some(item) = items.get(sha256) {
        if item.mime.starts_with("video/") {
            schema = "Video";
        }
        props.set("mimeType", [item.mime.as_str()]);
        if let Some(name) = item.name.as_deref().filter(|n| !n.is_empty()) {
            props.set("fileName", [name]);
        }
    }
    let source = Source { evidence_sha256: Some(sha256.to_owned()), ..Source::operator() };
    Ok(write_entity(conn, case_id, schema, &props, &source, WriteOptions::default()).await?.entity.id)
}

/// Which entities stand for which images and videos of the case, by `contentHash`.
struct Pictures {
    /// Entity (merges followed) → the items it names, oldest statement first.
    by_entity: HashMap<String, Vec<String>>,
    /// Item → the first entity that names it.
    by_sha: HashMap<String, String>,
}

impl Pictures {
    async fn read(conn: &mut PgConnection, case_id: &str, items: &Items) -> Result<Self> {
        let rows = sqlx::query!(
            "SELECT entity_id, value FROM graph.statement \
             WHERE case_id = $1 AND prop = 'contentHash' AND retracted_at IS NULL \
               AND (ai_status IS NULL OR ai_status = 'accepted') ORDER BY id",
            case_id,
        )
        .fetch_all(&mut *conn)
        .await?;
        let roots = roots_of(conn, rows.iter().map(|r| r.entity_id.clone())).await?;
        let mut out = Self { by_entity: HashMap::new(), by_sha: HashMap::new() };
        for r in rows.into_iter().filter(|r| items.contains_key(&r.value)) {
            let Some(root) = roots.get(&r.entity_id) else { continue };
            out.by_sha.entry(r.value.clone()).or_insert_with(|| root.clone());
            out.by_entity.entry(root.clone()).or_default().push(r.value);
        }
        Ok(out)
    }

    fn of(&self, entity_id: &str) -> &[String] {
        self.by_entity.get(entity_id).map_or(&[], Vec::as_slice)
    }

    /// The media items the entity stands for, a frame or crop counting for its original.
    fn originals<'a>(&'a self, items: &'a Items, entity_id: &str) -> impl Iterator<Item = &'a str> {
        self.of(entity_id).iter().filter_map(|sha| live_original(items, sha))
    }

    fn entity_of(&self, sha256: &str) -> Option<&str> {
        self.by_sha.get(sha256).map(String::as_str)
    }
}

/// One live value of an `HdGeolocation`.
struct Stated {
    id: i64,
    prop: String,
    value: String,
    evidence: Option<String>,
    last_seen: OffsetDateTime,
}

/// The confirmed locations of the case by media item, newest first.
async fn locations(
    conn: &mut PgConnection,
    case_id: &str,
    items: &Items,
    pictures: &Pictures,
) -> Result<BTreeMap<String, Vec<ConfirmedLocation>>> {
    let rows = sqlx::query!(
        r#"SELECT st.id, st.entity_id, st.prop, st.value, st.last_seen, i.sha256 AS "evidence?"
           FROM graph.statement st
           JOIN graph.entity e ON e.id = st.entity_id
           LEFT JOIN evidence.item i
             ON i.case_id = st.case_id AND i.sha256 = st.evidence_sha256 AND i.deleted_at IS NULL
           WHERE e.case_id = $1 AND e.base_schema = $2 AND st.retracted_at IS NULL
             AND (st.ai_status IS NULL OR st.ai_status = 'accepted')"#,
        case_id,
        GEOLOCATION,
    )
    .fetch_all(&mut *conn)
    .await?;
    let roots = roots_of(
        conn,
        rows.iter()
            .map(|r| r.entity_id.clone())
            .chain(rows.iter().filter(|r| r.prop == "subject").map(|r| r.value.clone())),
    )
    .await?;
    let investigations: HashSet<String> =
        sqlx::query_scalar!("SELECT id FROM geoint.investigation WHERE case_id = $1", case_id)
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .collect();

    let mut stated: BTreeMap<String, Vec<Stated>> = BTreeMap::new();
    for r in rows {
        let entity = roots.get(&r.entity_id).cloned().unwrap_or(r.entity_id);
        let value =
            Stated { id: r.id, prop: r.prop, value: r.value, evidence: r.evidence, last_seen: r.last_seen };
        stated.entry(entity).or_default().push(value);
    }
    let mut out: BTreeMap<String, Vec<ConfirmedLocation>> = BTreeMap::new();
    for (entity_id, mut values) in stated {
        // Newest first.
        values.sort_by_key(|v| std::cmp::Reverse((v.last_seen, v.id)));
        let Some(place) = Place::of(&values) else { continue };
        let mut at: BTreeMap<&str, &str> = BTreeMap::new();
        for subject in values.iter().filter(|v| v.prop == "subject") {
            for sha in pictures.of(roots.get(&subject.value).unwrap_or(&subject.value)) {
                if let Some(original) = live_original(items, sha) {
                    at.entry(original).or_insert(sha);
                }
            }
        }
        let first = |prop: &str| values.iter().find(|v| v.prop == prop).map(|v| v.value.clone());
        for (original, subject) in at {
            out.entry(original.to_owned()).or_default().push(ConfirmedLocation {
                entity_id: entity_id.clone(),
                name: first("name").unwrap_or_default(),
                latitude: place.latitude,
                longitude: place.longitude,
                accuracy_m: place.accuracy_m,
                method: first("method"),
                confirmed_at: first("confirmedAt"),
                investigation_id: first("investigation").filter(|i| investigations.contains(i)),
                evidence_sha256: place.evidence.clone(),
                subject_sha256: subject.to_owned(),
            });
        }
    }
    for list in out.values_mut() {
        list.sort_by(|a, b| (&b.confirmed_at, &a.entity_id).cmp(&(&a.confirmed_at, &b.entity_id)));
    }
    Ok(out)
}

struct Place {
    latitude: f64,
    longitude: f64,
    accuracy_m: Option<f64>,
    evidence: Option<String>,
}

impl Place {
    /// The position of a location whose values come newest first. An investigation confirmed again
    /// adds its new values beside the old ones, so a latitude is read with the longitude of the same
    /// write; only when no write has both (one was corrected by hand) are the newest of each taken.
    fn of(values: &[Stated]) -> Option<Self> {
        let number = |v: &Stated, limit: f64| v.value.parse::<f64>().ok().filter(|n| n.abs() <= limit);
        let latitudes = values.iter().filter(|v| v.prop == "latitude" && number(v, 90.0).is_some());
        let longitudes = || values.iter().filter(|v| v.prop == "longitude" && number(v, 180.0).is_some());
        let mut newest = None;
        let mut pair = None;
        for lat in latitudes {
            newest = newest.or(Some(lat));
            if let Some(lon) = longitudes().find(|lon| lon.last_seen == lat.last_seen) {
                pair = Some((lat, lon));
                break;
            }
        }
        let (lat, lon) = pair.or_else(|| Some((newest?, longitudes().next()?)))?;
        let accuracy = values.iter().find(|v| v.prop == "accuracyM" && v.last_seen == lat.last_seen);
        Some(Self {
            latitude: number(lat, 90.0)?,
            longitude: number(lon, 180.0)?,
            accuracy_m: accuracy.and_then(|v| number(v, f64::MAX)).filter(|m| *m > 0.0),
            evidence: lat.evidence.clone(),
        })
    }
}

async fn named(conn: &mut PgConnection, ids: BTreeSet<String>) -> Result<Vec<OtherDocument>> {
    let ids: Vec<String> = ids.into_iter().collect();
    Ok(sqlx::query_as!(
        OtherDocument,
        "SELECT id AS entity_id, schema, caption FROM graph.entity WHERE id = ANY($1::varchar[]) \
         ORDER BY caption, id",
        &ids as &[String],
    )
    .fetch_all(&mut *conn)
    .await?)
}

/// Two items whose best estimates have no moment in common name each other.
fn mark_apart(media: &mut [IncidentMedia]) {
    for i in 0..media.len() {
        for j in i + 1..media.len() {
            if intersect(&media[i].media.best.windows, &media[j].media.best.windows).is_empty() {
                let (a, b) = (media[i].media.sha256.clone(), media[j].media.sha256.clone());
                media[i].apart_from.push(b);
                media[j].apart_from.push(a);
            }
        }
    }
}

fn together(media: &[IncidentMedia]) -> Option<Together> {
    if media.len() < 2 {
        return None;
    }
    let all = |windows: fn(&MediaTimeline) -> &[Span]| {
        media.iter().fold(vec![Span::ALWAYS], |left, m| intersect(&left, windows(&m.media)))
    };
    Some(Together { best: all(|m| &m.best.windows), firm: all(|m| &m.firm.windows) })
}

/// The greatest distance between two of the locations, on a sphere.
fn spread_m<'a>(locations: impl Iterator<Item = &'a ConfirmedLocation>) -> Option<f64> {
    let points: Vec<(f64, f64)> =
        locations.map(|l| (l.latitude.to_radians(), l.longitude.to_radians())).collect();
    let mut farthest: Option<f64> = None;
    for (i, a) in points.iter().enumerate() {
        for b in &points[i + 1..] {
            let half = |x: f64| (x / 2.0).sin().powi(2);
            let h = half(b.0 - a.0) + a.0.cos() * b.0.cos() * half(b.1 - a.1);
            let metres = 2.0 * EARTH_RADIUS_M * h.sqrt().min(1.0).asin();
            farthest = Some(farthest.map_or(metres, |f| f.max(metres)));
        }
    }
    farthest.map(f64::round)
}
