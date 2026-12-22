//! Bringing the shelf up to date.
//!
//! As [`crate::load`] does it: the file is compared with what is stored, and only the differences are
//! written, in one transaction per dataset. These files have millions of rows, so what is stored is held
//! in memory as numbers (16 bytes a row), and the file is read once.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;

use heimdall_core::config::{ReferenceDataset, Settings};
use heimdall_core::timeutil::utcnow;
use heimdall_ftm::{Model, PropertyType, Schema, model};
use heimdall_store::Database;
use heimdall_store::audit::{self, Entry};
use serde::Serialize;
use serde_json::json;
use sqlx::PgConnection;
use time::Duration;
use tokio::sync::mpsc;

use super::Properties;
use crate::load::{
    BATCH, Hashed, Line, NAME_PROPS, PartFile, WEAK_NAME_PROPS, each_line, kind_of, text, typed,
};
use crate::names::{Kind, Name};
use crate::score::identifier;
use crate::source::{Published, Source};
use crate::{Result, SanctionsError, Which};

/// How rows are derived from the file. Raise it with any change to [`RecordRow`], [`LinkRow`] or
/// [`crate::names::Name::keys`], so that the next refresh writes every row again.
pub const LAYOUT: i32 = 1;
/// The advisory lock a refresh holds, so that two never run at once ("HERF").
const LOCK_KEY: i64 = 0x4845_5246;
/// How long an edition is taken for current before the publisher is asked again.
const EVERY: Duration = Duration::WEEK;
/// What one row keeps of a long list or text.
const MAX_VALUES: usize = 100;
const MAX_TEXT: usize = 2000;

