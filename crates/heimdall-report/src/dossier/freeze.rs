//! What an export of a dossier holds: what its blocks show at that moment, and nothing beside it.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use heimdall_evidence::FilesystemBlobStore;
use heimdall_ftm::model;
use heimdall_graph::service::clusters_of;
use heimdall_graph::stream::{self, Vocabulary};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::PgConnection;

use super::live::{EntityNow, Named, Now, Reader, Said};
use crate::gather::{
    AboutIds, Contents, GatherError, Location, Source, Taken, add_parents, read_audit, read_items, take,
};
use crate::input::DossierPick;

type Result<T, E = GatherError> = std::result::Result<T, E>;

/// A block as it was when the export was made.
#[derive(Debug, Clone, PartialEq)]
pub struct FrozenBlock {
    pub id: String,
    pub kind: &'static str,
    pub now: Now,
}

/// The dossier in the export's [`Contents`].
#[derive(Debug, Clone, PartialEq)]
pub struct Frozen {
    pub id: String,
    pub revision: i32,
    pub blocks: Vec<FrozenBlock>,
    /// Entities with something of their own to show.
    pub entities: usize,
}

/// How much of an entity the dossier shows.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Extent {
    All,
    /// Its name, and these.
    Part(Part),
}

/// What is shown of an entity that isn't shown whole.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Part {
    /// Properties with all their values.
    props: BTreeSet<String>,
    /// Single values of others.
    values: BTreeMap<String, BTreeSet<String>>,
}

impl Part {
    fn has(&self, prop: &str, value: &Value) -> bool {
        self.props.contains(prop)
            || self.values.get(prop).zip(value.as_str()).is_some_and(|(values, value)| values.contains(value))
    }
}

/// Everything the blocks show of the case, put together.
#[derive(Default)]
struct Shown {
    entities: BTreeMap<String, Extent>,
    /// Entities that are only named.
    named: BTreeSet<String>,
    /// Evidence items and bundles.
    files: BTreeSet<String>,
    /// What a shown value rests on.
    cited: BTreeSet<String>,
    locations: BTreeMap<String, Location>,
}

impl Shown {
    fn add(&mut self, id: &str, props: Option<BTreeSet<String>>) {
        let extent = self.entities.entry(id.to_owned()).or_insert_with(|| Extent::Part(Part::default()));
        match (props, extent) {
            (None, extent) => *extent = Extent::All,
            (Some(props), Extent::Part(part)) => part.props.extend(props),
            (Some(_), Extent::All) => {}
        }
    }

    fn add_value(&mut self, said: &Said) {
        self.add(&said.entity, Some(BTreeSet::new()));
        if let Some(Extent::Part(part)) = self.entities.get_mut(&said.entity) {
            part.values.entry(said.prop.clone()).or_default().insert(said.value.clone());
        }
    }

