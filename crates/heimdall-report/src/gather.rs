//! The selection worked out and read from the database.
//!
//! Everything is read on one connection inside the caller's snapshot, so the report, the graph
//! stream and the audit rows describe the case at one moment. What was not chosen stays out: a link
//! to it is counted, never named.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Read;

use ::time::OffsetDateTime;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_evidence::timestamp;
use heimdall_ftm::{PropertyType, model};
use heimdall_geoint::bundle;
use heimdall_graph::routes::output::time;
use heimdall_graph::service::clusters_of;
use heimdall_graph::stream::{self, Export, Vocabulary};
use heimdall_graph::{GraphError, models::Edge};
use heimdall_store::audit::{self, AuditError, AuditRow, ChainReport};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;

use crate::dossier::freeze::{self, Frozen};
use crate::input::{EvidencePick, ExportInput, Pick};
use crate::narrative::{self, Told};
use crate::run::ADAPTER;

/// The schema of a confirmed location (docs/13 §7).
pub const GEOLOCATION: &str = "HdGeolocation";
/// A bundle's manifest is a page of JSON and its trail a few hundred; anything bigger isn't one.
const MAX_JSON: u64 = 16 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum GatherError {
    #[error("case not found")]
    NoCase,
    /// Something chosen can't be exported. `field` is the input's.
    #[error("{message}")]
    Refused { field: &'static str, message: String },
    /// A file of the evidence store that isn't what was captured.
    #[error("{0}")]
    Evidence(String),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Graph(#[from] GraphError),
    #[error(transparent)]
    Audit(#[from] AuditError),
}

pub(crate) type Result<T, E = GatherError> = std::result::Result<T, E>;

/// An evidence item of the case.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub sha256: String,
    pub size: i64,
    pub mime: String,
    pub original_name: Option<String>,
    pub captured_at: OffsetDateTime,
    pub source_url: Option<String>,
    pub origin: String,
    pub adapter: Option<String>,
    pub adapter_version: Option<String>,
    pub run_id: Option<String>,
    pub derived_from_sha256: Option<String>,
    pub transform: Option<Value>,
    pub archive_urls: Value,
    pub deleted_at: Option<OffsetDateTime>,
}

impl Item {
    /// A trusted time stamp over the item it derives from (05 §6).
    pub fn is_token(&self) -> bool {
        self.transform_text("tool") == Some(timestamp::TOOL)
    }

    pub fn transform_text(&self, key: &str) -> Option<&str> {
        self.transform.as_ref()?.get(key)?.as_str()
    }

    fn is_bundle_manifest(&self) -> bool {
        self.transform_text("op") == Some(bundle::MANIFEST_TYPE)
    }
}

/// Who says a value, and from what: one statement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Source {
    #[serde(skip)]
    pub statement_id: i64,
    pub evidence_sha256: Option<String>,
    pub origin: String,
    pub adapter: Option<String>,
    /// The model, for a value an AI proposed and the operator accepted.
    pub model: Option<String>,
    /// For such a value, the passage of the evidence it cites.
    #[serde(skip)]
    pub quote: Option<String>,
    #[serde(serialize_with = "time")]
    pub first_seen: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shown {
    Text(String),
    /// Another entity of the export.
    Entity(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatedValue {
    pub shown: Shown,
    pub sources: Vec<Source>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Property {
    pub label: String,
    pub values: Vec<StatedValue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entity {
    pub id: String,
    pub schema: String,
    pub caption: String,
    /// A relationship (`Ownership`): drawn as a line, not as a node.
    pub relationship: bool,
    pub properties: Vec<Property>,
    /// Values that name an entity outside the export.
    pub outside: usize,
}

impl Entity {
    /// The schema as people read it.
    pub fn kind(&self) -> String {
        model().get(&self.schema).map_or_else(|| self.schema.clone(), |s| s.label.clone())
    }
}

/// What the operator marked for one clue of a location, as the bundle's manifest says.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Mark {
    pub summary: String,
    /// Whether the clue speaks against the place.
    pub against: bool,
    /// `same`, `different` or `cant_tell`.
    pub verdict: String,
    /// The picture the clue was read from.
    pub subject_sha256: Option<String>,
    /// The picture it was compared with; none when it was judged without one.
    pub reference_sha256: Option<String>,
}

/// A verification bundle (05 §2 rule 9), as its manifest says.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Bundle {
    pub manifest_sha256: String,
    pub subject_sha256: Option<String>,
    pub label: String,
    pub note: String,
    /// None in a bundle of version 1, which didn't list them.
    pub marks: Vec<Mark>,
    pub challenge: Option<Value>,
    /// Role and hash, in the manifest's order.
    pub parts: Vec<(String, String)>,
    /// Role and reason.
    pub left_out: Vec<(String, String)>,
}

impl Bundle {
    /// Every file the manifest names.
    pub(crate) fn files(&self) -> impl Iterator<Item = &String> {
        self.subject_sha256
            .iter()
            .chain(self.parts.iter().map(|(_, sha256)| sha256))
            .chain(self.marks.iter().flat_map(|m| m.subject_sha256.iter().chain(&m.reference_sha256)))
    }
}

/// A confirmed geolocation.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Location {
    pub entity_id: String,
    pub name: String,
    pub latitude: String,
    pub longitude: String,
    pub accuracy_m: Option<String>,
    pub method: Option<String>,
    pub confirmed_at: Option<String>,
    pub investigation: Option<String>,
    /// The located media's entity, when it is in the export.
    pub subject: Option<String>,
    /// Newest first; none when it was confirmed without one.
    pub bundles: Vec<Bundle>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum About {
    Case,
    Entity(String),
    /// An entity that isn't in the export.
    Outside,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub id: String,
    pub about: About,
    pub text: String,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

/// The audit rows that go along, and what the chain looks like around them.
#[derive(Debug, Clone, PartialEq)]
pub struct AuditExtract {
    pub rows: Vec<AuditRow>,
    /// Rows of the case about something that isn't in the export.
    pub withheld: usize,
    /// The whole log, checked when the export was made.
    pub chain: ChainReport,
    /// The newest row of the whole log at that moment.
    pub head: Option<(i64, String)>,
}

/// Something the export refers to and doesn't hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOut {
    pub sha256: String,
    pub why: &'static str,
}

pub(crate) const NOT_CHOSEN: &str = "not chosen for this export";
pub(crate) const DELETED: &str = "deleted from the case";
pub(crate) const EXPORT: &str = "a file of an earlier export";
pub(crate) const UNKNOWN: &str = "not evidence of this case";

/// Everything an export holds.
#[derive(Debug, Clone)]
pub struct Contents {
    pub case_id: String,
    pub case_title: String,
    pub taken_at: OffsetDateTime,
    /// Things first, then relationships; by kind and caption.
    pub entities: Vec<Entity>,
    /// Between entities of the export.
    pub edges: Vec<Edge>,
    pub locations: Vec<Location>,
    /// Oldest first, without the time stamps.
    pub evidence: Vec<Item>,
    /// Time stamps by the item they are for.
    pub tokens: BTreeMap<String, Vec<Item>>,
    pub notes: Vec<Note>,
    /// The drafted narrative as the operator left it, when the export has one.
    pub narrative: Option<Told>,
    pub audit: AuditExtract,
    pub graph: Export,
    pub left_out: Vec<LeftOut>,
    /// Bundle manifests no time-stamp authority was ever asked about.
    pub unstamped: Vec<String>,
    /// The dossier the export is made of, block by block; none for an export of chosen things.
    pub dossier: Option<Frozen>,
}

impl Contents {
    /// Every item, each time stamp after what it stamps.
    pub fn files(&self) -> impl Iterator<Item = &Item> {
        self.evidence
            .iter()
            .flat_map(|item| std::iter::once(item).chain(self.tokens.get(&item.sha256).into_iter().flatten()))
    }

    pub fn item(&self, sha256: &str) -> Option<&Item> {
        self.evidence.iter().find(|item| item.sha256 == sha256)
    }
}

/// Whether everything named in the input is there to be exported. The route asks before it starts a
/// job, and [`gather`] asks again.
pub async fn check(conn: &mut PgConnection, case_id: &str, input: &ExportInput) -> Result<String> {
    let title = sqlx::query_scalar!(r#"SELECT title FROM core."case" WHERE id = $1"#, case_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(GatherError::NoCase)?;
    let missing = |field: &'static str, wanted: &BTreeSet<String>, found: Vec<String>| {
        let found: HashSet<String> = found.into_iter().collect();
        match wanted.iter().find(|id| !found.contains(*id)) {
            None => Ok(()),
            Some(id) => {
                let what = match field {
                    "entities" => "an entity",
                    "notes" => "a note",
                    _ => "live evidence",
                };
                Err(GatherError::Refused { field, message: format!("{id} is not {what} of this case") })
            }
        }
    };
    let list = |ids: &BTreeSet<String>| ids.iter().cloned().collect::<Vec<_>>();
    if let Pick::Some(ids) = &input.entities {
        let found = sqlx::query_scalar!(
            "SELECT id FROM graph.entity WHERE case_id = $1 AND id = ANY($2::varchar[])",
            case_id,
            &list(ids),
        )
        .fetch_all(&mut *conn)
        .await?;
        missing("entities", ids, found)?;
    }
    if let Pick::Some(ids) = &input.notes {
        let found = sqlx::query_scalar!(
            "SELECT id FROM core.note WHERE case_id = $1 AND id = ANY($2::varchar[])",
            case_id,
            &list(ids),
        )
        .fetch_all(&mut *conn)
        .await?;
        missing("notes", ids, found)?;
    }
    if let EvidencePick::Some(ids) = &input.evidence {
        let found = sqlx::query!(
            "SELECT sha256, adapter FROM evidence.item \
             WHERE case_id = $1 AND sha256 = ANY($2::varchar[]) AND deleted_at IS NULL",
            case_id,
            &list(ids),
        )
        .fetch_all(&mut *conn)
        .await?;
        if let Some(export) = found.iter().find(|row| row.adapter.as_deref() == Some(ADAPTER)) {
            return Err(GatherError::Refused {
                field: "evidence",
                message: format!("{} is a file of an earlier export", export.sha256),
            });
        }
        missing("evidence", ids, found.into_iter().map(|row| row.sha256).collect())?;
    }
    Ok(title)
}

#[derive(Debug, Clone)]
pub(crate) struct StatementRow {
    pub(crate) root: String,
    pub(crate) prop: String,
    pub(crate) prop_type: String,
    pub(crate) value: String,
    pub(crate) source: Source,
}

#[derive(Debug, Clone)]
pub(crate) struct EntityRow {
    pub(crate) schema: String,
    pub(crate) caption: String,
}

/// The live statements of the case (no retracted one, no AI proposal that wasn't accepted) under the
/// roots they belong to, and those roots.
async fn read_graph(
    conn: &mut PgConnection,
    case_id: &str,
) -> Result<(HashMap<String, EntityRow>, HashMap<String, String>, Vec<StatementRow>)> {
    let rows =
        sqlx::query!("SELECT id, schema, caption, merged_into FROM graph.entity WHERE case_id = $1", case_id)
            .fetch_all(&mut *conn)
            .await?;
    let parents: HashMap<String, String> =
        rows.iter().filter_map(|r| Some((r.id.clone(), r.merged_into.clone()?))).collect();
    let root_of = |id: &str| {
        let mut at = id;
        while let Some(parent) = parents.get(at) {
            at = parent;
        }
        at.to_owned()
    };
    let statements = sqlx::query!(
        "SELECT id, entity_id, prop, prop_type, value, origin, adapter, evidence_sha256, first_seen, \
                ai_status, ai_meta->>'model' AS model, ai_meta->>'quote' AS quote \
         FROM graph.statement \
         WHERE case_id = $1 AND retracted_at IS NULL AND (ai_status IS NULL OR ai_status = 'accepted') \
         ORDER BY id",
        case_id,
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|r| StatementRow {
        root: root_of(&r.entity_id),
        value: if r.prop_type == PropertyType::Entity.name() { root_of(&r.value) } else { r.value },
        prop: r.prop,
        prop_type: r.prop_type,
        source: Source {
            statement_id: r.id,
            evidence_sha256: r.evidence_sha256,
            origin: r.origin,
            adapter: r.adapter,
            quote: r.ai_status.as_ref().and(r.quote),
            model: r.ai_status.map(|_| r.model.unwrap_or_else(|| "unknown model".to_owned())),
            first_seen: r.first_seen,
        },
    })
    .collect();
    let roots = rows.iter().map(|r| (r.id.clone(), root_of(&r.id))).collect();
    let entities = rows
        .into_iter()
        .filter(|r| r.merged_into.is_none())
        .map(|r| (r.id, EntityRow { schema: r.schema, caption: r.caption }))
        .collect();
    Ok((entities, roots, statements))
}

pub(crate) fn is_relationship(schema: &str) -> bool {
    model().get(schema).is_some_and(|s| s.edge)
}

/// Reads what `input` chose. `conn` is inside a snapshot transaction; `store` is read for the
/// bundles' manifests only.
pub async fn gather(
    conn: &mut PgConnection,
    store: &FilesystemBlobStore,
    case_id: &str,
    input: &ExportInput,
) -> Result<Contents> {
    let case_title = check(conn, case_id, input).await?;
    if let Some(dossier) = &input.dossier {
        return freeze::gather(conn, store, case_id, case_title, dossier).await;
    }
    let draft = narrative::check(conn, case_id, input).await?;
    let taken_at = sqlx::query_scalar!(r#"SELECT now() AS "now!""#).fetch_one(&mut *conn).await?;
    let (rows, roots, statements) = read_graph(conn, case_id).await?;
    let mut stated: HashMap<&str, Vec<&StatementRow>> = HashMap::new();
    for st in &statements {
        stated.entry(&st.root).or_default().push(st);
    }
    let all_edges = sqlx::query_as!(
        Edge,
        "SELECT id, case_id, entity_id, source_id, target_id, rel_entity_id, schema, prop, directed \
         FROM graph.edge WHERE case_id = $1 ORDER BY id",
        case_id,
    )
    .fetch_all(&mut *conn)
    .await?;

    // Which entities. One without a live statement has nothing to show.
    let mut chosen: BTreeSet<String> = match &input.entities {
        Pick::All => rows.keys().cloned().collect(),
        Pick::Some(ids) => ids.iter().filter_map(|id| roots.get(id).cloned()).collect(),
    };
    chosen.retain(|id| rows.contains_key(id) && stated.contains_key(id.as_str()));
    let subjects: Vec<String> = chosen
        .iter()
        .filter(|id| rows.get(*id).is_some_and(|row| row.schema == GEOLOCATION))
        .flat_map(|id| stated.get(id.as_str()).into_iter().flatten())
        .filter(|st| st.prop == "subject" && stated.contains_key(st.value.as_str()))
        .map(|st| st.value.clone())
        .collect();
    chosen.extend(subjects);
    let between: Vec<String> = all_edges
        .iter()
        .filter(|e| chosen.contains(&e.source_id) && chosen.contains(&e.target_id))
        .filter_map(|e| e.rel_entity_id.clone())
        .filter(|id| stated.contains_key(id.as_str()))
        .collect();
    chosen.extend(between);
    let edges: Vec<Edge> = all_edges
        .into_iter()
        .filter(|e| {
            chosen.contains(&e.source_id) && chosen.contains(&e.target_id) && chosen.contains(&e.entity_id)
        })
        .collect();

    let mut entities: Vec<Entity> = chosen
        .iter()
        .filter_map(|id| {
            let row = rows.get(id)?;
            Some(describe(id, row, stated.get(id.as_str())?, &chosen))
        })
        .collect();
    entities.sort_by(|a, b| {
        (a.relationship, a.kind(), a.caption.to_lowercase(), &a.id).cmp(&(
            b.relationship,
            b.kind(),
            b.caption.to_lowercase(),
            &b.id,
        ))
    });

    // Which evidence.
    let items = read_items(conn, case_id, None).await?;
    let mut cited: BTreeSet<String> = BTreeSet::new();
    for st in chosen.iter().flat_map(|id| stated.get(id.as_str()).into_iter().flatten()) {
        cited.extend(st.source.evidence_sha256.clone());
        if st.prop == "contentHash" && items.contains_key(&st.value) {
            cited.insert(st.value.clone());
        }
    }
    let mut locations = Vec::new();
    // A confirmed location always brings what it rests on, whatever evidence was chosen.
    let mut wanted: BTreeSet<String> = BTreeSet::new();
    for id in chosen.iter().filter(|id| rows.get(*id).is_some_and(|row| row.schema == GEOLOCATION)) {
        let location =
            locate(store, id, stated.get(id.as_str()).map_or(&[], Vec::as_slice), &items, &chosen)?;
        for bundle in &location.bundles {
            wanted.insert(bundle.manifest_sha256.clone());
            wanted.extend(bundle.files().cloned());
        }
        locations.push(location);
    }
    locations.sort_by(|a, b| (&a.confirmed_at, &a.entity_id).cmp(&(&b.confirmed_at, &b.entity_id)));
    match &input.evidence {
        EvidencePick::All => {
            wanted.extend(items.values().filter(|i| !i.is_token()).map(|i| i.sha256.clone()))
        }
        EvidencePick::Some(ids) => wanted.extend(ids.iter().cloned()),
        EvidencePick::Cited => wanted.extend(cited.iter().cloned()),
    }
    if input.evidence == EvidencePick::Cited {
        add_parents(&mut wanted, &items);
    }
    let Taken { evidence, tokens, left_out, unstamped } = take(&items, &wanted, &cited, &locations);

    let (notes, other_notes) = read_notes(conn, case_id, input, &roots, &chosen).await?;
    let graph = stream::export_selected(conn, case_id, Vocabulary::Heimdall, &chosen).await?;
    let members: HashSet<String> =
        clusters_of(conn, chosen.iter().cloned()).await?.into_values().flatten().collect();
    let files: HashSet<String> =
        evidence.iter().chain(tokens.values().flatten()).map(|i| i.sha256.clone()).collect();
    // What is left out by its hash is named in the export anyway.
    let named_files: HashSet<&str> = left_out.iter().map(|i| i.sha256.as_str()).collect();
    let outside = roots
        .keys()
        .filter(|id| !members.contains(*id))
        .chain(
            items.keys().filter(|sha256| !files.contains(*sha256) && !named_files.contains(sha256.as_str())),
        )
        .cloned()
        .chain(other_notes)
        .collect();
    let about = AboutIds {
        whole: input.is_whole_case(),
        outside,
        entities: members,
        evidence: files,
        notes: notes.iter().map(|n| n.id.clone()).collect(),
        investigations: locations.iter().filter_map(|l| l.investigation.clone()).collect(),
    };
    let audit = read_audit(conn, case_id, &about).await?;
    let mut contents = Contents {
        case_id: case_id.to_owned(),
        case_title,
        taken_at,
        entities,
        edges,
        locations,
        evidence,
        tokens,
        notes,
        audit,
        graph,
        left_out,
        unstamped,
        dossier: None,
        narrative: None,
    };
    // Last, because what it cites has to be among the rest.
    if let (Some(draft), Some(used)) = (&draft, &input.narrative) {
        contents.narrative = Some(narrative::tell(draft, used, &contents)?);
    }
    Ok(contents)
}

/// The files of an export, and those it only refers to.
pub(crate) struct Taken {
    pub(crate) evidence: Vec<Item>,
    pub(crate) tokens: BTreeMap<String, Vec<Item>>,
    pub(crate) left_out: Vec<LeftOut>,
    pub(crate) unstamped: Vec<String>,
}

/// Adds what the wanted files were made from, back to the original: without it the derivation can't be
/// repeated.
pub(crate) fn add_parents(wanted: &mut BTreeSet<String>, items: &BTreeMap<String, Item>) {
    let mut open: Vec<String> = wanted.iter().cloned().collect();
    while let Some(sha256) = open.pop() {
        let parent = items.get(&sha256).and_then(|i| i.derived_from_sha256.clone());
        if let Some(parent) = parent.filter(|p| items.get(p).is_some_and(|i| i.deleted_at.is_none()))
            && wanted.insert(parent.clone())
        {
            open.push(parent);
        }
    }
}

/// Takes the `wanted` files that are there to take, with their time stamps. What is `cited`, or named by
/// a bundle or a file that goes along, is listed when it stays behind.
pub(crate) fn take(
    items: &BTreeMap<String, Item>,
    wanted: &BTreeSet<String>,
    cited: &BTreeSet<String>,
    locations: &[Location],
) -> Taken {
    let exported: HashSet<&str> =
        items.values().filter(|i| i.adapter.as_deref() == Some(ADAPTER)).map(|i| i.sha256.as_str()).collect();
    let of_export = |item: &Item| {
        exported.contains(item.sha256.as_str())
            || item.derived_from_sha256.as_deref().is_some_and(|sha| exported.contains(sha))
    };
    let live = |sha256: &str| items.get(sha256).filter(|i| i.deleted_at.is_none() && !of_export(i));
    let included: BTreeSet<&str> =
        wanted.iter().filter_map(|sha256| live(sha256)).map(|i| i.sha256.as_str()).collect();
    let mut tokens: BTreeMap<String, Vec<Item>> = BTreeMap::new();
    for item in items.values().filter(|i| i.is_token() && i.deleted_at.is_none()) {
        if let Some(parent) = item.derived_from_sha256.as_deref().filter(|p| included.contains(p)) {
            tokens.entry(parent.to_owned()).or_default().push(item.clone());
        }
    }
    let in_tokens: HashSet<&str> = tokens.values().flatten().map(|i| i.sha256.as_str()).collect();
    let mut evidence: Vec<Item> = included
        .iter()
        .filter(|sha256| !in_tokens.contains(*sha256))
        .filter_map(|sha256| items.get(*sha256).cloned())
        .collect();
    evidence.sort_by(|a, b| (a.captured_at, &a.sha256).cmp(&(b.captured_at, &b.sha256)));
    let named = locations.iter().flat_map(|l| &l.bundles).flat_map(Bundle::files);
    let parents = evidence.iter().filter_map(|i| i.derived_from_sha256.as_ref());
    let referred: BTreeSet<&String> = cited.iter().chain(named).chain(parents).collect();
    let left_out: Vec<LeftOut> = referred
        .into_iter()
        .filter(|sha256| !included.contains(sha256.as_str()))
        .map(|sha256| LeftOut {
            sha256: sha256.clone(),
            why: match items.get(sha256) {
                None => UNKNOWN,
                Some(i) if i.deleted_at.is_some() => DELETED,
                Some(i) if of_export(i) => EXPORT,
                Some(_) => NOT_CHOSEN,
            },
        })
        .collect();
    let stamped: HashSet<&str> =
        items.values().filter(|i| i.is_token()).filter_map(|i| i.derived_from_sha256.as_deref()).collect();
    let unstamped = locations
        .iter()
        .flat_map(|l| &l.bundles)
        .map(|b| &b.manifest_sha256)
        .filter(|sha256| !stamped.contains(sha256.as_str()))
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    Taken { evidence, tokens, left_out, unstamped }
}

fn describe(id: &str, row: &EntityRow, statements: &[&StatementRow], chosen: &BTreeSet<String>) -> Entity {
    let schema = model().get(&row.schema);
    let mut outside = 0;
    let mut properties: BTreeMap<(usize, String), Vec<StatedValue>> = BTreeMap::new();
    for st in statements {
        let shown = if st.prop_type == PropertyType::Entity.name() {
            if st.value == id {
                continue; // a merge can leave an entity naming itself
            }
            if !chosen.contains(&st.value) {
                outside += 1;
                continue;
            }
            Shown::Entity(st.value.clone())
        } else {
            Shown::Text(st.value.clone())
        };
        let label = schema
            .and_then(|s| s.get(&st.prop))
            .map_or_else(|| st.prop.clone(), |property| property.label.clone());
        let place =
            schema.and_then(|s| s.featured.iter().position(|name| *name == st.prop)).unwrap_or(usize::MAX);
        let values = properties.entry((place, label)).or_default();
        match values.iter_mut().find(|v| v.shown == shown) {
            Some(value) => value.sources.push(st.source.clone()),
            None => values.push(StatedValue { shown, sources: vec![st.source.clone()] }),
        }
    }
    Entity {
        id: id.to_owned(),
        schema: row.schema.clone(),
        caption: row.caption.clone(),
        relationship: is_relationship(&row.schema),
        properties: properties.into_iter().map(|((_, label), values)| Property { label, values }).collect(),
        outside,
    }
}

/// The case's evidence by hash, deleted items included; with `only`, these items alone.
pub(crate) async fn read_items(
    conn: &mut PgConnection,
    case_id: &str,
    only: Option<&[String]>,
) -> Result<BTreeMap<String, Item>> {
    let items = sqlx::query_as!(
        Item,
        "SELECT sha256, size, mime, original_name, captured_at, source_url, origin, adapter, adapter_version, \
                run_id, derived_from_sha256, transform, archive_urls, deleted_at \
         FROM evidence.item WHERE case_id = $1 AND ($2::varchar[] IS NULL OR sha256 = ANY($2))",
        case_id,
        only as Option<&[String]>,
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(items.into_iter().map(|i| (i.sha256.clone(), i)).collect())
}

/// The notes that go along, and the ids of the others.
async fn read_notes(
    conn: &mut PgConnection,
    case_id: &str,
    input: &ExportInput,
    roots: &HashMap<String, String>,
    chosen: &BTreeSet<String>,
) -> Result<(Vec<Note>, Vec<String>)> {
    let rows = sqlx::query!(
        "SELECT id, entity_id, body_md, created_at, updated_at FROM core.note WHERE case_id = $1 \
         ORDER BY created_at, id",
        case_id,
    )
    .fetch_all(&mut *conn)
    .await?;
    let (mut notes, mut others) = (Vec::new(), Vec::new());
    for row in rows {
        let about = match row.entity_id {
            None => About::Case,
            Some(id) => match roots.get(&id).filter(|root| chosen.contains(*root)) {
                Some(root) => About::Entity(root.clone()),
                None => About::Outside,
            },
        };
        let wanted = match &input.notes {
            // All of what belongs to the choice: a note about an entity that wasn't chosen doesn't.
            Pick::All => input.entities == Pick::All || about != About::Outside,
            Pick::Some(ids) => ids.contains(&row.id),
        };
        if wanted {
            notes.push(Note {
                id: row.id,
                about,
                text: row.body_md,
                created_at: row.created_at,
                updated_at: row.updated_at,
            });
        } else {
            others.push(row.id);
        }
    }
    Ok((notes, others))
}

fn text_at(value: &Value, pointer: &str) -> Option<String> {
    value.pointer(pointer).and_then(Value::as_str).map(str::to_owned)
}

/// A location's values, and the bundles its statements cite.
pub(crate) fn locate(
    store: &FilesystemBlobStore,
    id: &str,
    statements: &[&StatementRow],
    items: &BTreeMap<String, Item>,
    chosen: &BTreeSet<String>,
) -> Result<Location> {
    // The newest statement of a property is what holds; the graph services retract the older ones.
    let value = |prop: &str| statements.iter().rev().find(|st| st.prop == prop).map(|st| st.value.clone());
    let mut manifests: Vec<&Item> = statements
        .iter()
        .filter_map(|st| st.source.evidence_sha256.as_deref())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter_map(|sha256| items.get(sha256))
        .filter(|item| item.deleted_at.is_none() && item.is_bundle_manifest())
        .collect();
    manifests.sort_by(|a, b| (b.captured_at, &b.sha256).cmp(&(a.captured_at, &a.sha256)));
    Ok(Location {
        entity_id: id.to_owned(),
        name: value("name").unwrap_or_default(),
        latitude: value("latitude").unwrap_or_default(),
        longitude: value("longitude").unwrap_or_default(),
        accuracy_m: value("accuracyM"),
        method: value("method"),
        confirmed_at: value("confirmedAt"),
        investigation: value("investigation"),
        subject: value("subject").filter(|subject| chosen.contains(subject)),
        bundles: manifests.into_iter().map(|item| read_bundle(store, &item.sha256)).collect::<Result<_>>()?,
    })
}

/// A JSON file of the evidence store, which must still be the one that was captured.
pub(crate) fn read_json(store: &FilesystemBlobStore, sha256: &str) -> Result<Value, String> {
    let mut raw = Vec::new();
    store
        .open(sha256)
        .map_err(|e| e.to_string())?
        .take(MAX_JSON)
        .read_to_end(&mut raw)
        .map_err(|e| e.to_string())?;
    if hex::encode(Sha256::digest(&raw)) != sha256 {
        return Err("the file no longer has the hash it was captured with".to_owned());
    }
    serde_json::from_slice(&raw).map_err(|e| e.to_string())
}

fn read_bundle(store: &FilesystemBlobStore, sha256: &str) -> Result<Bundle> {
    let manifest = read_json(store, sha256)
        .map_err(|why| GatherError::Evidence(format!("the location's bundle {sha256}: {why}")))?;
    let pairs = |list: &str, key: &str| -> Vec<(String, String)> {
        let entries = manifest.get(list).and_then(Value::as_array);
        entries
            .into_iter()
            .flatten()
            .filter_map(|p| Some((p.get("role")?.as_str()?.to_owned(), p.get(key)?.as_str()?.to_owned())))
            .collect()
    };
    let marks = manifest.get("marks").and_then(Value::as_array).into_iter().flatten();
    let marks = marks.filter_map(|mark| {
        Some(Mark {
            summary: text_at(mark, "/summary")?,
            against: text_at(mark, "/side").as_deref() == Some("contradicts"),
            verdict: text_at(mark, "/verdict")?,
            subject_sha256: text_at(mark, "/subject/sha256"),
            reference_sha256: text_at(mark, "/reference/sha256"),
        })
    });
    Ok(Bundle {
        manifest_sha256: sha256.to_owned(),
        subject_sha256: text_at(&manifest, "/subject/sha256"),
        label: text_at(&manifest, "/location/label").unwrap_or_default(),
        note: text_at(&manifest, "/note").unwrap_or_default(),
        marks: marks.collect(),
        challenge: manifest.get("challenge").filter(|c| c.is_object()).cloned(),
        parts: pairs("parts", "sha256"),
        left_out: pairs("left_out", "why"),
    })
}

/// What an audit row may be about to go along.
pub(crate) struct AboutIds {
    pub(crate) whole: bool,
    /// Entities, evidence and notes of the case that are not in the export. A row that names one
    /// anywhere stays out, whatever it is about.
    pub(crate) outside: HashSet<String>,
    pub(crate) entities: HashSet<String>,
    pub(crate) evidence: HashSet<String>,
    pub(crate) notes: HashSet<String>,
    pub(crate) investigations: HashSet<String>,
}

impl AboutIds {
    fn names_other(&self, value: &Value) -> bool {
        match value {
            Value::String(text) => self.outside.contains(text),
            Value::Array(values) => values.iter().any(|value| self.names_other(value)),
            Value::Object(fields) => fields.values().any(|value| self.names_other(value)),
            _ => false,
        }
    }

    fn covers(&self, row: &AuditRow) -> bool {
        if self.whole {
            return true;
        }
        if self.names_other(&row.details) {
            return false;
        }
        let id = row.subject_id.as_deref().unwrap_or_default();
        match row.subject_type.as_deref() {
            Some("entity") => self.entities.contains(id),
            Some("evidence") => self.evidence.contains(id),
            Some("note") => self.notes.contains(id),
            // Tags and earlier titles, which nobody chose to show.
            Some("case") => false,
            _ => row
                .details
                .get("investigation_id")
                .and_then(Value::as_str)
                .or((row.subject_type.as_deref() == Some("investigation")).then_some(id))
                .is_some_and(|id| self.investigations.contains(id)),
        }
    }
}

pub(crate) async fn read_audit(
    conn: &mut PgConnection,
    case_id: &str,
    about: &AboutIds,
) -> Result<AuditExtract> {
    let chain = audit::verify_chain(conn).await?;
    let head = sqlx::query!("SELECT id, row_hash FROM core.audit_log ORDER BY id DESC LIMIT 1")
        .fetch_optional(&mut *conn)
        .await?
        .map(|row| (row.id, row.row_hash));
    let all = audit::read_case(conn, case_id).await?;
    let total = all.len();
    let rows: Vec<AuditRow> = all.into_iter().filter(|row| about.covers(row)).collect();
    Ok(AuditExtract { withheld: total - rows.len(), rows, chain, head })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    #[test]
    fn a_bundle_of_either_version_reads() {
        let dir = tempfile::tempdir().unwrap();
        let store = FilesystemBlobStore::new(dir.path()).unwrap();
        let read = |manifest: &Value| {
            let blob = store.put_bytes(manifest.to_string().as_bytes()).unwrap();
            read_bundle(&store, &blob.sha256).unwrap()
        };
        let mut manifest = json!({
            "version": 1, "subject": {"sha256": "aa"}, "location": {"label": "Quay"}, "note": "Same kiosk",
            "parts": [{"role": "reference", "sha256": "bb"}], "left_out": [],
        });
        let first = read(&manifest);
        assert_eq!((first.note.as_str(), first.marks.len()), ("Same kiosk", 0));
        assert_eq!(first.files().collect::<Vec<_>>(), ["aa", "bb"]);

        manifest["version"] = json!(2);
        manifest["marks"] = json!([
            {"clue_id": "1", "summary": "Kiosk", "side": "supports", "verdict": "same",
             "subject": {"sha256": "frame", "region": null},
             "reference": {"sha256": "cc", "name": "view.png", "region": [0.1, 0.1, 0.2, 0.2]}},
            {"clue_id": "2", "summary": "Crane", "side": "contradicts", "verdict": "cant_tell",
             "subject": {"sha256": "aa", "region": null}, "reference": null},
        ]);
        let second = read(&manifest);
        let marks: Vec<_> = second
            .marks
            .iter()
            .map(|m| (m.summary.as_str(), m.against, m.verdict.as_str(), m.reference_sha256.as_deref()))
            .collect();
        assert_eq!(marks, [("Kiosk", false, "same", Some("cc")), ("Crane", true, "cant_tell", None)]);
        assert_eq!(second.files().collect::<Vec<_>>(), ["aa", "bb", "frame", "cc", "aa"]);
    }
}
