//! One thing across cases (GRAPH-013): an entity with what it is the same as in other cases, every
//! value with who says it and in which case, what disagrees, its links and its notes; as the graph
//! is, or as it was on a past date with what changed since.
//!
//! All of it is computed on read, from what the graph keeps: a statement has the time it was first
//! said, accepted and retracted, a merge the times it was made and undone, the operator's word on two
//! entities the times it stood. What the graph doesn't keep can't be shown: a note's earlier text,
//! a deleted note, and when a value was said again between the first time and the last.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use heimdall_ftm::{PropertyType, model};
use heimdall_graph::edges::edges_for;
use heimdall_graph::routes::output::{opt_time, real, time};
use heimdall_graph::service::roots_of;
use serde::Serialize;
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::error::{ExploreError, Result};
use crate::run::MAX_CHARS;
use crate::same::{self, NOW, Thing, Things, Why, Word};
use crate::sql::Scope;

/// Entities that are one thing, at most.
pub const MAX_ENTITIES: usize = 100;
/// Statements read about it; the first ones made are kept.
pub const MAX_STATEMENTS: usize = 20_000;
/// Different values shown of one property.
pub const MAX_VALUES: usize = 200;
/// Statements shown for one value.
pub const MAX_SAID: usize = 50;
/// Links, notes, and changes of one kind.
pub const MAX_LISTED: usize = 500;