    fn cite<'a>(&mut self, sources: impl IntoIterator<Item = &'a Source>) {
        self.cited.extend(sources.into_iter().filter_map(|s| s.evidence_sha256.clone()));
    }

    fn entity(&mut self, entity: &EntityNow) {
        let props = entity.props.iter().map(|p| p.name.clone()).collect();
        self.add(&entity.is.id, (!entity.whole).then_some(props));
        for value in entity.props.iter().flat_map(|p| &p.values) {
            self.cite(&value.sources);
            self.named.extend(value.entity.iter().map(|named| named.id.clone()));
        }
        // The file an entity of a file stands for.
        let hashes = entity.props.iter().filter(|p| p.name == "contentHash").flat_map(|p| &p.values);
        self.cited.extend(hashes.map(|v| v.text.clone()));
        if let Some(location) = &entity.location {
            for bundle in &location.bundles {
                self.files.insert(bundle.manifest_sha256.clone());
                self.files.extend(bundle.files().cloned());
            }
            self.locations.insert(location.entity_id.clone(), location.clone());
        }
    }

    fn block(&mut self, now: &Now) {
        match now {
            Now::Text(_) | Now::Missing(_) => {}
            Now::Entity(x) => self.entity(x),
            Now::Set(x) => x.rows.iter().for_each(|row| self.entity(row)),
            Now::Chain(x) => {
                let things = x.chains.iter().flat_map(|chain| &chain.things).chain(&x.in_both);
                things.for_each(|thing| self.add(&thing.is.id, Some(BTreeSet::new())));
                for link in x.chains.iter().flat_map(|chain| chain.links.iter().flatten()) {
                    link.says.iter().for_each(|said| self.add_value(said));
                    self.cite(&link.sources);
                }
            }
            Now::Map(x) => {
                for place in &x.places {
                    let accuracy = place.accuracy_m.map(|_| "accuracyM");
                    let props = ["latitude", "longitude"].into_iter().chain(accuracy).map(str::to_owned);
                    self.add(&place.is.id, Some(props.collect()));
                    self.cite(&place.sources);
                }
            }
            Now::Evidence(x) => {
                self.files.insert(x.item.sha256.clone());
            }
            Now::Timeline(x) => {
                for item in &x.items {
                    self.cited.insert(item.sha256.clone());
                    self.cited.extend(item.claims.iter().filter_map(|c| c.evidence_sha256.clone()));
                }
            }
        }
    }
}

/// Reads every block as it is now. One that can't be shown refuses the export: a hole in a document
/// that goes out is the operator's to fill.
pub async fn read_blocks(
    conn: &mut PgConnection,
    store: &FilesystemBlobStore,
    case_id: &str,
    dossier: &DossierPick,
) -> Result<std::result::Result<Vec<FrozenBlock>, Vec<(usize, String)>>> {
    let mut reader = Reader::new(conn, store, case_id);
    let (mut out, mut problems) = (Vec::with_capacity(dossier.blocks.len()), Vec::new());
    for (n, block) in dossier.blocks.iter().enumerate() {
        let now = reader.now(block).await?;
        match now.problem() {
            Some(why) => problems.push((n, why)),
            None => out.push(FrozenBlock { id: block.id.clone(), kind: block.show.kind(), now }),
        }
    }
    Ok(if problems.is_empty() { Ok(out) } else { Err(problems) })
}

