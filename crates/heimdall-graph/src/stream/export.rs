//! A case as an entity stream.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use heimdall_ftm::model::EXTENSION_PREFIX;
use heimdall_ftm::{PropertyType, Schema, model};
use serde::Serialize;
use sqlx::PgConnection;
use time::OffsetDateTime;
use time::macros::format_description;

use crate::error::Result;

/// Which schemata an export may use.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Vocabulary {
    /// Everything as the graph holds it, Heimdall's own `Hd*` schemata included. For another
    /// Heimdall case, or a tool that was given `heimdall.yml`.
    #[default]
    Heimdall,
    /// Only the schemata FollowTheMoney ships, for tools that refuse any other. An `Hd*` entity
    /// becomes the standard schema it extends (`HdMediaFrame` an `Image`), with the properties that
    /// schema has; one that extends only abstract schemata (`HdDomain`) is left out.
    Ftm,
}

impl Vocabulary {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "heimdall" => Some(Self::Heimdall),
            "ftm" => Some(Self::Ftm),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Heimdall => "heimdall",
            Self::Ftm => "ftm",
        }
    }

    /// The schema an entity is written under.
    fn schema(self, name: &str) -> Option<&'static Schema> {
        let schema = model().get(name)?;
        if self == Self::Heimdall || !name.starts_with(EXTENSION_PREFIX) {
            return Some(schema);
        }
        schema
            .schemata
            .iter()
            .filter(|n| !n.starts_with(EXTENSION_PREFIX))
            .filter_map(|n| model().get(n))
            .filter(|s| !s.is_abstract)
            .max_by_key(|s| s.schemata.len())
    }
}

/// A case written out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Export {
    /// The JSON lines, sorted by entity id.
    pub jsonl: Vec<u8>,
    pub entities: usize,
    /// Entities of the case that [`Vocabulary::Ftm`] has no schema for, and the relationships that
    /// lost an end with them.
    pub left_out: usize,
}

/// One line. `id` comes first, so the file sorts by id with plain `sort`, as `ftm` writes it.
#[derive(Serialize)]
struct Line<'a> {
    id: &'a str,
    caption: String,
    schema: &'a str,
    properties: BTreeMap<&'a str, Vec<&'a str>>,
    /// The ids merged into this entity.
    referents: &'a [String],
    first_seen: String,
    last_seen: String,
}

struct Held {
    schema: &'static Schema,
    /// (property, value) in the order stated; references name the root they resolve to.
    values: Vec<(String, String)>,
    referents: Vec<String>,
    first_seen: OffsetDateTime,
    last_seen: OffsetDateTime,
}

/// The case's entities with their live values: no retracted statement, no AI proposal that wasn't
/// accepted. A merged cluster is one entity under its root's id, its other ids in `referents`, and
/// references to any of them name the root.
pub async fn export(conn: &mut PgConnection, case_id: &str, vocabulary: Vocabulary) -> Result<Export> {
    write(conn, case_id, vocabulary, None).await
}

/// [`export`] of some entities, named by their roots' ids. A reference to an entity that isn't among
/// them is left out, so the stream says nothing about what was not chosen.
pub async fn export_selected(
    conn: &mut PgConnection,
    case_id: &str,
    vocabulary: Vocabulary,
    only: &BTreeSet<String>,
) -> Result<Export> {
    write(conn, case_id, vocabulary, Some(only)).await
}