/// Properties that have one true value, so that two different ones can't both be right. For any other,
/// several values are what one expects: emails, aliases, a flag that changed.
pub const SINGLE: [&str; 13] = [
    "birthCountry",
    "birthDate",
    "buildDate",
    "deathDate",
    "dissolutionDate",
    "gender",
    "icao24",
    "imoNumber",
    "incorporationDate",
    "leiCode",
    "onionAddress",
    "serialNumber",
    "sha256",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Case {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Named {
    pub id: String,
    pub case: Case,
    pub schema: String,
    pub caption: String,
}

/// One thing, everywhere it is known.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Across {
    /// The moment it is shown as of; `None` for now.
    #[serde(serialize_with = "opt_time")]
    pub at: Option<OffsetDateTime>,
    /// Whether anything was stated about the entity asked for. If not, the lists are empty.
    pub known: bool,
    /// The entity asked for, or what it was merged into.
    pub entity: Option<Named>,
    /// It and what it is the same as, by when they became known.
    pub entities: Vec<Part>,
    /// Why they are one.
    pub links: Vec<Joined>,
    /// What the operator said about them, the last word first.
    pub words: Vec<Said>,
    pub properties: Vec<Property>,
    /// What it is linked to.
    pub linked: Vec<Edge>,
    /// The operator's notes on it, newest first.
    pub notes: Vec<Note>,
    /// What changed from `at` until now.
    pub changes: Option<Changes>,
    /// Something reached a limit, so there is more than is listed.
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Part {
    #[serde(flatten)]
    pub entity: Named,
    /// What was merged into it.
    pub merged: Vec<String>,
    #[serde(serialize_with = "time")]
    pub known_since: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Joined {
    pub a: String,
    pub b: String,
    pub why: Why,
}

/// The operator's word on two entities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Said {
    pub id: String,
    pub a: Named,
    pub b: Named,
    pub same: bool,
    pub note: String,
    #[serde(serialize_with = "time")]
    pub decided_at: OffsetDateTime,
    /// They aren't the same, and yet both are part of this thing by way of others.
    pub contradicted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Property {
    pub name: String,
    pub label: String,
    #[serde(rename = "type")]
    pub kind: String,
    /// It has one true value, and those stated can't all be right.
    pub disagree: bool,
    /// How many different values there are; at most [`MAX_VALUES`] are listed.
    pub total: usize,
    pub values: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Value {
    /// The value as first stated, or its first [`MAX_CHARS`] characters.
    pub value: String,
    pub cut: bool,
    /// What it names, when it is another entity.
    pub entity: Option<Named>,
    /// How many statements say it; at most [`MAX_SAID`] are listed, the first ones.
    pub total: usize,
    pub said: Vec<Statement>,
}

/// Who says a value, and where.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Statement {
    pub id: i64,
    /// The entity of [`Across::entities`] that shows it.
    pub entity_id: String,
    pub case_id: String,
    /// The tool, or `operator`.
    pub source: String,
    pub origin: String,
    pub run_id: Option<String>,
    pub evidence_sha256: Option<String>,
    #[serde(serialize_with = "real")]
    pub confidence: f32,
    /// Since when the graph has it: when it was first said, or a model's word was accepted.
    #[serde(serialize_with = "time")]
    pub known_since: OffsetDateTime,
    /// When it was last said; `None` when that was after the date shown, because when it was last said
    /// before isn't kept.
    #[serde(serialize_with = "opt_time")]
    pub last_seen: Option<OffsetDateTime>,
    /// When it was taken back, after the date shown.
    #[serde(serialize_with = "opt_time")]
    pub retracted_at: Option<OffsetDateTime>,
}

/// A line of the graph with this thing at one end.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Edge {
    pub source: Named,
    pub target: Named,
    /// The relationship it stands for (`Ownership`), or none when `prop` of `source` names `target`.
    pub relation: Option<Named>,
    pub schema: String,
    pub prop: Option<String>,
    pub directed: bool,
    /// Who says so, and from what evidence.
    pub sources: Vec<String>,
    pub evidence: Vec<String>,
    /// The statements that name each end, for telling whether it is the same line at two moments.
    #[serde(skip)]
    ends: [BTreeSet<i64>; 2],
}

impl Edge {
    /// Both rest on a statement in common: ends that were merged, or came apart, are named as before.
    fn is(&self, other: &Self) -> bool {
        self.ends.iter().zip(&other.ends).all(|(a, b)| (a.is_empty() && b.is_empty()) || !a.is_disjoint(b))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Note {
    pub id: String,
    /// The entity of [`Across::entities`] it is on.
    pub entity_id: String,
    pub case_id: String,
    pub body_md: String,
    #[serde(serialize_with = "time")]
    pub created_at: OffsetDateTime,
    #[serde(serialize_with = "time")]
    pub updated_at: OffsetDateTime,
    /// It was edited after the date shown: this is its text now.
    pub edited_since: bool,
}

/// From the date shown until now. What came and went in between isn't in it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Changes {
    /// Entities that are part of it now and weren't: made since, merged into it, or found or said to be
    /// the same.
    pub joined: Vec<Moved>,
    /// Those that were and no longer are.
    pub left: Vec<Moved>,
    /// Values with statements that came or went.
    pub values: Vec<Changed>,
    pub linked: Vec<Edge>,
    pub unlinked: Vec<Edge>,
    /// Notes written or edited since, as they are now.
    pub notes: Vec<Note>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Moved {
    pub id: String,
    /// What shows it, on the side where it is part of this thing.
    pub entity: Named,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Changed {
    pub property: String,
    pub label: String,
    pub value: String,
    pub cut: bool,
    pub entity: Option<Named>,
    /// Whether anyone said it on the date shown, and whether anyone does now.
    pub was: bool,
    pub is: bool,
    pub came: Vec<Statement>,
    pub went: Vec<Statement>,
}

/// The thing that `entity_id` is, in the cases of `scope`: as the graph is, or as it was at `at`.
/// Run it in [`crate::run::begin`]'s snapshot.
pub async fn across(
    conn: &mut PgConnection,
    entity_id: &str,
    scope: &Scope,
    at: Option<OffsetDateTime>,
) -> Result<Across> {
    let known = sqlx::query_scalar!(
        r#"SELECT 1 AS "n!" FROM graph.entity WHERE id = $1 AND ($2::varchar[] IS NULL OR case_id = ANY($2::varchar[]))"#,
        entity_id,
        scope.as_deref() as Option<&[String]>,
    )
    .fetch_optional(&mut *conn)
    .await?;
    if known.is_none() {
        return Err(ExploreError::refused(404, "entity not found"));
    }
    let then = Seen::read(conn, entity_id, scope, at.unwrap_or(NOW)).await?;
    let now = match at {
        Some(_) => Some(Seen::read(conn, entity_id, scope, NOW).await?),
        None => None,
    };
    let changes = match &now {
        Some(now) => Some(changes(conn, &then, now).await?),
        None => None,
    };
    let truncated = then.truncated || now.is_some_and(|now| now.truncated);
    let mut page = then.page(at);
    page.truncated |= truncated;
    if let Some((changes, more)) = changes {
        page.changes = Some(changes);
        page.truncated |= more;
    }
    Ok(page)
}

// --- a moment -------------------------------------------------------------------------------------

/// A statement, with what it is compared by.
#[derive(Debug, Clone)]
struct Row {
    member: String,
    prop: String,
    prop_type: String,
    value: String,
    cut: bool,
    /// Equal for values that are the same (03 §3).
    key: String,
    said: Statement,
}

/// A statement that names another entity.
struct Naming<'a> {
    id: i64,
    prop: &'a str,
    /// What it named is part of.
    end: &'a str,
    source: &'a str,
    evidence: Option<&'a str>,
}

/// All that was known of a thing at a moment.
struct Seen {
    at: OffsetDateTime,
    root: Option<String>,
    /// The clusters that are one thing.
    parts: Things,
    links: Vec<Joined>,
    words: Vec<Said>,
    rows: Vec<Row>,
    edges: Vec<Edge>,
    notes: Vec<Note>,
    names: Names,
    truncated: bool,
}

impl Seen {
    async fn read(
        conn: &mut PgConnection,
        entity_id: &str,
        scope: &Scope,
        at: OffsetDateTime,
    ) -> Result<Self> {
        let start = same::things(conn, &[entity_id.to_owned()], scope, at).await?;
        let mut out = Self {
            at,
            root: start.root.get(entity_id).cloned(),
            parts: Things::default(),
            links: Vec::new(),
            words: Vec::new(),
            rows: Vec::new(),
            edges: Vec::new(),
            notes: Vec::new(),
            names: Names::default(),
            truncated: false,
        };
        let Some(start) = out.root.as_ref().and_then(|root| start.by_id.get(root)).cloned() else {
            return Ok(out);
        };
        let words = out.gather(conn, &start, scope).await?;
        out.names.learn(conn, &out.parts, at).await?;
        out.state(conn, words, scope).await?;
        out.read_rows(conn).await?;
        out.read_edges(conn, scope).await?;
        out.read_notes(conn).await?;
        Ok(out)
    }

    /// Finds what `start` is the same as, and what those are the same as in turn. Each has to fit
    /// `start` as well as the one that led to it, so that a chain doesn't end at something that can't be
    /// it: not said or kept to be another, of a schema that fits, and by an email only while the strong
    /// identifiers don't differ. Returns what the operator said on the way.
    async fn gather(&mut self, conn: &mut PgConnection, start: &Thing, scope: &Scope) -> Result<Vec<Word>> {
        let mut parts: BTreeMap<String, Thing> = BTreeMap::from([(start.id.clone(), start.clone())]);
        let mut joined: BTreeMap<(String, String), Why> = BTreeMap::new();
        let mut words: BTreeMap<String, Word> = BTreeMap::new();
        let apart = kept_apart(conn, &start.members, self.at).await?;
        let mut others: Option<BTreeSet<String>> = None;
        let mut next = vec![start.id.clone()];
        while !next.is_empty() && start.live {
            let step = same::step(conn, &next, scope, self.at).await?;
            self.truncated |= step.truncated;
            // The first step asks about `start`: what isn't it stays out all the way.
            let others = others.get_or_insert_with(|| not_it(start, &step.words, &step.things, &apart));
            next.clear();
            for link in step.links {
                let Some(other) = step.things.by_id.get(&link.b) else { continue };
                let fits = !other.members.iter().any(|id| others.contains(id))
                    && heimdall_graph::service::compatible(&start.schema, &other.schema).is_some()
                    && !(link.why == Why::Email && start.contradicts(other));
                if !fits && other.id != start.id {
                    continue;
                }
                if !parts.contains_key(&other.id) {
                    if parts.len() >= MAX_ENTITIES {
                        self.truncated = true;
                        continue;
                    }
                    parts.insert(other.id.clone(), other.clone());
                    next.push(other.id.clone());
                }
                let key = if link.a < link.b { (link.a, link.b) } else { (link.b, link.a) };
                let why = joined.entry(key).or_insert(link.why);
                *why = (*why).min(link.why);
            }
            words.extend(step.words.into_iter().map(|word| (word.id.clone(), word)));
        }
        self.links = joined.into_iter().map(|((a, b), why)| Joined { a, b, why }).collect();
        for thing in parts.into_values() {
            for id in &thing.members {
                self.parts.root.insert(id.clone(), thing.id.clone());
            }
            self.parts.by_id.insert(thing.id.clone(), thing);
        }
        let mut words: Vec<Word> = words.into_values().collect();
        words.sort_by(|x, y| (y.decided_at, &y.id).cmp(&(x.decided_at, &x.id)));
        Ok(words)
    }

    async fn state(&mut self, conn: &mut PgConnection, words: Vec<Word>, scope: &Scope) -> Result<()> {
        let ids: Vec<String> =
            words.iter().flat_map(|word| [word.entity_a.clone(), word.entity_b.clone()]).collect();
        let ends = same::things(conn, &ids, scope, self.at).await?;
        self.names.learn(conn, &ends, self.at).await?;
        self.truncated |= words.len() > MAX_LISTED;
        for word in words.into_iter().take(MAX_LISTED) {
            let (Some(a), Some(b)) = (self.names.of(&word.entity_a), self.names.of(&word.entity_b)) else {
                continue; // About an entity of a case that isn't in scope.
            };
            let both = self.parts.by_id.contains_key(&a.id) && self.parts.by_id.contains_key(&b.id);
            // Only the last word on two entities counts, and they come in that order.
            let last = !self
                .words
                .iter()
                .any(|w| (&w.a.id, &w.b.id) == (&a.id, &b.id) || (&w.a.id, &w.b.id) == (&b.id, &a.id));
            self.words.push(Said {
                id: word.id,
                contradicted: !word.same && both && last,
                a,
                b,
                same: word.same,
                note: word.note,
                decided_at: word.decided_at,
            });
        }
        Ok(())
    }

    async fn read_rows(&mut self, conn: &mut PgConnection) -> Result<()> {
        let limit = i64::try_from(MAX_STATEMENTS).unwrap_or(i64::MAX);
        let rows = sqlx::query!(
            r#"SELECT st.id, st.entity_id, st.case_id, st.prop, st.prop_type, left(st.value, $3) AS "value!",
                      length(st.value) > $3 AS "cut!",
                      CASE WHEN st.prop_type = 'entity' THEN st.value ELSE coalesce(st.value_norm, md5(st.value)) END AS "key!",
                      coalesce(st.adapter, st.origin) AS "source!", st.origin, st.run_id, st.evidence_sha256, st.confidence,
                      greatest(st.first_seen, st.decided_at, e.created_at) AS "known_since!", st.last_seen,
                      st.retracted_at
               FROM graph.statement st JOIN graph.entity e ON e.id = st.entity_id
               WHERE st.entity_id = ANY($1::varchar[])
                 AND graph.known_at(st.first_seen, st.retracted_at, st.ai_status, st.decided_at, $2)
               ORDER BY st.id LIMIT $4"#,
            &self.parts.members(),
            self.at,
            MAX_CHARS,
            limit + 1,
        )
        .fetch_all(&mut *conn)
        .await?;
        self.truncated |= rows.len() > MAX_STATEMENTS;
        for row in rows.into_iter().take(MAX_STATEMENTS) {
            let Some(root) = self.parts.root.get(&row.entity_id) else { continue };
            self.rows.push(Row {
                member: row.entity_id,
                prop: row.prop,
                prop_type: row.prop_type,
                value: row.value,
                cut: row.cut,
                key: row.key,
                said: Statement {
                    id: row.id,
                    entity_id: root.clone(),
                    case_id: row.case_id,
                    source: row.source,
                    origin: row.origin,
                    run_id: row.run_id,
                    evidence_sha256: row.evidence_sha256,
                    confidence: row.confidence,
                    known_since: row.known_since,
                    last_seen: Some(row.last_seen).filter(|seen| *seen <= self.at),
                    retracted_at: row.retracted_at,
                },
            });
        }
        Ok(())
    }

    /// The lines with one of the parts at an end, worked out from the statements as the graph's own
    /// edges are (ADR-0020). Those only hold for now.
    async fn read_edges(&mut self, conn: &mut PgConnection, scope: &Scope) -> Result<()> {
        let members = self.parts.members();
        let cases: BTreeSet<String> = self.parts.by_id.values().map(|part| part.case_id.clone()).collect();
        let limit = i64::try_from(MAX_LISTED).unwrap_or(i64::MAX);
        // Two halves, because each has its own index.
        let mut holders = sqlx::query_scalar!(
            r#"SELECT entity_id AS "id!" FROM (
                 SELECT st.entity_id FROM graph.statement st
                 WHERE st.prop_type = 'entity' AND st.value = ANY($1::text[]) AND st.case_id = ANY($3::varchar[])
                   AND st.retracted_at IS NULL
                   AND graph.known_at(st.first_seen, st.retracted_at, st.ai_status, st.decided_at, $2)
                 UNION
                 SELECT st.entity_id FROM graph.statement st
                 WHERE st.prop_type = 'entity' AND st.value = ANY($1::text[]) AND st.case_id = ANY($3::varchar[])
                   AND st.retracted_at IS NOT NULL
                   AND graph.known_at(st.first_seen, st.retracted_at, st.ai_status, st.decided_at, $2)) h
               ORDER BY entity_id LIMIT $4"#,
            &members,
            self.at,
            &Vec::from_iter(cases),
            limit + 1,
        )
        .fetch_all(&mut *conn)
        .await?;
        self.truncated |= holders.len() > MAX_LISTED;
        holders.truncate(MAX_LISTED);
        holders.extend(self.parts.by_id.keys().cloned());
        let holders = same::things(conn, &holders, scope, self.at).await?;
        let limit = i64::try_from(MAX_STATEMENTS).unwrap_or(i64::MAX);
        let rows = sqlx::query!(
            r#"SELECT st.id, st.entity_id, st.prop, st.value, coalesce(st.adapter, st.origin) AS "source!", st.evidence_sha256
               FROM graph.statement st JOIN graph.entity e ON e.id = st.entity_id
               WHERE st.entity_id = ANY($1::varchar[]) AND st.prop_type = 'entity' AND e.created_at <= $2
                 AND graph.known_at(st.first_seen, st.retracted_at, st.ai_status, st.decided_at, $2)
               ORDER BY st.id LIMIT $3"#,
            &holders.members(),
            self.at,
            limit + 1,
        )
        .fetch_all(&mut *conn)
        .await?;
        self.truncated |= rows.len() > MAX_STATEMENTS;
        let ends: BTreeSet<String> = rows.iter().map(|row| row.value.clone()).collect();
        let ends = same::things(conn, &Vec::from_iter(ends), scope, self.at).await?;
        let mut held: BTreeMap<&str, Vec<Naming<'_>>> = BTreeMap::new();
        for row in rows.iter().take(MAX_STATEMENTS) {
            let (Some(holder), Some(end)) = (holders.root.get(&row.entity_id), ends.root.get(&row.value))
            else {
                continue;
            };
            let naming = Naming {
                id: row.id,
                prop: &row.prop,
                end,
                source: &row.source,
                evidence: row.evidence_sha256.as_deref(),
            };
            held.entry(holder).or_default().push(naming);
        }
        let mut found = Vec::new();
        for (holder, said) in held {
            let Some(schema) = holders.by_id.get(holder).map(|holder| holder.schema.as_str()) else {
                continue;
            };
            let pairs: Vec<(&str, &str)> = said.iter().map(|naming| (naming.prop, naming.end)).collect();
            for edge in edges_for(schema, holder, &pairs) {
                let ours = |id: &String| self.parts.by_id.contains_key(id);
                if edge.source_id == edge.target_id || !(ours(&edge.source_id) || ours(&edge.target_id)) {
                    continue;
                }
                let (from, to) = match (&edge.prop, model().get(&edge.schema)) {
                    (Some(prop), _) => (None, Some(prop.as_str())),
                    (None, Some(schema)) => (schema.edge_source.as_deref(), schema.edge_target.as_deref()),
                    (None, None) => (None, None),
                };
                let naming = |prop: Option<&str>, end: &str| -> Vec<&Naming<'_>> {
                    said.iter().filter(|naming| Some(naming.prop) == prop && naming.end == end).collect()
                };
                let ends = [naming(from, &edge.source_id), naming(to, &edge.target_id)];
                let sources: BTreeSet<&str> = ends.iter().flatten().map(|naming| naming.source).collect();
                let evidence: BTreeSet<&str> =
                    ends.iter().flatten().filter_map(|naming| naming.evidence).collect();
                let list = |set: BTreeSet<&str>| set.into_iter().take(MAX_SAID).map(str::to_owned).collect();
                let ends = ends.map(|said| said.into_iter().map(|naming| naming.id).collect());
                found.push((edge, list(sources), list(evidence), ends));
            }
        }
        self.truncated |= found.len() > MAX_LISTED;
        found.truncate(MAX_LISTED);
        let shown: BTreeSet<&String> = found
            .iter()
            .flat_map(|(edge, ..)| {
                [Some(&edge.source_id), Some(&edge.target_id), edge.rel_entity_id.as_ref()]
            })
            .flatten()
            .collect();
        let shown = same::things(conn, &Vec::from_iter(shown.into_iter().cloned()), scope, self.at).await?;
        self.names.learn(conn, &shown, self.at).await?;
        for (edge, sources, evidence, ends) in found {
            let (Some(source), Some(target)) =
                (self.names.of(&edge.source_id), self.names.of(&edge.target_id))
            else {
                continue;
            };
            self.edges.push(Edge {
                source,
                target,
                relation: edge.rel_entity_id.as_ref().and_then(|id| self.names.of(id)),
                schema: edge.schema,
                prop: edge.prop,
                directed: edge.directed,
                sources,
                evidence,
                ends,
            });
        }
        // What its own values name, where that made no line of the graph.
        let named: BTreeSet<String> =
            self.rows.iter().filter(|row| row.prop_type == "entity").map(|row| row.key.clone()).collect();
        let named = same::things(conn, &Vec::from_iter(named), scope, self.at).await?;
        self.names.learn(conn, &named, self.at).await
    }

    async fn read_notes(&mut self, conn: &mut PgConnection) -> Result<()> {
        let limit = i64::try_from(MAX_LISTED).unwrap_or(i64::MAX);
        let rows = sqlx::query!(
            r#"SELECT id, entity_id AS "entity_id!", case_id, body_md, created_at, updated_at FROM core.note
               WHERE entity_id = ANY($1::varchar[]) AND created_at <= $2 ORDER BY created_at DESC, id DESC LIMIT $3"#,
            &self.parts.members(),
            self.at,
            limit + 1,
        )
        .fetch_all(&mut *conn)
        .await?;
        self.truncated |= rows.len() > MAX_LISTED;
        for row in rows.into_iter().take(MAX_LISTED) {
            let Some(root) = self.parts.root.get(&row.entity_id) else { continue };
            self.notes.push(Note {
                id: row.id,
                entity_id: root.clone(),
                case_id: row.case_id,
                body_md: row.body_md,
                created_at: row.created_at,
                updated_at: row.updated_at,
                edited_since: row.updated_at > self.at,
            });
        }
        Ok(())
    }

    fn page(self, at: Option<OffsetDateTime>) -> Across {
        let known =
            self.root.as_ref().and_then(|root| self.parts.by_id.get(root)).is_some_and(|part| part.live);
        let mut since: HashMap<&str, OffsetDateTime> = HashMap::new();
        for row in &self.rows {
            let first = since.entry(&row.said.entity_id).or_insert(row.said.known_since);
            *first = (*first).min(row.said.known_since);
        }
        let mut entities: Vec<Part> = self
            .parts
            .by_id
            .values()
            .filter_map(|part| {
                Some(Part {
                    entity: self.names.of(&part.id)?,
                    merged: part.members.iter().filter(|id| **id != part.id).cloned().collect(),
                    known_since: *since.get(part.id.as_str())?,
                })
            })
            .collect();
        entities.sort_by(|x, y| (x.known_since, &x.entity.id).cmp(&(y.known_since, &y.entity.id)));
        let (properties, more) = self.properties();
        Across {
            at,
            known,
            entity: self.root.as_ref().and_then(|root| self.names.of(root)),
            entities,
            properties,
            links: self.links,
            words: self.words,
            linked: self.edges,
            notes: self.notes,
            changes: None,
            truncated: self.truncated || more,
        }
    }

    /// The values by property, each with who says it; and whether some were left out.
    fn properties(&self) -> (Vec<Property>, bool) {
        let mut props: BTreeMap<&str, Vec<Vec<&Row>>> = BTreeMap::new();
        let mut place: HashMap<(&str, &str), usize> = HashMap::new();
        for row in &self.rows {
            // An entity named before and after a merge is one.
            let key = if row.prop_type == "entity" { self.names.root(&row.key) } else { &row.key };
            let values = props.entry(&row.prop).or_default();
            let n = *place.entry((&row.prop, key)).or_insert_with(|| {
                values.push(Vec::new());
                values.len() - 1
            });
            values[n].push(row);
        }
        let mut more = false;
        let out = props
            .into_iter()
            .map(|(name, values)| {
                let first = values[0][0];
                let disagree = SINGLE.contains(&name)
                    && differ(first, &values.iter().map(|rows| rows[0].key.as_str()).collect::<Vec<_>>());
                more |= values.len() > MAX_VALUES || values.iter().any(|rows| rows.len() > MAX_SAID);
                Property {
                    name: name.to_owned(),
                    label: self.label(first),
                    kind: first.prop_type.clone(),
                    disagree,
                    total: values.len(),
                    values: values
                        .iter()
                        .take(MAX_VALUES)
                        .map(|rows| Value {
                            value: rows[0].value.clone(),
                            cut: rows[0].cut,
                            entity: self.names.named(rows[0]),
                            total: rows.len(),
                            said: rows.iter().take(MAX_SAID).map(|row| row.said.clone()).collect(),
                        })
                        .collect(),
                }
            })
            .collect();
        (out, more)
    }

    fn label(&self, row: &Row) -> String {
        let part = self.parts.of(&row.member);
        let schema = part.and_then(|part| model().get(&part.schema));
        schema.and_then(|schema| schema.get(&row.prop)).map_or_else(|| row.prop.clone(), |p| p.label.clone())
    }
}

/// Whether values of a property with one true value can't all be right. A date is as exact as it is
/// known: `1980` and `1980-05-17` can both be.
fn differ(of: &Row, values: &[&str]) -> bool {
    if of.prop_type == PropertyType::Date.name() {
        let exact = values.iter().copied().max_by_key(|value| value.len()).unwrap_or_default();
        values.iter().any(|value| !exact.starts_with(*value))
    } else {
        values.len() > 1
    }
}

/// The entities the operator said at `at` aren't `start`, or kept apart from it in its own case.
fn not_it(start: &Thing, words: &[Word], things: &Things, apart: &[String]) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = apart.iter().cloned().collect();
    let mut heard: BTreeSet<&str> = BTreeSet::new();
    for word in words {
        let (Some(a), Some(b)) = (things.of(&word.entity_a), things.of(&word.entity_b)) else { continue };
        let other = if a.id == start.id { b } else { a };
        // The last word comes first, and is the one that counts.
        if heard.insert(&other.id) && !word.same {
            out.extend(other.members.iter().cloned());
        }
    }
    out
}

/// What the operator kept apart from any of `ids` in their case at a moment.
async fn kept_apart(conn: &mut PgConnection, ids: &[String], at: OffsetDateTime) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar!(
        r#"SELECT CASE WHEN entity_a = ANY($1::varchar[]) THEN entity_b ELSE entity_a END AS "id!"
           FROM graph.kept_apart WHERE graph.stood_at(since, until, $2)
             AND (entity_a = ANY($1::varchar[]) OR entity_b = ANY($1::varchar[]))"#,
        ids,
        at,
    )
    .fetch_all(&mut *conn)
    .await?)
}

