//! Bringing the loaded collections up to date.
//!
//! A collection is read whole and compared with what is stored: new and changed rows are written,
//! those no longer listed are deleted, all in one transaction. A daily refresh so writes little,
//! and a screening running meanwhile sees the old list until the new one is complete.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use heimdall_core::config::Settings;
use heimdall_core::timeutil::utcnow;
use heimdall_ftm::{Model, PropertyType, Schema, model};
use heimdall_store::Database;
use heimdall_store::audit::{self, Entry};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};
use tokio::sync::mpsc;

use crate::names::{Kind, Name};
use crate::score::identifier;
use crate::source::{Published, Source};
use crate::{Result, SanctionsError};

/// How rows are derived from the file. Raise it with any change to [`EntityRow`], [`ListingRow`] or
/// [`crate::names::Name::keys`], so that the next refresh writes every row again.
pub const LAYOUT: i32 = 1;
/// The advisory lock a refresh holds, so that two never run at once ("HESA").
const LOCK_KEY: i64 = 0x4845_5341;
/// Rows written by one statement.
pub(crate) const BATCH: usize = 1000;
/// What one row keeps of a long list or text.
const MAX_NAMES: usize = 100;
const MAX_VALUES: usize = 50;
const MAX_TEXT: usize = 2000;

/// Which collections a refresh looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    /// The configured ones (the command line), loaded before or not.
    Configured,
    /// Those of them that were loaded once and are due (the nightly job): the sanctions list daily,
    /// the far larger list of politically exposed people weekly. So nothing is downloaded until the
    /// operator has asked for it.
    Due,
}

