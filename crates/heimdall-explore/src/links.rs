//! What links two entities of a chain, and who says so: every relationship, property, shared value
//! and match between them, with its sources and evidence.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use heimdall_ftm::model;
use heimdall_graph::service::{clusters_of, roots_of};
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::chains::{Held, Web};
use crate::check::Way;
use crate::error::Result;
use crate::run::MAX_SHOWN;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LinkKind {
    /// An entity of its own says so: an `Ownership`.
    Relation,
    /// One names the other in a property: an account's `owner`.
    Property,
    /// Both hold the same value.
    Value,
    /// They are the same thing in two cases.
    Same,
}

impl LinkKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Relation => "relation",
            Self::Property => "property",
            Self::Value => "value",
            Self::Same => "same",
        }
    }
}

/// One link from an entity of a chain to the next.
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub kind: LinkKind,
    /// The relationship (`Ownership`) or the property (`owner`, `email`); empty for a match.
    pub name: String,
    /// In words, as it runs: `owns`, `Owner`, `E-Mail`, `same email`.
    pub label: String,
    /// It runs from the earlier entity to the later: that one is the owner, or names the other.
    /// `None` when it has no direction.
    pub forward: Option<bool>,
    /// The relationship's own entity.
    pub relation: Option<String>,
    /// The value they share.
    pub value: Option<String>,
    /// What the relationship says of itself (`percentage`, `startDate`).
    pub values: BTreeMap<String, Vec<String>>,
    /// Tools, `operator`, `ai`.
    pub sources: Vec<String>,
    pub evidence: Vec<String>,
    /// When Heimdall first and last saw it stated; `None` for a match, which nobody states.
    pub seen: Option<(OffsetDateTime, OffsetDateTime)>,
    /// The statements that say so, by id; none for a match.
    pub statements: Vec<i64>,
}

impl Link {
    fn new(kind: LinkKind, name: &str, label: &str) -> Self {
        Self {
            kind,
            name: name.to_owned(),
            label: label.to_owned(),
            forward: None,
            relation: None,
            value: None,
            values: BTreeMap::new(),
            sources: Vec::new(),
            evidence: Vec::new(),
            seen: None,
            statements: Vec::new(),
        }
    }

    fn said(&mut self, by: &Said) {
        self.statements.push(by.id);
        if !self.sources.contains(&by.source) {
            self.sources.push(by.source.clone());
        }
        if let Some(sha256) = by.evidence_sha256.as_ref().filter(|sha256| !self.evidence.contains(sha256)) {
            self.evidence.push(sha256.clone());
        }
        self.seen = Some(match self.seen {
            None => (by.first_seen, by.last_seen),
            Some((first, last)) => (first.min(by.first_seen), last.max(by.last_seen)),
        });
    }
}

/// A live statement.
struct Said {
    id: i64,
    entity_id: String,
    prop: String,
    prop_type: String,
    value: String,
    source: String,
    evidence_sha256: Option<String>,
    first_seen: OffsetDateTime,
    last_seen: OffsetDateTime,
}

type Pair<'a> = (&'a str, &'a str);

/// What links each pair, relationships first.
pub(crate) async fn describe<'a>(
    conn: &mut PgConnection,
    pairs: &BTreeSet<Pair<'a>>,
    way: &Way,
    web: &Web,
) -> Result<HashMap<Pair<'a>, Vec<Link>>> {
    let mut out: HashMap<Pair<'a>, Vec<Link>> = HashMap::new();
    if pairs.is_empty() {
        return Ok(out);
    }
    stated(conn, pairs, way, &mut out).await?;
    if !way.shared.is_empty() {
        shared(conn, pairs, way, web, &mut out).await?;
    }
    for pair in pairs {
        // The match is known from the case that was read, which can be that of either.
        let of = |a: &str, b: &str| web.same.get(a)?.iter().find(|same| same.id == b).map(|same| same.why);
        if let Some(why) = of(pair.0, pair.1).or_else(|| of(pair.1, pair.0)) {
            out.entry(*pair).or_default().push(Link::new(LinkKind::Same, "", why));
        }
    }
    for links in out.values_mut() {
        links.sort_by(|a, b| {
            (a.kind, &a.name, &a.value, &a.relation).cmp(&(b.kind, &b.name, &b.value, &b.relation))
        });
        for link in links {
            link.sources.sort();
            link.evidence.sort();
        }
    }
    Ok(out)
}