/// What a refresh did to one dataset.
#[derive(Debug)]
pub struct Refreshed {
    pub dataset: String,
    pub outcome: Result<Outcome>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The publisher has nothing newer.
    Current {
        version: String,
    },
    Loaded(Loaded),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Loaded {
    pub version: String,
    pub records: u64,
    pub links: u64,
    /// Rows written because they are new or changed, and rows no longer published.
    pub written: u64,
    pub removed: u64,
}

/// Brings the datasets up to date, one after the other. One that fails keeps what was loaded, and its
/// error is stored for the screens; the others go on.
pub async fn refresh(
    db: &Database,
    settings: &Settings,
    which: Which,
    say: &(dyn Fn(&str) + Send + Sync),
) -> Result<Vec<Refreshed>> {
    let source = Source::over(settings, &settings.reference.route)?;
    refresh_from(db, settings, &source, which, say).await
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
    let known = sqlx::query!("SELECT name, checked_at, last_error FROM reference.dataset")
        .fetch_all(&mut *lock)
        .await?;
    let mut done = Vec::new();
    for dataset in &settings.reference.datasets {
        // The last check ended somewhat after its own start.
        let due = known
            .iter()
            .find(|r| r.name == dataset.name)
            .is_some_and(|r| r.last_error.is_some() || utcnow() - r.checked_at > EVERY - Duration::hours(4));
        if which == Which::Due && !due {
            continue;
        }
        let outcome = refresh_one(db, settings, source, dataset, say).await;
        if let Err(e) = &outcome {
            let message = text(&e.to_string(), 500);
            sqlx::query!(
                "UPDATE reference.dataset SET last_error = $2 WHERE name = $1",
                dataset.name,
                message
            )
            .execute(db.pool())
            .await?;
        }
        done.push(Refreshed { dataset: dataset.name.clone(), outcome });
    }
    lock.rollback().await?;
    Ok(done)
}

async fn refresh_one(
    db: &Database,
    settings: &Settings,
    source: &Source,
    dataset: &ReferenceDataset,
    say: &(dyn Fn(&str) + Send + Sync),
) -> Result<Outcome> {
    let name = dataset.name.as_str();
    // The name is part of a file name here and of every import from the dataset.
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_';
    if name.is_empty() || name.len() > 64 || !name.bytes().all(plain) {
        let message = format!("{name:?} is not a dataset name: small letters, digits and _, up to 64");
        return Err(SanctionsError::Data(message));
    }
    source.ready().await?;
    let published = match &dataset.url {
        Some(url) => source.published_at(name, url).await?,
        None => source.published(name).await?,
    };
    let same = sqlx::query_scalar!(
        "UPDATE reference.dataset SET version = $2, published_on = $6, file_url = $7, checked_at = $5, \
         last_error = NULL WHERE name = $1 AND layout = $4 AND (version = $2 OR checksum = $3) RETURNING name",
        name,
        published.version,
        published.checksum,
        LAYOUT,
        utcnow(),
        published.published_on,
        published.url,
    )
    .fetch_optional(db.pool())
    .await?;
    if same.is_some() {
        return Ok(Outcome::Current { version: published.version });
    }
    say(&format!(
        "{name}: downloading version {} ({:.0} MB)",
        published.version,
        published.size as f64 / 1e6
    ));
    let dir = settings.sanctions_dir();
    tokio::fs::create_dir_all(&dir).await?;
    let file = PartFile(dir.join(format!("reference-{name}.ftm.json.part")));
    source.download(&published, &file.0).await?;
    say(&format!("{name}: loading"));
    let mut tx = db.begin().await?;
    let loaded = load(&mut tx, name, &published, &file.0).await?;
    tx.commit().await?;
    tracing::info!(
        module = "reference",
        dataset = name,
        version = loaded.version,
        records = loaded.records,
        links = loaded.links,
        written = loaded.written,
        removed = loaded.removed,
        "reference.loaded"
    );
    Ok(Outcome::Loaded(loaded))
}

/// A thing of the dataset.
#[derive(Debug, Serialize)]
struct RecordRow {
    id: String,
    schema: String,
    caption: String,
    properties: Properties,
    name_keys: Vec<String>,
    identifiers: Vec<String>,
}

/// What the dataset says between things, or about one.
#[derive(Debug, Serialize)]
struct LinkRow {
    id: String,
    schema: String,
    ends: Vec<String>,
    properties: Properties,
}

enum Row {
    Record(RecordRow),
    Link(LinkRow),
}

/// What a line becomes; `None` for a schema this version doesn't know and for a link that names nothing.
fn row(model: &Model, line: &Line) -> Option<Row> {
    let schema = model.get(&line.schema)?;
    if line.id.is_empty() || line.id.len() > 255 || line.id.contains('\0') {
        return None;
    }
    let properties = properties(schema, line);
    let id = line.id.clone();
    if !schema.is_a("Thing") {
        let mut ends: Vec<String> = named(schema, &properties).map(str::to_owned).collect();
        ends.sort_unstable();
        ends.dedup();
        return (!ends.is_empty())
            .then(|| Row::Link(LinkRow { id, schema: schema.name.clone(), ends, properties }));
    }
    let caption = text(&line.caption, 500);
    let (mut name_keys, mut identifiers) = (Vec::new(), Vec::new());
    if let Some(kind) = kind_of(schema) {
        name_keys = keys(&properties, &caption, kind);
        if schema.name == "LegalEntity" {
            // It may be a person, whose name has no company forms in it ("Le", "As", "Das").
            name_keys.extend(keys(&properties, &caption, Kind::Person));
        }
        name_keys.sort_unstable();
        name_keys.dedup();
        identifiers = typed(line, schema, PropertyType::Identifier, identifier);
    }
    Some(Row::Record(RecordRow {
        id,
        schema: schema.name.clone(),
        caption,
        properties,
        name_keys,
        identifiers,
    }))
}

/// The values of the properties the schema has.
fn properties(schema: &Schema, line: &Line) -> Properties {
    line.properties
        .iter()
        .filter(|(name, _)| schema.get(name).is_some_and(|p| !p.stub))
        .filter_map(|(name, values)| {
            let mut kept: Vec<String> = Vec::new();
            for value in values.iter().map(|v| text(v, MAX_TEXT)).filter(|v| !v.trim().is_empty()) {
                if kept.len() < MAX_VALUES && !kept.contains(&value) {
                    kept.push(value);
                }
            }
            (!kept.is_empty()).then(|| (name.clone(), kept))
        })
        .collect()
}

/// The records these properties name.
pub(super) fn named<'a>(schema: &'a Schema, properties: &'a Properties) -> impl Iterator<Item = &'a str> {
    let entities =
        |name: &str| schema.get(name).is_some_and(|p| p.prop_type == PropertyType::Entity && !p.stub);
    properties.iter().filter(move |(name, _)| entities(name)).flat_map(|(_, v)| v).map(String::as_str)
}

fn keys(properties: &Properties, caption: &str, kind: Kind) -> Vec<String> {
    let names = super::find::names_of(properties, caption, &NAME_PROPS);
    let mut keys: Vec<String> = names.iter().flat_map(|n| Name::new(n, kind).keys()).collect();
    // A weak alias counts only when it is the same.
    let weak = super::find::names_of(properties, "", &WEAK_NAME_PROPS);
    let weak = weak.iter().map(|n| Name::new(n, kind)).filter(|n| !n.joined.is_empty());
    keys.extend(weak.map(|n| n.joined_key()));
    keys
}

/// Rows from the reading thread to the writing one.
enum Part {
    Records(Vec<Hashed<RecordRow>>),
    Links(Vec<Hashed<LinkRow>>),
}

/// An id as it is remembered: millions of them as text would take a gigabyte. That two of ten million
/// ids get one number has a chance of 1 in 300,000.
fn number(id: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    id.hash(&mut hasher);
    hasher.finish()
}

fn read(path: &Path, send: &mpsc::Sender<Part>) -> Result<()> {
    let model = model();
    let gone = || SanctionsError::Data("the load was given up".to_owned());
    let mut seen: HashSet<u64> = HashSet::new();
    let (mut records, mut links) = (Vec::with_capacity(BATCH), Vec::with_capacity(BATCH));
    each_line(path, |line| {
        let Some(row) = row(model, &line) else { return Ok(()) };
        if !seen.insert(number(&line.id)) {
            return Ok(());
        }
        match row {
            Row::Record(row) => records.push(Hashed::new(row)?),
            Row::Link(row) => links.push(Hashed::new(row)?),
        }
        if records.len() == BATCH {
            send.blocking_send(Part::Records(std::mem::take(&mut records))).map_err(|_| gone())?;
        }
        if links.len() == BATCH {
            send.blocking_send(Part::Links(std::mem::take(&mut links))).map_err(|_| gone())?;
        }
        Ok(())
    })?;
    send.blocking_send(Part::Records(records)).map_err(|_| gone())?;
    send.blocking_send(Part::Links(links)).map_err(|_| gone())
}

/// Makes the stored dataset equal to the file, in the caller's transaction.
async fn load(conn: &mut PgConnection, name: &str, published: &Published, path: &Path) -> Result<Loaded> {
    // New entries of the word indexes are sorted in bigger portions.
    sqlx::query("SET LOCAL gin_pending_list_limit = '64MB'").execute(&mut *conn).await?;
    let id = sqlx::query_scalar!(
        "INSERT INTO reference.dataset (name, title, publisher, version, published_on, file_url, checksum, layout, \
         records, links, loaded_at, checked_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 0, 0, $9, $9) \
         ON CONFLICT (name) DO UPDATE SET title = excluded.title, publisher = excluded.publisher, \
         version = excluded.version, published_on = excluded.published_on, file_url = excluded.file_url, \
         checksum = excluded.checksum, layout = excluded.layout, loaded_at = excluded.loaded_at, \
         checked_at = excluded.checked_at, last_error = NULL RETURNING id",
        name,
        text(&published.title, 200),
        published.publisher.as_deref().map(|p| text(p, 200)),
        published.version,
        published.published_on,
        published.url,
        published.checksum,
        LAYOUT,
        utcnow(),
    )
    .fetch_one(&mut *conn)
    .await?;
    let mut records = stored(conn, id, Table::Record).await?;
    let mut links = stored(conn, id, Table::Link).await?;

    let (send, mut receive) = mpsc::channel::<Part>(4);
    let path = path.to_owned();
    let reader = tokio::task::spawn_blocking(move || read(&path, &send));
    let mut loaded = Loaded { version: published.version.clone(), ..Loaded::default() };
    while let Some(part) = receive.recv().await {
        match part {
            Part::Records(mut rows) => {
                loaded.records += rows.len() as u64;
                rows.retain(|r| records.remove(&number(&r.row.id)) != Some(r.content_hash));
                loaded.written += rows.len() as u64;
                write_records(conn, id, &rows).await?;
            }
            Part::Links(mut rows) => {
                loaded.links += rows.len() as u64;
                rows.retain(|r| links.remove(&number(&r.row.id)) != Some(r.content_hash));
                loaded.written += rows.len() as u64;
                write_links(conn, id, &rows).await?;
            }
        }
    }
    reader.await.map_err(|e| SanctionsError::Data(e.to_string()))??;
    // Complete by its checksum, but empty: not an edition to replace the old one with.
    if loaded.records == 0 {
        return Err(SanctionsError::Data(format!("{name} holds no entities this version can read")));
    }
    loaded.removed = remove(conn, id, Table::Record, &records).await?;
    loaded.removed += remove(conn, id, Table::Link, &links).await?;
    sqlx::query!(
        "UPDATE reference.dataset SET records = $2, links = $3 WHERE id = $1",
        id,
        i64::try_from(loaded.records).unwrap_or(i64::MAX),
        i64::try_from(loaded.links).unwrap_or(i64::MAX),
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query("SELECT reference.refresh_statistics()").execute(&mut *conn).await?;
    let mut entry = Entry::new("system", "reference.load").subject("reference_dataset", name);
    if let serde_json::Value::Object(details) = json!({
        "version": loaded.version, "sha1": published.checksum, "records": loaded.records,
        "links": loaded.links, "written": loaded.written, "removed": loaded.removed,
    }) {
        entry.details = details;
    }
    audit::append(conn, entry).await.map_err(|e| SanctionsError::Data(e.to_string()))?;
    Ok(loaded)
}

#[derive(Clone, Copy)]
enum Table {
    Record,
    Link,
}

/// Rows read at once when all of a dataset's ids are gone through.
const PAGE: i64 = 50_000;

/// A page of the ids of a table, in order, with their hashes.
async fn ids(conn: &mut PgConnection, dataset: i16, table: Table, after: &str) -> Result<Vec<(String, i64)>> {
    Ok(match table {
        Table::Record => sqlx::query!(
            "SELECT id, content_hash FROM reference.record WHERE dataset_id = $1 AND id > $2 ORDER BY id LIMIT $3",
            dataset,
            after,
            PAGE
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|r| (r.id, r.content_hash))
        .collect(),
        Table::Link => sqlx::query!(
            "SELECT id, content_hash FROM reference.link WHERE dataset_id = $1 AND id > $2 ORDER BY id LIMIT $3",
            dataset,
            after,
            PAGE
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|r| (r.id, r.content_hash))
        .collect(),
    })
}

/// What is stored now. Whatever is left in it at the end is no longer published.
async fn stored(conn: &mut PgConnection, dataset: i16, table: Table) -> Result<HashMap<u64, i64>> {
    let mut out = HashMap::new();
    let mut after = String::new();
    loop {
        let page = ids(conn, dataset, table, &after).await?;
        let Some((last, _)) = page.last() else { return Ok(out) };
        after.clone_from(last);
        out.extend(page.into_iter().map(|(id, hash)| (number(&id), hash)));
    }
}

async fn remove(
    conn: &mut PgConnection,
    dataset: i16,
    table: Table,
    gone: &HashMap<u64, i64>,
) -> Result<u64> {
    let (mut removed, mut after) = (0, String::new());
    while !gone.is_empty() {
        let page = ids(conn, dataset, table, &after).await?;
        let Some((last, _)) = page.last() else { break };
        after.clone_from(last);
        let ids: Vec<String> =
            page.into_iter().map(|(id, _)| id).filter(|id| gone.contains_key(&number(id))).collect();
        if ids.is_empty() {
            continue;
        }
        let done = match table {
            Table::Record => {
                sqlx::query!(
                    "DELETE FROM reference.record WHERE dataset_id = $1 AND id = ANY($2::varchar[])",
                    dataset,
                    &ids
                )
                .execute(&mut *conn)
                .await?
            }
            Table::Link => {
                sqlx::query!(
                    "DELETE FROM reference.link WHERE dataset_id = $1 AND id = ANY($2::varchar[])",
                    dataset,
                    &ids
                )
                .execute(&mut *conn)
                .await?
            }
        };
        removed += done.rows_affected();
    }
    Ok(removed)
}

async fn write_records(conn: &mut PgConnection, dataset: i16, rows: &[Hashed<RecordRow>]) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let rows = serde_json::to_string(rows).map_err(|e| SanctionsError::Data(e.to_string()))?;
    sqlx::query!(
        "INSERT INTO reference.record (dataset_id, id, schema, caption, properties, name_keys, identifiers, \
         content_hash) \
         SELECT $1, r.id, r.schema, r.caption, r.properties, r.name_keys, r.identifiers, r.content_hash \
         FROM json_to_recordset($2::text::json) AS r(id text, schema text, caption text, properties jsonb, \
         name_keys text[], identifiers text[], content_hash bigint) \
         ON CONFLICT (dataset_id, id) DO UPDATE SET schema = excluded.schema, caption = excluded.caption, \
         properties = excluded.properties, name_keys = excluded.name_keys, identifiers = excluded.identifiers, \
         content_hash = excluded.content_hash",
        dataset,
        rows,
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

async fn write_links(conn: &mut PgConnection, dataset: i16, rows: &[Hashed<LinkRow>]) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let rows = serde_json::to_string(rows).map_err(|e| SanctionsError::Data(e.to_string()))?;
    sqlx::query!(
        "INSERT INTO reference.link (dataset_id, id, schema, ends, properties, content_hash) \
         SELECT $1, r.id, r.schema, r.ends, r.properties, r.content_hash \
         FROM json_to_recordset($2::text::json) AS r(id text, schema text, ends text[], properties jsonb, \
         content_hash bigint) \
         ON CONFLICT (dataset_id, id) DO UPDATE SET schema = excluded.schema, ends = excluded.ends, \
         properties = excluded.properties, content_hash = excluded.content_hash",
        dataset,
        rows,
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}