/// What a refresh did to one collection.
#[derive(Debug)]
pub struct Refreshed {
    pub dataset: String,
    pub outcome: Result<Outcome>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// OpenSanctions has nothing newer.
    Current {
        version: String,
    },
    Loaded(Loaded),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Loaded {
    pub version: String,
    pub entities: u64,
    pub listings: u64,
    /// Entities written because they are new or changed, and entities no longer listed.
    pub written: u64,
    pub removed: u64,
}

/// Brings the collections up to date, one after the other. One that fails keeps what was loaded, and
/// its error is stored for the screens; the others go on.
pub async fn refresh(
    db: &Database,
    settings: &Settings,
    which: Which,
    say: &(dyn Fn(&str) + Send + Sync),
) -> Result<Vec<Refreshed>> {
    refresh_from(db, settings, &Source::from_settings(settings)?, which, say).await
}

/// [`refresh`] from a [`Source`] the caller built.
#[doc(hidden)]
pub async fn refresh_from(
    db: &Database,
    settings: &Settings,
    source: &Source,
    which: Which,
    say: &(dyn Fn(&str) + Send + Sync),
) -> Result<Vec<Refreshed>> {
    // Held until this transaction ends, which writes nothing.
    let mut lock = db.begin().await?;
    let free = sqlx::query_scalar!(r#"SELECT pg_try_advisory_xact_lock($1) AS "free!""#, LOCK_KEY)
        .fetch_one(&mut *lock)
        .await?;
    if !free {
        return Err(SanctionsError::Busy);
    }
    let known = sqlx::query!("SELECT name, checked_at, last_error FROM sanctions.dataset")
        .fetch_all(&mut *lock)
        .await?;
    let mut done = Vec::new();
    for dataset in &settings.sanctions.datasets {
        let row = known.iter().find(|r| r.name == *dataset);
        let due = row.is_some_and(|r| r.last_error.is_some() || is_due(dataset, r.checked_at, utcnow()));
        if which == Which::Due && !due {
            continue;
        }
        let outcome = refresh_one(db, settings, source, dataset, say).await;
        if let Err(e) = &outcome {
            let message: String = e.to_string().chars().take(500).collect();
            sqlx::query!("UPDATE sanctions.dataset SET last_error = $2 WHERE name = $1", dataset, message)
                .execute(db.pool())
                .await?;
        }
        done.push(Refreshed { dataset: dataset.clone(), outcome });
    }
    lock.rollback().await?;
    Ok(done)
}

fn is_due(dataset: &str, checked: OffsetDateTime, now: OffsetDateTime) -> bool {
    let every = if dataset == "sanctions" { Duration::DAY } else { Duration::WEEK };
    // The last check ended somewhat after its own start.
    now - checked > every - Duration::hours(4)
}

async fn refresh_one(
    db: &Database,
    settings: &Settings,
    source: &Source,
    dataset: &str,
    say: &(dyn Fn(&str) + Send + Sync),
) -> Result<Outcome> {
    source.ready().await?;
    let published = source.published(dataset).await?;
    let same = sqlx::query_scalar!(
        "UPDATE sanctions.dataset SET version = $2, checked_at = $5, last_error = NULL \
         WHERE name = $1 AND layout = $4 AND (version = $2 OR checksum = $3) RETURNING name",
        dataset,
        published.version,
        published.checksum,
        LAYOUT,
        utcnow(),
    )
    .fetch_optional(db.pool())
    .await?;
    if same.is_some() {
        return Ok(Outcome::Current { version: published.version });
    }
    say(&format!(
        "{dataset}: downloading version {} ({:.0} MB)",
        published.version,
        published.size as f64 / 1e6
    ));
    let dir = settings.sanctions_dir();
    tokio::fs::create_dir_all(&dir).await?;
    let file = PartFile(dir.join(format!("{dataset}.ftm.json.part")));
    source.download(&published, &file.0).await?;
    say(&format!("{dataset}: loading"));
    let mut tx = db.begin().await?;
    let loaded = load(&mut tx, dataset, &published, &file.0).await?;
    tx.commit().await?;
    tracing::info!(
        module = "sanctions",
        dataset,
        version = loaded.version,
        entities = loaded.entities,
        written = loaded.written,
        removed = loaded.removed,
        "sanctions.loaded"
    );
    Ok(Outcome::Loaded(loaded))
}

/// The downloaded file, deleted when it was read or the refresh failed.
pub(crate) struct PartFile(pub PathBuf);

impl Drop for PartFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// One line of the file: a FollowTheMoney entity.
#[derive(Deserialize)]
pub(crate) struct Line {
    pub id: String,
    pub schema: String,
    #[serde(default)]
    pub caption: String,
    #[serde(default)]
    pub properties: HashMap<String, Vec<String>>,
    #[serde(default)]
    datasets: Vec<String>,
    target: Option<bool>,
    last_change: Option<String>,
}

#[derive(Debug, Serialize)]
struct EntityRow {
    id: String,
    schema: String,
    caption: String,
    names: Vec<String>,
    weak_names: Vec<String>,
    birth_dates: Vec<String>,
    countries: Vec<String>,
    genders: Vec<String>,
    topics: Vec<String>,
    positions: Vec<String>,
    sources: Vec<String>,
    last_change: Option<String>,
    name_keys: Vec<String>,
    identifiers: Vec<String>,
}

#[derive(Debug, Serialize)]
struct ListingRow {
    id: String,
    entity_id: String,
    authority: Option<String>,
    program: Option<String>,
    reason: Option<String>,
    status: Option<String>,
    start_date: Option<String>,
    end_date: Option<String>,
    source_url: Option<String>,
}

/// A row as it is written, with the hash that tells whether it changed.
#[derive(Serialize)]
pub(crate) struct Hashed<T> {
    #[serde(flatten)]
    pub row: T,
    pub content_hash: i64,
}

impl<T: Serialize> Hashed<T> {
    pub fn new(row: T) -> Result<Self> {
        let text = serde_json::to_vec(&row).map_err(|e| SanctionsError::Data(e.to_string()))?;
        let digest = Sha256::digest(&text);
        let mut head = [0_u8; 8];
        head.copy_from_slice(&digest[..8]);
        Ok(Self { row, content_hash: i64::from_be_bytes(head) })
    }
}

/// Whether the schema is a person, company or other organisation, and which.
pub(crate) fn kind_of(schema: &Schema) -> Option<Kind> {
    if schema.is_a("Person") {
        Some(Kind::Person)
    } else if schema.is_a("LegalEntity") {
        Some(Kind::Organisation)
    } else {
        None
    }
}

pub(crate) const NAME_PROPS: [&str; 3] = ["name", "alias", "previousName"];
pub(crate) const WEAK_NAME_PROPS: [&str; 2] = ["weakAlias", "abbreviation"];

/// Text Postgres can hold, cut to `max` characters.
pub(crate) fn text(value: &str, max: usize) -> String {
    value.chars().filter(|c| *c != '\0').take(max).collect()
}

pub(crate) fn values(line: &Line, props: &[&str], max: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for value in props.iter().filter_map(|p| line.properties.get(*p)).flatten() {
        let value = text(value, 500);
        if !value.trim().is_empty() && !out.contains(&value) && out.len() < max {
            out.push(value);
        }
    }
    out
}

/// The values of every property of one type, in the form `form` gives, sorted.
pub(crate) fn typed(
    line: &Line,
    schema: &Schema,
    kind: PropertyType,
    form: impl Fn(&str) -> Option<String>,
) -> Vec<String> {
    let mut out: Vec<String> = line
        .properties
        .iter()
        .filter(|(name, _)| schema.get(name).is_some_and(|p| p.prop_type == kind))
        .flat_map(|(_, values)| values)
        .filter_map(|v| form(&text(v, 500)))
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// The row of a listed person, company or organisation; `None` for anything else, and for those the
/// collection only mentions (neither a target nor marked with a risk).
fn entity_row(model: &Model, line: &Line) -> Option<EntityRow> {
    let schema = model.get(&line.schema)?;
    let kind = kind_of(schema)?;
    let mut topics = values(line, &["topics"], MAX_VALUES);
    topics.sort_unstable();
    if topics.is_empty() && line.target == Some(false) {
        return None;
    }
    let mut names = values(line, &NAME_PROPS, MAX_NAMES);
    let caption = text(&line.caption, 500);
    if names.is_empty() && !caption.is_empty() {
        names.push(caption.clone());
    }
    let weak_names = values(line, &WEAK_NAME_PROPS, MAX_NAMES);
    let mut name_keys: Vec<String> = names.iter().flat_map(|n| Name::new(n, kind).keys()).collect();
    // A weak alias counts only when it is the same.
    name_keys.extend(
        weak_names
            .iter()
            .map(|n| Name::new(n, kind))
            .filter(|n| !n.joined.is_empty())
            .map(|n| n.joined_key()),
    );
    name_keys.sort_unstable();
    name_keys.dedup();
    let mut birth_dates = values(line, &["birthDate"], MAX_VALUES);
    birth_dates.sort_unstable();
    let mut sources: Vec<String> = line.datasets.iter().map(|d| text(d, 100)).collect();
    sources.sort_unstable();
    Some(EntityRow {
        id: line.id.clone(),
        schema: line.schema.clone(),
        caption: if caption.is_empty() { names.first().cloned().unwrap_or_default() } else { caption },
        names,
        weak_names,
        birth_dates,
        countries: typed(line, schema, PropertyType::Country, |c| Some(c.to_lowercase())),
        genders: typed(line, schema, PropertyType::Gender, |g| Some(g.to_lowercase())),
        topics,
        positions: values(line, &["position"], MAX_VALUES),
        sources,
        last_change: line.last_change.as_deref().map(|d| text(d, 32)),
        name_keys,
        identifiers: typed(line, schema, PropertyType::Identifier, identifier),
    })
}

fn listing_row(line: &Line) -> Option<ListingRow> {
    let first = |prop: &str, max: usize| {
        line.properties.get(prop)?.iter().map(|v| text(v, max)).find(|v| !v.trim().is_empty())
    };
    // The earliest start and the latest end, as OpenSanctions reads several.
    let dates = |prop: &str| line.properties.get(prop).into_iter().flatten().map(|v| text(v, 32));
    let entity_id = first("entity", 255)?;
    Some(ListingRow {
        id: line.id.clone(),
        entity_id,
        authority: first("authority", 500),
        program: first("program", MAX_TEXT),
        reason: first("reason", MAX_TEXT),
        status: first("status", 200),
        start_date: dates("startDate").min().or_else(|| dates("listingDate").min()),
        end_date: dates("endDate").max(),
        source_url: first("sourceUrl", MAX_TEXT)
            .filter(|u| u.starts_with("https://") || u.starts_with("http://")),
    })
}

/// Rows from the reading thread to the writing one.
enum Part {
    Entities(Vec<Hashed<EntityRow>>),
    Listings(Vec<Hashed<ListingRow>>),
}

/// Reads the file twice: the entities first, then the designations of those that were kept.
fn read(path: &Path, send: &mpsc::Sender<Part>) -> Result<()> {
    let model = model();
    let mut kept: HashSet<String> = HashSet::new();
    let mut batch = Vec::with_capacity(BATCH);
    let gone = || SanctionsError::Data("the load was given up".to_owned());
    each_line(path, |line| {
        let Some(row) = entity_row(model, &line) else { return Ok(()) };
        if row.id.is_empty() || row.id.len() > 255 || !kept.insert(row.id.clone()) {
            return Ok(());
        }
        batch.push(Hashed::new(row)?);
        if batch.len() == BATCH {
            send.blocking_send(Part::Entities(std::mem::take(&mut batch))).map_err(|_| gone())?;
        }
        Ok(())
    })?;
    send.blocking_send(Part::Entities(batch)).map_err(|_| gone())?;
    let mut seen: HashSet<String> = HashSet::new();
    let mut batch = Vec::with_capacity(BATCH);
    each_line(path, |line| {
        if line.schema != "Sanction" {
            return Ok(());
        }
        let Some(row) = listing_row(&line) else { return Ok(()) };
        if !kept.contains(&row.entity_id) || row.id.len() > 255 || !seen.insert(row.id.clone()) {
            return Ok(());
        }
        batch.push(Hashed::new(row)?);
        if batch.len() == BATCH {
            send.blocking_send(Part::Listings(std::mem::take(&mut batch))).map_err(|_| gone())?;
        }
        Ok(())
    })?;
    send.blocking_send(Part::Listings(batch)).map_err(|_| gone())
}

pub(crate) fn each_line(path: &Path, mut f: impl FnMut(Line) -> Result<()>) -> Result<()> {
    let mut reader = BufReader::with_capacity(1 << 20, std::fs::File::open(path)?);
    let (mut buffer, mut number) = (Vec::new(), 0_u64);
    loop {
        buffer.clear();
        if reader.read_until(b'\n', &mut buffer)? == 0 {
            return Ok(());
        }
        number += 1;
        if buffer.trim_ascii().is_empty() {
            continue;
        }
        let line: Line = serde_json::from_slice(&buffer)
            .map_err(|e| SanctionsError::Data(format!("line {number} of the file can't be read: {e}")))?;
        f(line)?;
    }
}

/// Makes the stored collection equal to the file, in the caller's transaction.
async fn load(conn: &mut PgConnection, dataset: &str, published: &Published, path: &Path) -> Result<Loaded> {
    let now = utcnow();
    sqlx::query!(
        "INSERT INTO sanctions.dataset (name, title, version, checksum, layout, entities, listings, loaded_at, checked_at) \
         VALUES ($1, $2, $3, $4, $5, 0, 0, $6, $6) \
         ON CONFLICT (name) DO UPDATE SET title = excluded.title, version = excluded.version, \
         checksum = excluded.checksum, layout = excluded.layout, loaded_at = excluded.loaded_at, \
         checked_at = excluded.checked_at, last_error = NULL",
        dataset,
        text(&published.title, 200),
        published.version,
        published.checksum,
        LAYOUT,
        now,
    )
    .execute(&mut *conn)
    .await?;
    // What is stored now; whatever is left in these at the end is no longer listed.
    let mut entities: HashMap<String, i64> =
        sqlx::query!("SELECT id, content_hash FROM sanctions.entity WHERE dataset = $1", dataset)
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .map(|r| (r.id, r.content_hash))
            .collect();
    let mut listings: HashMap<String, i64> =
        sqlx::query!("SELECT id, content_hash FROM sanctions.listing WHERE dataset = $1", dataset)
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .map(|r| (r.id, r.content_hash))
            .collect();

    let (send, mut receive) = mpsc::channel::<Part>(4);
    let path = path.to_owned();
    let reader = tokio::task::spawn_blocking(move || read(&path, &send));
    let mut loaded = Loaded { version: published.version.clone(), ..Loaded::default() };
    while let Some(part) = receive.recv().await {
        match part {
            Part::Entities(rows) => {
                loaded.entities += rows.len() as u64;
                let changed: Vec<_> =
                    rows.into_iter().filter(|r| entities.remove(&r.row.id) != Some(r.content_hash)).collect();
                loaded.written += changed.len() as u64;
                write_entities(conn, dataset, &changed).await?;
            }
            Part::Listings(rows) => {
                loaded.listings += rows.len() as u64;
                let changed: Vec<_> =
                    rows.into_iter().filter(|r| listings.remove(&r.row.id) != Some(r.content_hash)).collect();
                write_listings(conn, dataset, &changed).await?;
            }
        }
    }
    reader.await.map_err(|e| SanctionsError::Data(e.to_string()))??;
    // Complete by its checksum, but without anyone in it: not a list to replace the old one with.
    if loaded.entities == 0 {
        return Err(SanctionsError::Data(format!("{dataset} lists no people or companies")));
    }

    let gone: Vec<String> = listings.into_keys().collect();
    for ids in gone.chunks(BATCH) {
        sqlx::query!(
            "DELETE FROM sanctions.listing WHERE dataset = $1 AND id = ANY($2::varchar[])",
            dataset,
            ids
        )
        .execute(&mut *conn)
        .await?;
    }
    let gone: Vec<String> = entities.into_keys().collect();
    loaded.removed = gone.len() as u64;
    for ids in gone.chunks(BATCH) {
        sqlx::query!(
            "DELETE FROM sanctions.entity WHERE dataset = $1 AND id = ANY($2::varchar[])",
            dataset,
            ids
        )
        .execute(&mut *conn)
        .await?;
    }
    sqlx::query!(
        "UPDATE sanctions.dataset SET entities = $2, listings = $3 WHERE name = $1",
        dataset,
        i64::try_from(loaded.entities).unwrap_or(i64::MAX),
        i64::try_from(loaded.listings).unwrap_or(i64::MAX),
    )
    .execute(&mut *conn)
    .await?;
    // What a screening finds depends on the list it was held against, so the log says when it changed.
    let mut entry = Entry::new("system", "sanctions.load").subject("sanctions_dataset", dataset);
    if let serde_json::Value::Object(details) = json!({
        "version": loaded.version, "sha1": published.checksum, "entities": loaded.entities,
        "listings": loaded.listings, "written": loaded.written, "removed": loaded.removed,
    }) {
        entry.details = details;
    }
    audit::append(conn, entry).await.map_err(|e| SanctionsError::Data(e.to_string()))?;
    Ok(loaded)
}

async fn write_entities(conn: &mut PgConnection, dataset: &str, rows: &[Hashed<EntityRow>]) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let rows = serde_json::to_string(rows).map_err(|e| SanctionsError::Data(e.to_string()))?;
    sqlx::query!(
        "INSERT INTO sanctions.entity (dataset, id, schema, caption, names, weak_names, birth_dates, countries, \
         genders, topics, positions, sources, last_change, name_keys, identifiers, content_hash) \
         SELECT $1, r.id, r.schema, r.caption, r.names, r.weak_names, r.birth_dates, r.countries, \
         r.genders, r.topics, r.positions, r.sources, r.last_change, r.name_keys, r.identifiers, r.content_hash \
         FROM json_to_recordset($2::text::json) AS r(id text, schema text, caption text, names text[], \
         weak_names text[], birth_dates text[], countries text[], genders text[], topics text[], positions text[], \
         sources text[], last_change text, name_keys text[], identifiers text[], content_hash bigint) \
         ON CONFLICT (dataset, id) DO UPDATE SET schema = excluded.schema, caption = excluded.caption, \
         names = excluded.names, weak_names = excluded.weak_names, birth_dates = excluded.birth_dates, \
         countries = excluded.countries, genders = excluded.genders, topics = excluded.topics, \
         positions = excluded.positions, sources = excluded.sources, last_change = excluded.last_change, \
         name_keys = excluded.name_keys, identifiers = excluded.identifiers, content_hash = excluded.content_hash",
        dataset,
        rows,
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

async fn write_listings(conn: &mut PgConnection, dataset: &str, rows: &[Hashed<ListingRow>]) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let rows = serde_json::to_string(rows).map_err(|e| SanctionsError::Data(e.to_string()))?;
    sqlx::query!(
        "INSERT INTO sanctions.listing (dataset, id, entity_id, authority, program, reason, status, start_date, \
         end_date, source_url, content_hash) \
         SELECT $1, r.id, r.entity_id, r.authority, r.program, r.reason, r.status, r.start_date, r.end_date, \
         r.source_url, r.content_hash \
         FROM json_to_recordset($2::text::json) AS r(id text, entity_id text, authority text, program text, \
         reason text, status text, start_date text, end_date text, source_url text, content_hash bigint) \
         ON CONFLICT (dataset, id) DO UPDATE SET entity_id = excluded.entity_id, authority = excluded.authority, \
         program = excluded.program, reason = excluded.reason, status = excluded.status, \
         start_date = excluded.start_date, end_date = excluded.end_date, source_url = excluded.source_url, \
         content_hash = excluded.content_hash",
        dataset,
        rows,
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}