/// [`crate::gather::gather`] for a dossier.
pub(crate) async fn gather(
    conn: &mut PgConnection,
    store: &FilesystemBlobStore,
    case_id: &str,
    case_title: String,
    dossier: &DossierPick,
) -> Result<Contents> {
    let refused = |message: String| GatherError::Refused { field: "dossier", message };
    if dossier.blocks.is_empty() {
        return Err(refused("the dossier is empty".to_owned()));
    }
    let taken_at = sqlx::query_scalar!(r#"SELECT now() AS "now!""#).fetch_one(&mut *conn).await?;
    let blocks = read_blocks(conn, store, case_id, dossier).await?.map_err(|problems| {
        let told: Vec<String> =
            problems.into_iter().map(|(n, why)| format!("block {} can't be shown: {why}", n + 1)).collect();
        refused(told.join("; "))
    })?;
    let mut shown = Shown::default();
    for block in &blocks {
        shown.block(&block.now);
    }

    let items = read_items(conn, case_id, None).await?;
    shown.cited.retain(|sha256| items.contains_key(sha256));
    let mut locations: Vec<Location> = shown.locations.into_values().collect();
    locations.sort_by(|a, b| (&a.confirmed_at, &a.entity_id).cmp(&(&b.confirmed_at, &b.entity_id)));
    let mut wanted = shown.files;
    if dossier.cited {
        wanted.extend(shown.cited.iter().cloned());
        add_parents(&mut wanted, &items);
    }
    let Taken { evidence, tokens, left_out, unstamped } = take(&items, &wanted, &shown.cited, &locations);

    let chosen: BTreeSet<String> = shown.entities.keys().cloned().collect();
    let mut graph = stream::export_selected(conn, case_id, Vocabulary::Heimdall, &chosen).await?;
    graph.jsonl = trim(&graph.jsonl, &shown.entities)?;

    // Only rows about the files that go along, and of these none that names anything else: what was done
    // to an entity says more of it than its block does.
    let shown_ids: Vec<String> = chosen.iter().chain(&shown.named).cloned().collect();
    let members: HashSet<String> = clusters_of(conn, shown_ids).await?.into_values().flatten().collect();
    let files: HashSet<String> =
        evidence.iter().chain(tokens.values().flatten()).map(|i| i.sha256.clone()).collect();
    let listed: HashSet<&str> = left_out.iter().map(|i| i.sha256.as_str()).collect();
    let others = sqlx::query_scalar!(
        r#"SELECT id AS "id!" FROM graph.entity WHERE case_id = $1
           UNION ALL SELECT id FROM core.note WHERE case_id = $1"#,
        case_id,
    )
    .fetch_all(&mut *conn)
    .await?;
    let outside = others
        .into_iter()
        .filter(|id| !members.contains(id))
        .chain(items.keys().filter(|sha| !files.contains(*sha) && !listed.contains(sha.as_str())).cloned())
        .collect();
    let about = AboutIds {
        whole: false,
        outside,
        entities: HashSet::new(),
        evidence: files,
        notes: HashSet::new(),
        investigations: HashSet::new(),
    };
    let audit = read_audit(conn, case_id, &about).await?;
    Ok(Contents {
        case_id: case_id.to_owned(),
        case_title,
        taken_at,
        entities: Vec::new(),
        edges: Vec::new(),
        locations,
        evidence,
        tokens,
        notes: Vec::new(),
        narrative: None,
        audit,
        graph,
        left_out,
        unstamped,
        dossier: Some(Frozen {
            id: dossier.id.clone(),
            revision: dossier.revision,
            entities: chosen.len(),
            blocks,
        }),
    })
}

/// A line of the graph stream for an entity shown in part.
#[derive(Serialize)]
struct Line<'a> {
    id: &'a str,
    caption: &'a str,
    schema: &'a str,
    properties: BTreeMap<&'a str, Vec<&'a Value>>,
}

/// The graph stream with no more of an entity than the dossier shows. Its name is always shown, so the
/// value the name comes from stays.
fn trim(jsonl: &[u8], entities: &BTreeMap<String, Extent>) -> Result<Vec<u8>> {
    let bad = |e: serde_json::Error| GatherError::Evidence(format!("the graph stream can't be read: {e}"));
    let mut out = Vec::with_capacity(jsonl.len());
    for line in jsonl.split(|b| *b == b'\n').filter(|line| !line.is_empty()) {
        let entity: Value = serde_json::from_slice(line).map_err(bad)?;
        let text = |key: &str| entity.get(key).and_then(Value::as_str).unwrap_or_default();
        match entities.get(text("id")) {
            None => {}
            Some(Extent::All) => {
                out.extend_from_slice(line);
                out.push(b'\n');
            }
            Some(Extent::Part(part)) => {
                let caption = text("caption");
                let names = model().get(text("schema")).map(|s| s.caption.as_slice()).unwrap_or_default();
                let mut properties = BTreeMap::new();
                for (prop, values) in
                    entity.get("properties").and_then(Value::as_object).into_iter().flatten()
                {
                    let is_name = |v: &Value| names.contains(prop) && v.as_str() == Some(caption);
                    let kept: Vec<&Value> = values
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|v| part.has(prop, v) || is_name(v))
                        .collect();
                    if !kept.is_empty() {
                        properties.insert(prop.as_str(), kept);
                    }
                }
                let line = Line { id: text("id"), caption, schema: text("schema"), properties };
                serde_json::to_writer(&mut out, &line).map_err(bad)?;
                out.push(b'\n');
            }
        }
    }
    Ok(out)
}