/// Members of each cluster with their root, both ways.
struct Clusters {
    root_of: HashMap<String, String>,
    members: Vec<String>,
}

impl Clusters {
    async fn of(conn: &mut PgConnection, roots: impl Iterator<Item = String>) -> Result<Self> {
        let clusters = clusters_of(conn, roots).await?;
        let root_of: HashMap<String, String> = clusters
            .into_iter()
            .flat_map(|(root, members)| members.into_iter().map(move |member| (member, root.clone())))
            .collect();
        Ok(Self { members: root_of.keys().cloned().collect(), root_of })
    }
}

/// Relationships and properties: the edges between each pair, with the statements they come from.
async fn stated<'a>(
    conn: &mut PgConnection,
    pairs: &BTreeSet<Pair<'a>>,
    way: &Way,
    out: &mut HashMap<Pair<'a>, Vec<Link>>,
) -> Result<()> {
    let (a, b): (Vec<String>, Vec<String>) =
        pairs.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).unzip();
    let edges = sqlx::query!(
        r#"WITH p AS (SELECT p.a, p.b, e.case_id FROM unnest($1::varchar[], $2::varchar[]) p(a, b)
                      JOIN graph.entity e ON e.id = p.a)
           SELECT ed.entity_id AS "entity_id!", ed.source_id AS "source_id!", ed.target_id AS "target_id!",
                  ed.schema AS "schema!", ed.prop, ed.directed AS "directed!", x.forward AS "forward!"
           FROM p CROSS JOIN LATERAL (
             SELECT ed.id, true AS forward FROM graph.edge ed
             WHERE ed.case_id = p.case_id AND ed.source_id = p.a AND ed.target_id = p.b
             UNION ALL
             SELECT ed.id, false FROM graph.edge ed
             WHERE ed.case_id = p.case_id AND ed.source_id = p.b AND ed.target_id = p.a
           ) x JOIN graph.edge ed ON ed.id = x.id ORDER BY ed.id"#,
        &a,
        &b,
    )
    .fetch_all(&mut *conn)
    .await?;
    let edges: Vec<_> = edges
        .into_iter()
        .filter(|ed| way.by.is_empty() || way.by.iter().any(|by| by.names(&ed.schema, ed.prop.as_deref())))
        .collect();

    // A relationship is shown whole; of an entity that names another, only where it does.
    let relations = edges.iter().filter(|ed| ed.prop.is_none()).map(|ed| ed.entity_id.clone());
    let relations = Clusters::of(conn, relations).await?;
    let holders = edges.iter().filter(|ed| ed.prop.is_some()).map(|ed| ed.entity_id.clone());
    let holders = Clusters::of(conn, holders).await?;
    let props: Vec<String> =
        edges.iter().filter_map(|ed| ed.prop.clone()).collect::<BTreeSet<_>>().into_iter().collect();
    let said = sqlx::query_as!(
        Said,
        r#"SELECT id, entity_id, prop, prop_type, left(value, 1000) AS "value!",
                  coalesce(adapter, origin) AS "source!", evidence_sha256, first_seen, last_seen
           FROM graph.statement
           WHERE (entity_id = ANY($1::varchar[])
                  OR entity_id = ANY($2::varchar[]) AND prop = ANY($3::varchar[]) AND prop_type = 'entity')
             AND retracted_at IS NULL AND (ai_status IS NULL OR ai_status = 'accepted')
           ORDER BY id"#,
        &relations.members,
        &holders.members,
        &props,
    )
    .fetch_all(&mut *conn)
    .await?;
    let named = said.iter().filter(|st| st.prop_type == "entity").map(|st| st.value.clone());
    let named = roots_of(conn, named).await?;
    let mut by_root: HashMap<&str, Vec<&Said>> = HashMap::new();
    for st in &said {
        if let Some(root) =
            relations.root_of.get(&st.entity_id).or_else(|| holders.root_of.get(&st.entity_id))
        {
            by_root.entry(root).or_default().push(st);
        }
    }

    let asked: HashMap<(String, String), Pair<'a>> =
        pairs.iter().map(|pair| ((pair.0.to_owned(), pair.1.to_owned()), *pair)).collect();
    for ed in &edges {
        let pair = if ed.forward { (&ed.source_id, &ed.target_id) } else { (&ed.target_id, &ed.source_id) };
        let Some(pair) = asked.get(&(pair.0.clone(), pair.1.clone())) else { continue };
        let schema = model().get(&ed.schema);
        let own = by_root.get(ed.entity_id.as_str()).into_iter().flatten();
        let forward = ed.directed.then_some(ed.forward);
        let link = match &ed.prop {
            None => {
                let label =
                    schema.map_or("", |s| if s.edge_label.is_empty() { &s.label } else { &s.edge_label });
                let mut link = Link::new(LinkKind::Relation, &ed.schema, label);
                link.relation = Some(ed.entity_id.clone());
                for st in own {
                    link.said(st);
                    if st.prop_type != "entity" {
                        let values = link.values.entry(st.prop.clone()).or_default();
                        if values.len() < MAX_SHOWN && !values.contains(&st.value) {
                            values.push(st.value.clone());
                        }
                    }
                }
                link
            }
            Some(prop) => {
                let label = schema.and_then(|s| s.get(prop)).map_or("", |prop| &prop.label);
                let mut link = Link::new(LinkKind::Property, prop, label);
                let names = |st: &&&Said| {
                    st.prop == *prop && named.get(&st.value).is_some_and(|root| *root == ed.target_id)
                };
                own.filter(names).for_each(|st| link.said(st));
                link
            }
        };
        out.entry(*pair).or_default().push(Link { forward, ..link });
    }
    Ok(())
}