async fn write(
    conn: &mut PgConnection,
    case_id: &str,
    vocabulary: Vocabulary,
    only: Option<&BTreeSet<String>>,
) -> Result<Export> {
    let rows = sqlx::query!("SELECT id, schema, merged_into FROM graph.entity WHERE case_id = $1", case_id)
        .fetch_all(&mut *conn)
        .await?;
    let parents: HashMap<String, String> =
        rows.iter().filter_map(|r| Some((r.id.clone(), r.merged_into.clone()?))).collect();
    let schemata: HashMap<String, String> = rows.into_iter().map(|r| (r.id, r.schema)).collect();
    let root_of = |id: &str| {
        let mut at = id;
        while let Some(parent) = parents.get(at) {
            at = parent;
        }
        at.to_owned()
    };

    let statements = sqlx::query!(
        "SELECT entity_id, prop, prop_type, value, first_seen, last_seen FROM graph.statement \
         WHERE case_id = $1 AND retracted_at IS NULL AND (ai_status IS NULL OR ai_status = 'accepted') \
         ORDER BY id",
        case_id,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut held: BTreeMap<String, Held> = BTreeMap::new();
    let mut unknown: BTreeSet<String> = BTreeSet::new();
    for st in statements {
        let root = root_of(&st.entity_id);
        if only.is_some_and(|only| !only.contains(&root)) {
            continue;
        }
        let Some(schema) = schemata.get(&root).and_then(|name| vocabulary.schema(name)) else {
            unknown.insert(root);
            continue;
        };
        let entity = held.entry(root.clone()).or_insert_with(|| Held {
            schema,
            values: Vec::new(),
            referents: Vec::new(),
            first_seen: st.first_seen,
            last_seen: st.last_seen,
        });
        entity.first_seen = entity.first_seen.min(st.first_seen);
        entity.last_seen = entity.last_seen.max(st.last_seen);
        let value = if st.prop_type == PropertyType::Entity.name() { root_of(&st.value) } else { st.value };
        entity.values.push((st.prop, value));
    }
    for id in parents.keys() {
        if let Some(entity) = held.get_mut(&root_of(id)) {
            entity.referents.push(id.clone());
        }
    }

    let mut left_out = unknown.len();
    if vocabulary == Vocabulary::Ftm {
        left_out += drop_loose_ends(&mut held);
    }

    let mut out = Export { left_out, ..Export::default() };
    let present: HashSet<&str> = held.keys().map(String::as_str).collect();
    for (id, entity) in &held {
        let mut values: Vec<(&str, &str)> = Vec::new();
        let mut written: HashSet<(&str, &str)> = HashSet::new();
        for (prop, value) in &entity.values {
            let Some(property) = entity.schema.get(prop).filter(|p| !p.stub) else { continue };
            // A merge can leave an entity naming itself, which FollowTheMoney refuses, and the
            // standard vocabulary can leave out what a value names.
            let is_ref = property.prop_type == PropertyType::Entity;
            if is_ref && (value == id || !present.contains(value.as_str())) {
                continue;
            }
            if written.insert((prop, value)) {
                values.push((prop, value));
            }
        }
        let mut referents = entity.referents.clone();
        referents.sort_unstable();
        let mut properties: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (prop, value) in &values {
            properties.entry(prop).or_default().push(value);
        }
        let line = Line {
            id,
            caption: heimdall_ftm::caption(&entity.schema.name, &values).unwrap_or_default(),
            schema: &entity.schema.name,
            properties,
            referents: &referents,
            first_seen: seen(entity.first_seen),
            last_seen: seen(entity.last_seen),
        };
        serde_json::to_writer(&mut out.jsonl, &line).map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
        out.jsonl.push(b'\n');
        out.entities += 1;
    }
    Ok(out)
}

/// Take out the relationships that name an entity the export doesn't hold as their only source or
/// target: half a relationship says nothing. Returns how many.
fn drop_loose_ends(held: &mut BTreeMap<String, Held>) -> usize {
    let mut dropped = 0;
    loop {
        let loose: Vec<String> = held
            .iter()
            .filter(|(_, e)| {
                [e.schema.source_prop(), e.schema.target_prop()].into_iter().flatten().any(|end| {
                    let mut named = e.values.iter().filter(|(p, _)| *p == end.name).peekable();
                    named.peek().is_some() && !named.any(|(_, v)| held.contains_key(v))
                })
            })
            .map(|(id, _)| id.clone())
            .collect();
        if loose.is_empty() {
            return dropped;
        }
        dropped += loose.len();
        for id in loose {
            held.remove(&id);
        }
    }
}

/// A time as FollowTheMoney writes `first_seen`: UTC to the second, without an offset.
fn seen(at: OffsetDateTime) -> String {
    let format = format_description!("[year]-[month]-[day]T[hour]:[minute]:[second]");
    at.to_offset(time::UtcOffset::UTC).format(&format).unwrap_or_default()
}