/// The dossier in `manifest.json`: which block showed what.
pub fn manifest(frozen: &Frozen) -> Value {
    fn ids<'a>(names: impl Iterator<Item = &'a Named>) -> Vec<&'a str> {
        names.map(|n| n.id.as_str()).collect()
    }
    let blocks: Vec<Value> = frozen
        .blocks
        .iter()
        .map(|block| {
            let mut out = json!({"id": block.id, "kind": block.kind});
            match &block.now {
                Now::Text(_) | Now::Missing(_) => {}
                Now::Entity(x) => out["entities"] = json!([x.is.id]),
                Now::Set(x) => out["entities"] = json!(ids(x.rows.iter().map(|r| &r.is))),
                Now::Chain(x) => {
                    let things = x.chains.iter().flat_map(|chain| &chain.things).chain(&x.in_both);
                    let links = x.chains.iter().flat_map(|chain| chain.links.iter().flatten());
                    let ids: BTreeSet<&str> = things
                        .map(|thing| thing.is.id.as_str())
                        .chain(links.filter_map(|link| link.relation.as_deref()))
                        .collect();
                    out["entities"] = json!(ids);
                }
                Now::Map(x) => out["entities"] = json!(ids(x.places.iter().map(|p| &p.is))),
                Now::Evidence(x) => out["evidence"] = json!([x.item.sha256]),
                Now::Timeline(x) => {
                    out["evidence"] = json!(x.items.iter().map(|i| i.sha256.as_str()).collect::<Vec<_>>());
                }
            }
            out
        })
        .collect();
    json!({"id": frozen.id, "revision": frozen.revision, "blocks": blocks})
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn an_entity_shown_in_part_keeps_its_name_and_no_more() {
        let line = json!({"id": "a", "caption": "Ada", "schema": "Person", "referents": ["old"],
            "first_seen": "2026-01-01", "last_seen": "2026-01-02",
            "properties": {"name": ["Ada", "The Clerk"], "email": ["a@example.org"], "position": ["Clerk"]}});
        let props = Extent::Part(Part { props: ["position".to_owned()].into(), ..Part::default() });
        let raw = format!("{line}\n");
        let out = trim(raw.as_bytes(), &[("a".to_owned(), props)].into()).unwrap();
        assert_eq!(
            std::str::from_utf8(&out).unwrap(),
            "{\"id\":\"a\",\"caption\":\"Ada\",\"schema\":\"Person\",\
             \"properties\":{\"name\":[\"Ada\"],\"position\":[\"Clerk\"]}}\n"
        );
        let one =
            Part { values: [("name".to_owned(), ["The Clerk".to_owned()].into())].into(), ..Part::default() };
        let out = trim(raw.as_bytes(), &[("a".to_owned(), Extent::Part(one))].into()).unwrap();
        assert!(std::str::from_utf8(&out).unwrap().ends_with("{\"name\":[\"Ada\",\"The Clerk\"]}}\n"));
        assert_eq!(trim(raw.as_bytes(), &[("a".to_owned(), Extent::All)].into()).unwrap(), raw.as_bytes());
        assert!(trim(raw.as_bytes(), &BTreeMap::new()).unwrap().is_empty());
    }

    #[test]
    fn two_blocks_show_the_sum_of_both() {
        let mut shown = Shown::default();
        shown.add("a", Some(["x".to_owned()].into()));
        shown.add("a", Some(["y".to_owned()].into()));
        let props = ["x".to_owned(), "y".to_owned()].into();
        assert_eq!(shown.entities["a"], Extent::Part(Part { props, ..Part::default() }));
        shown.add("a", None);
        shown.add("a", Some(["z".to_owned()].into()));
        assert_eq!(shown.entities["a"], Extent::All);
    }
}