/// The values each pair shares, those that connect everything left out.
async fn shared<'a>(
    conn: &mut PgConnection,
    pairs: &BTreeSet<Pair<'a>>,
    way: &Way,
    web: &Web,
    out: &mut HashMap<Pair<'a>, Vec<Link>>,
) -> Result<()> {
    let both: BTreeSet<&str> = pairs.iter().flat_map(|(a, b)| [*a, *b]).collect();
    let clusters = Clusters::of(conn, both.into_iter().map(str::to_owned)).await?;
    let rows = sqlx::query!(
        r#"SELECT id, case_id, entity_id, prop, prop_type, left(value, 1000) AS "value!", value_norm AS "norm!",
                  coalesce(adapter, origin) AS "source!", evidence_sha256, first_seen, last_seen
           FROM graph.statement
           WHERE entity_id = ANY($1::varchar[]) AND prop = ANY($2::varchar[]) AND value_norm <> ''
             AND retracted_at IS NULL AND (ai_status IS NULL OR ai_status = 'accepted')
           ORDER BY id"#,
        &clusters.members,
        &way.shared,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut held: HashMap<&str, BTreeMap<Held, Vec<Said>>> = HashMap::new();
    for row in rows {
        let Some(root) = clusters.root_of.get(&row.entity_id) else { continue };
        let value = (row.case_id, row.prop_type.clone(), row.norm);
        if web.common.contains(&value) {
            continue;
        }
        held.entry(root).or_default().entry(value).or_default().push(Said {
            id: row.id,
            entity_id: row.entity_id,
            prop: row.prop,
            prop_type: row.prop_type,
            value: row.value,
            source: row.source,
            evidence_sha256: row.evidence_sha256,
            first_seen: row.first_seen,
            last_seen: row.last_seen,
        });
    }
    for pair in pairs {
        let (Some(a), Some(b)) = (held.get(pair.0), held.get(pair.1)) else { continue };
        for (value, of_a) in a {
            let Some(of_b) = b.get(value) else { continue };
            let Some(first) = of_a.first() else { continue };
            let label = model().schemata().find_map(|s| s.get(&first.prop)).map_or("", |prop| &prop.label);
            let mut link = Link::new(LinkKind::Value, &first.prop, label);
            link.value = Some(first.value.clone());
            of_a.iter().chain(of_b).for_each(|st| link.said(st));
            out.entry(*pair).or_default().push(link);
        }
    }
    Ok(())
}