// --- names ----------------------------------------------------------------------------------------

/// What entities were called at a moment.
#[derive(Default)]
struct Names {
    root: HashMap<String, String>,
    named: HashMap<String, Named>,
}

impl Names {
    fn root<'a>(&'a self, id: &'a str) -> &'a str {
        self.root.get(id).map_or(id, String::as_str)
    }

    fn of(&self, id: &str) -> Option<Named> {
        self.named.get(self.root(id)).cloned()
    }

    fn named(&self, row: &Row) -> Option<Named> {
        if row.prop_type == "entity" { self.of(&row.key) } else { None }
    }

    async fn learn(&mut self, conn: &mut PgConnection, things: &Things, at: OffsetDateTime) -> Result<()> {
        let new: Vec<&Thing> =
            things.by_id.values().filter(|thing| !self.named.contains_key(&thing.id)).collect();
        if new.is_empty() {
            return Ok(());
        }
        let members: Vec<String> = new.iter().flat_map(|thing| thing.members.iter().cloned()).collect();
        let props: BTreeSet<String> = new
            .iter()
            .filter_map(|thing| model().get(&thing.schema))
            .flat_map(|schema| schema.caption.iter().cloned())
            .collect();
        let rows = sqlx::query!(
            "SELECT entity_id, prop, value FROM graph.statement st \
             WHERE entity_id = ANY($1::varchar[]) AND prop = ANY($2::varchar[]) \
             AND graph.known_at(st.first_seen, st.retracted_at, st.ai_status, st.decided_at, $3) ORDER BY id",
            &members,
            &Vec::from_iter(props),
            at,
        )
        .fetch_all(&mut *conn)
        .await?;
        let mut values: HashMap<&str, Vec<(String, String)>> = HashMap::new();
        for row in rows {
            if let Some(root) = things.root.get(&row.entity_id) {
                values.entry(root).or_default().push((row.prop, row.value));
            }
        }
        let cases: Vec<String> =
            new.iter().map(|thing| thing.case_id.clone()).collect::<BTreeSet<_>>().into_iter().collect();
        let titles: HashMap<String, String> =
            sqlx::query!(r#"SELECT id, title FROM core."case" WHERE id = ANY($1::varchar[])"#, &cases)
                .fetch_all(&mut *conn)
                .await?
                .into_iter()
                .map(|row| (row.id, row.title))
                .collect();
        for thing in new {
            let values = values.remove(thing.id.as_str()).unwrap_or_default();
            let case = Case {
                id: thing.case_id.clone(),
                title: titles.get(&thing.case_id).cloned().unwrap_or_default(),
            };
            let caption = heimdall_ftm::caption(&thing.schema, &values).unwrap_or_default();
            let named = Named { id: thing.id.clone(), case, schema: thing.schema.clone(), caption };
            self.named.insert(thing.id.clone(), named);
            self.root.extend(thing.members.iter().map(|id| (id.clone(), thing.id.clone())));
        }
        Ok(())
    }
}

// --- what changed ---------------------------------------------------------------------------------

/// What is different between two moments; and whether some of it was left out.
async fn changes(conn: &mut PgConnection, then: &Seen, now: &Seen) -> Result<(Changes, bool)> {
    let mut more = false;
    let moved = |here: &Seen, there: &Seen| -> Vec<Moved> {
        let mut ids: Vec<&String> =
            here.parts.root.keys().filter(|id| !there.parts.root.contains_key(*id)).collect();
        ids.sort();
        ids.into_iter()
            .filter(|id| here.parts.of(id).is_some_and(|part| part.live))
            .filter_map(|id| Some(Moved { id: id.clone(), entity: here.names.of(id)? }))
            .collect()
    };

    // The same line, or one between the same two that was said anew.
    let ends: BTreeSet<String> = then
        .edges
        .iter()
        .flat_map(|edge| [Some(&edge.source), Some(&edge.target), edge.relation.as_ref()])
        .flatten()
        .map(|end| end.id.clone())
        .collect();
    let today = roots_of(conn, ends).await?;
    let between = |edge: &Edge| {
        let root = |end: &Named| today.get(&end.id).unwrap_or(&end.id).clone();
        (root(&edge.source), root(&edge.target), edge.relation.as_ref().map(root), edge.prop.clone())
    };
    let was: BTreeSet<_> = then.edges.iter().map(between).collect();
    let is: BTreeSet<_> = now.edges.iter().map(between).collect();
    let new = |edge: &&Edge| !was.contains(&between(edge)) && !then.edges.iter().any(|old| old.is(edge));
    let gone = |edge: &&Edge| !is.contains(&between(edge)) && !now.edges.iter().any(|new| new.is(edge));

    let values = values_changed(then, now);
    let notes = now.notes.iter().filter(|note| note.updated_at > then.at || note.created_at > then.at);
    let mut out = Changes {
        joined: moved(now, then),
        left: moved(then, now),
        values,
        linked: now.edges.iter().filter(new).cloned().collect(),
        unlinked: then.edges.iter().filter(gone).cloned().collect(),
        notes: notes.cloned().collect(),
    };
    fn cut<T>(list: &mut Vec<T>, more: &mut bool) {
        *more |= list.len() > MAX_LISTED;
        list.truncate(MAX_LISTED);
    }
    cut(&mut out.joined, &mut more);
    cut(&mut out.left, &mut more);
    cut(&mut out.values, &mut more);
    cut(&mut out.linked, &mut more);
    cut(&mut out.unlinked, &mut more);
    for value in &mut out.values {
        for list in [&mut value.came, &mut value.went] {
            more |= list.len() > MAX_SAID;
            list.truncate(MAX_SAID);
        }
    }
    Ok((out, more))
}

/// Statements that are there on one side only, by the value they say.
fn values_changed(then: &Seen, now: &Seen) -> Vec<Changed> {
    fn key<'a>(row: &'a Row, now: &'a Seen) -> (&'a str, &'a str) {
        // Named by what it is today: a value that only names something merged since is the same.
        let key = if row.prop_type == "entity" { now.names.root(&row.key) } else { &row.key };
        (&row.prop, key)
    }
    let ids = |seen: &Seen| seen.rows.iter().map(|row| row.said.id).collect::<BTreeSet<i64>>();
    let (then_ids, now_ids) = (ids(then), ids(now));
    let was: BTreeSet<_> = then.rows.iter().map(|row| key(row, now)).collect();
    let is: BTreeSet<_> = now.rows.iter().map(|row| key(row, now)).collect();
    let mut out: BTreeMap<(&str, &str), Changed> = BTreeMap::new();
    let sides = [(then, &now_ids, false), (now, &then_ids, true)];
    for (seen, other, came) in sides {
        for row in seen.rows.iter().filter(|row| !other.contains(&row.said.id)) {
            let at = key(row, now);
            let changed = out.entry(at).or_insert_with(|| Changed {
                property: row.prop.clone(),
                label: seen.label(row),
                value: row.value.clone(),
                cut: row.cut,
                entity: now.names.named(row).or_else(|| seen.names.named(row)),
                was: was.contains(&at),
                is: is.contains(&at),
                came: Vec::new(),
                went: Vec::new(),
            });
            if came { &mut changed.came } else { &mut changed.went }.push(row.said.clone());
        }
    }
    out.into_values().collect()
}
