//! Which entities are one thing (GRAPH-003): the rules of [`crate::resolution`], applied in memory to
//! any number of entities at once.
//!
//! A [`Matcher`] holds the merged clusters it was asked about, with the values the rules look at, and
//! every other cluster of the case that shares one of them. A single write and a load of 50,000 rows
//! ask the database the same few questions; what they decide is written back by
//! [`crate::resolution::resolve_many`].

use std::collections::{BTreeSet, HashMap, HashSet};

use sqlx::PgConnection;

use crate::error::Result;
use crate::models::Entity;
use crate::service::{SAME_AVATAR, compatible, group_props, is_a};

/// Weak matches (GRAPH-003): the properties both entities must share a value of, by group.
const GROUP_OF: [(&str, &str); 7] = [
    ("name", "name"),
    ("birthDate", "birthDate"),
    ("country", "country"),
    ("jurisdiction", "country"),
    ("address", "address"),
    ("phone", "phone"),
    ("email", "email"),
];

/// The rules a weak match must meet, best first. A name alone is too common to suggest anything.
pub const RULES: [(&[&str], f32, &str); 5] = [
    (&["name", "birthDate"], 0.9, "same name and birth date"),
    (&["phone"], 0.8, "same phone number"),
    (&["email"], 0.8, "same email"),
    (&["name", "address"], 0.7, "same name and address"),
    (&["name", "country"], 0.6, "same name and country"),
];

/// The rule of a live [`SAME_AVATAR`] link: score and reason. The one weak rule that holds between
/// different strong identifiers: accounts on two platforms always have those, and one person using both
/// is what a shared avatar hints at (INV-003).
pub const SAME_AVATAR_RULE: (f32, &str) = (0.6, "same avatar");

/// Why two companies merged that share a register number but not a fingerprint.
const SAME_NUMBER: &str = "same register number";

/// What the strong rules look at besides fingerprints. An LEI is the stronger identifier (03 §3), so a
/// company known by its LEI has another fingerprint than the same company known by its number alone;
/// the number is what brings the two together, unless each has an LEI of its own.
const STRONG: [&str; 3] = ["email", REGISTERED, "leiCode"];

/// Not a property but what two of them say: the entity's number in its country's company register
/// ([`heimdall_ftm::register_number`]), read from its own values. A number that repeats within its country
/// (a German one, between courts) says too little to be one, whichever source wrote it.
const REGISTERED: &str = "jurisdiction:registrationNumber";

/// The properties of which every rule in [`RULES`] needs one. The case is searched for these only: in
/// a big case thousands share a country.
const ANCHORS: [&str; 3] = ["name", "phone", "email"];

/// Ids sent to the database in one query.
const CHUNK: usize = 20_000;

/// An entity's place in [`Matcher::nodes`].
type Node = usize;
/// A (property, pivot form) pair some entity states.
type Fact = usize;

/// One entity, by its own statements.
struct Known {
    entity: Entity,
    parent: Option<Node>,
    live: bool,
    facts: Vec<Fact>,
}

/// What a merged cluster holds, kept at its root.
#[derive(Default)]
struct Cluster {
    members: Vec<Node>,
    fingerprints: BTreeSet<String>,
    facts: HashSet<Fact>,
    live: bool,
}

/// A merge the strong rules ask for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Merge {
    pub kept: String,
    pub merged: String,
    pub reason: &'static str,
    /// The schema the kept entity shows from then on.
    pub schema: String,
    /// Everything that was merged into `merged`, and itself.
    pub moved: Vec<String>,
}

/// A weak match, the pair in id order.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Suggestion {
    pub a: String,
    pub b: String,
    pub reason: &'static str,
    pub score: f32,
}

pub(crate) struct Matcher {
    case_id: String,
    nodes: Vec<Known>,
    index: HashMap<String, Node>,
    /// By root; a merged-away root's is empty.
    clusters: HashMap<Node, Cluster>,
    facts: Vec<(&'static str, Vec<Node>)>,
    fact_index: HashMap<(&'static str, String), Fact>,
    by_fingerprint: HashMap<String, Vec<Node>>,
    /// The two accounts of each live avatar link looked at.
    avatars: Vec<(Node, Node)>,
    /// Pairs the operator keeps apart, both ways.
    apart: HashMap<Node, Vec<Node>>,
    /// Entities whose values the case was already searched for.
    searched: HashSet<Node>,
    /// Roots with nothing left to merge with, until something joins them: a cluster of thousands is
    /// then looked at once, not once for each of its members.
    alone: HashSet<Node>,
}

/// The properties the rules look at.
fn properties() -> impl Iterator<Item = &'static str> {
    GROUP_OF.iter().map(|(prop, _)| *prop).chain(["leiCode"])
}

fn group_of(prop: &str) -> &'static str {
    GROUP_OF.iter().find(|(p, _)| *p == prop).map_or("", |(_, group)| group)
}

impl Matcher {
    pub fn new(case_id: &str) -> Self {
        Self {
            case_id: case_id.to_owned(),
            nodes: Vec::new(),
            index: HashMap::new(),
            clusters: HashMap::new(),
            facts: Vec::new(),
            fact_index: HashMap::new(),
            by_fingerprint: HashMap::new(),
            avatars: Vec::new(),
            apart: HashMap::new(),
            searched: HashSet::new(),
            alone: HashSet::new(),
        }
    }

    /// Know these entities, with everything merged with them. Ids that aren't in the case are passed
    /// over.
    pub async fn add(&mut self, conn: &mut PgConnection, ids: &[String]) -> Result<()> {
        let wanted: BTreeSet<&String> = ids.iter().filter(|id| !self.index.contains_key(*id)).collect();
        let wanted: Vec<String> = wanted.into_iter().cloned().collect();
        for chunk in wanted.chunks(CHUNK) {
            self.add_chunk(conn, chunk).await?;
        }
        Ok(())
    }

    async fn add_chunk(&mut self, conn: &mut PgConnection, ids: &[String]) -> Result<()> {
        let entities = sqlx::query_as!(
            Entity,
            r#"WITH RECURSIVE up(id, merged_into) AS (
                   SELECT e.id, e.merged_into FROM graph.entity e
                   WHERE e.id = ANY($1::varchar[]) AND e.case_id = $2
                 UNION
                   SELECT e.id, e.merged_into FROM up JOIN graph.entity e ON e.id = up.merged_into
               ), down(id) AS (
                   SELECT id FROM up WHERE merged_into IS NULL
                 UNION
                   SELECT e.id FROM graph.entity e JOIN down ON e.merged_into = down.id
               )
               SELECT e.id, e.case_id, e.schema, e.base_schema, e.caption, e.fingerprint, e.merged_into,
                      e.created_at, e.updated_at
               FROM down JOIN graph.entity e ON e.id = down.id"#,
            ids,
            self.case_id,
        )
        .fetch_all(&mut *conn)
        .await?;
        let mut new = Vec::new();
        for entity in entities {
            if self.index.contains_key(&entity.id) {
                continue; // its cluster came with an earlier chunk
            }
            self.index.insert(entity.id.clone(), self.nodes.len());
            new.push(entity.id.clone());
            self.nodes.push(Known { entity, parent: None, live: false, facts: Vec::new() });
        }
        if new.is_empty() {
            return Ok(());
        }
        for id in &new {
            let at = self.index[id];
            self.nodes[at].parent =
                self.nodes[at].entity.merged_into.as_ref().and_then(|to| self.index.get(to).copied());
            if let Some(fp) = self.nodes[at].entity.fingerprint.clone().filter(|fp| !fp.is_empty()) {
                self.by_fingerprint.entry(fp).or_default().push(at);
            }
        }
        let live = sqlx::query_scalar!(
            "SELECT DISTINCT entity_id FROM graph.statement WHERE entity_id = ANY($1::varchar[]) \
             AND retracted_at IS NULL AND (ai_status IS NULL OR ai_status = 'accepted')",
            &new,
        )
        .fetch_all(&mut *conn)
        .await?;
        for id in live {
            let at = self.index[&id];
            self.nodes[at].live = true;
        }
        let props: Vec<String> = properties().map(str::to_owned).collect();
        let rows = sqlx::query!(
            r#"SELECT DISTINCT entity_id, prop, value_norm AS "value_norm!" FROM graph.statement
               WHERE entity_id = ANY($1::varchar[]) AND prop = ANY($2::varchar[]) AND value_norm IS NOT NULL
                 AND retracted_at IS NULL AND (ai_status IS NULL OR ai_status = 'accepted')"#,
            &new,
            &props,
        )
        .fetch_all(&mut *conn)
        .await?;
        for row in rows {
            let Some(prop) = properties().find(|prop| *prop == row.prop) else { continue };
            self.state(self.index[&row.entity_id], prop, row.value_norm);
        }
        self.add_register_numbers(conn, &new).await?;
        for pair in sqlx::query!(
            "SELECT entity_a, entity_b FROM graph.merge_suggestion \
             WHERE status = 'rejected' AND entity_a = ANY($1::varchar[]) \
             UNION SELECT entity_a, entity_b FROM graph.merge_suggestion \
             WHERE status = 'rejected' AND entity_b = ANY($1::varchar[])",
            &new,
        )
        .fetch_all(&mut *conn)
        .await?
        {
            // The other one matters once it is known too; it then finds this pair itself.
            let (Some(a), Some(b)) = (pair.entity_a, pair.entity_b) else { continue };
            if let (Some(&a), Some(&b)) = (self.index.get(&a), self.index.get(&b)) {
                self.apart.entry(a).or_default().push(b);
                self.apart.entry(b).or_default().push(a);
            }
        }
        for id in new {
            let (at, root) = (self.index[&id], self.root(self.index[&id]));
            let node = &self.nodes[at];
            let cluster = self.clusters.entry(root).or_default();
            cluster.members.push(at);
            cluster.live |= node.live;
            cluster.fingerprints.extend(node.entity.fingerprint.clone().filter(|fp| !fp.is_empty()));
            cluster.facts.extend(&node.facts);
        }
        Ok(())
    }

    /// Note that an entity holds a value.
    fn state(&mut self, at: Node, prop: &'static str, value: String) {
        let next = self.facts.len();
        let fact = *self.fact_index.entry((prop, value)).or_insert(next);
        if fact == next {
            self.facts.push((prop, Vec::new()));
        }
        self.facts[fact].1.push(at);
        self.nodes[at].facts.push(fact);
    }

    async fn add_register_numbers(&mut self, conn: &mut PgConnection, ids: &[String]) -> Result<()> {
        let rows = sqlx::query!(
            "SELECT entity_id, prop, value FROM graph.statement WHERE entity_id = ANY($1::varchar[]) \
             AND prop IN ('jurisdiction', 'registrationNumber') AND retracted_at IS NULL \
             AND (ai_status IS NULL OR ai_status = 'accepted') ORDER BY id",
            ids,
        )
        .fetch_all(&mut *conn)
        .await?;
        let mut stated: HashMap<String, Vec<(String, String)>> = HashMap::new();
        for row in rows {
            stated.entry(row.entity_id).or_default().push((row.prop, row.value));
        }
        for (id, values) in stated {
            let number = heimdall_ftm::register_number(&group_props(values)).filter(|number| {
                number.split_once(':').is_some_and(|(place, _)| heimdall_ftm::numbers_are_national(place))
            });
            if let Some(number) = number {
                self.state(self.index[&id], REGISTERED, number);
            }
        }
        Ok(())
    }

    /// Know the accounts that these links say share an avatar. Entities that aren't such links are
    /// passed over.
    pub async fn add_avatars(&mut self, conn: &mut PgConnection, links: &[String]) -> Result<()> {
        let mut pairs = Vec::new();
        for chunk in links.chunks(CHUNK) {
            let rows = sqlx::query!(
                "SELECT s.value AS subject, o.value AS object FROM graph.entity e \
                 JOIN graph.statement s ON s.entity_id = e.id AND s.prop = 'subject' AND s.retracted_at IS NULL \
                   AND (s.ai_status IS NULL OR s.ai_status = 'accepted') \
                 JOIN graph.statement o ON o.entity_id = e.id AND o.prop = 'object' AND o.retracted_at IS NULL \
                   AND (o.ai_status IS NULL OR o.ai_status = 'accepted') \
                 WHERE e.id = ANY($1::varchar[]) AND e.case_id = $2 AND e.schema = $3 ORDER BY s.id, o.id",
                chunk,
                self.case_id,
                SAME_AVATAR,
            )
            .fetch_all(&mut *conn)
            .await?;
            pairs.extend(rows.into_iter().map(|row| (row.subject, row.object)));
        }
        let accounts: Vec<String> = pairs.iter().flat_map(|(a, b)| [a.clone(), b.clone()]).collect();
        self.add(conn, &accounts).await?;
        self.avatars
            .extend(pairs.iter().filter_map(|(a, b)| Some((*self.index.get(a)?, *self.index.get(b)?))));
        Ok(())
    }

    /// Know every entity of the case that shares a fingerprint, name, phone, email or register number
    /// with these or with what is merged with them.
    async fn search(&mut self, conn: &mut PgConnection, from: &[Node]) -> Result<()> {
        let roots: BTreeSet<Node> = from.iter().map(|at| self.root(*at)).collect();
        let members = roots.iter().flat_map(|root| self.clusters[root].members.iter().copied());
        let new: Vec<Node> = members.filter(|at| !self.searched.contains(at)).collect();
        self.searched.extend(&new);
        let fingerprints: BTreeSet<String> =
            new.iter().filter_map(|at| self.nodes[*at].entity.fingerprint.clone()).collect();
        let facts: HashSet<Fact> = new.iter().flat_map(|at| self.nodes[*at].facts.iter().copied()).collect();
        let values: BTreeSet<String> = self
            .fact_index
            .iter()
            .filter(|((prop, _), fact)| ANCHORS.contains(prop) && facts.contains(fact))
            .map(|((_, value), _)| value.clone())
            .collect();
        let mut found: BTreeSet<String> = BTreeSet::new();
        for chunk in Vec::from_iter(fingerprints).chunks(CHUNK) {
            found.extend(
                sqlx::query_scalar!(
                    "SELECT id FROM graph.entity WHERE case_id = $1 AND fingerprint = ANY($2::varchar[])",
                    self.case_id,
                    chunk,
                )
                .fetch_all(&mut *conn)
                .await?,
            );
        }
        let anchors = ANCHORS.map(str::to_owned);
        for chunk in Vec::from_iter(values).chunks(CHUNK) {
            // The values are looked up first, on their own: left to choose, Postgres reads the whole
            // case while it has no statistics for it, which is always so inside a big load.
            let rows = sqlx::query_scalar!(
                r#"WITH same AS MATERIALIZED (
                       SELECT entity_id, case_id, prop FROM graph.statement
                       WHERE value_norm = ANY($3::text[]) AND retracted_at IS NULL
                         AND (ai_status IS NULL OR ai_status = 'accepted')
                   )
                   SELECT DISTINCT entity_id AS "entity_id!" FROM same
                   WHERE case_id = $1 AND prop = ANY($2::varchar[])"#,
                self.case_id,
                &anchors as &[String],
                chunk,
            )
            .fetch_all(&mut *conn)
            .await?;
            found.extend(rows);
        }
        let numbers: BTreeSet<String> = self
            .fact_index
            .iter()
            .filter(|((prop, _), fact)| *prop == REGISTERED && facts.contains(fact))
            .filter_map(|((_, key), _)| key.split_once(':'))
            .map(|(_, number)| number.to_owned())
            .collect();
        for chunk in Vec::from_iter(numbers).chunks(CHUNK) {
            // However it was written: `ix_graph_statement_register_number` holds this expression.
            let rows = sqlx::query_scalar!(
                "SELECT DISTINCT entity_id FROM graph.statement \
                 WHERE upper(regexp_replace(value, '[\\s./-]', '', 'g')) = ANY($2::text[]) \
                   AND prop = 'registrationNumber' AND case_id = $1 AND retracted_at IS NULL \
                   AND (ai_status IS NULL OR ai_status = 'accepted')",
                self.case_id,
                chunk,
            )
            .fetch_all(&mut *conn)
            .await?;
            found.extend(rows);
        }
        self.add(conn, &Vec::from_iter(found)).await
    }

    /// The entity now showing `id`, or `None` for one the matcher doesn't know.
    pub fn root_of(&self, id: &str) -> Option<&Entity> {
        self.index.get(id).map(|at| &self.nodes[self.root(*at)].entity)
    }

    fn root(&self, mut at: Node) -> Node {
        while let Some(parent) = self.nodes[at].parent {
            at = parent;
        }
        at
    }

    fn age(&self, at: Node) -> (time::OffsetDateTime, &str) {
        (self.nodes[at].entity.created_at, &self.nodes[at].entity.id)
    }

    fn kept_apart(&self, a: Node, b: Node) -> bool {
        // A cluster has few members and fewer of them are kept apart from anything.
        !self.apart.is_empty()
            && self.clusters[&a]
                .members
                .iter()
                .filter_map(|at| self.apart.get(at))
                .flatten()
                .any(|other| self.root(*other) == b)
    }

    /// Two different strong identifiers are two things, whatever else they share.
    fn differ(&self, a: Node, b: Node) -> bool {
        let (a, b) = (&self.clusters[&a].fingerprints, &self.clusters[&b].fingerprints);
        !a.is_empty() && !b.is_empty() && a.is_disjoint(b)
    }

    fn differ_by_lei(&self, a: Node, b: Node) -> bool {
        let leis = |root: Node| -> HashSet<Fact> {
            self.clusters[&root]
                .facts
                .iter()
                .copied()
                .filter(|fact| self.facts[*fact].0 == "leiCode")
                .collect()
        };
        let (a, b) = (leis(a), leis(b));
        !a.is_empty() && !b.is_empty() && a.is_disjoint(&b)
    }

    /// Other clusters that are the same thing as `root` by a strong identifier, oldest first.
    fn strong(&mut self, root: Node) -> Vec<(Node, &'static str)> {
        let mut found: HashMap<Node, &'static str> = HashMap::new();
        if self.alone.contains(&root) {
            return Vec::new();
        }
        for fp in &self.clusters[&root].fingerprints {
            for at in self.by_fingerprint.get(fp).into_iter().flatten() {
                let other = self.root(*at);
                if other != root {
                    found.entry(other).or_insert("same strong identifier");
                }
            }
        }
        let schema = self.nodes[root].entity.schema.as_str();
        let company = schema == "LegalEntity" || is_a(schema, "Organization");
        let by_value =
            [(REGISTERED, SAME_NUMBER, company), ("email", "same email", is_a(schema, "LegalEntity"))];
        for (by, reason, _) in by_value.into_iter().filter(|(_, _, applies)| *applies) {
            for fact in &self.clusters[&root].facts {
                let (prop, holders) = &self.facts[*fact];
                if *prop != by {
                    continue;
                }
                for at in holders {
                    let other = self.root(*at);
                    if other != root {
                        found.entry(other).or_insert(reason);
                    }
                }
            }
        }
        let mut found: Vec<(Node, &'static str)> = found.into_iter().collect();
        found.sort_by(|a, b| self.age(a.0).cmp(&self.age(b.0)));
        found
    }

    /// Whether `other` holds something the strong rules look at that `root` doesn't.
    fn leads_on(&self, root: Node, other: Node) -> bool {
        let (root, other) = (&self.clusters[&root], &self.clusters[&other]);
        !other.fingerprints.is_subset(&root.fingerprints)
            || other
                .facts
                .iter()
                .any(|fact| STRONG.contains(&self.facts[*fact].0) && !root.facts.contains(fact))
    }

    fn may_merge(&self, root: Node, other: Node, reason: &str) -> Option<String> {
        let schema = compatible(&self.nodes[root].entity.schema, &self.nodes[other].entity.schema)?;
        // Only AI proposals so far (AI-001), a mailbox two things share, or two companies filed under one
        // number.
        let refused = !self.clusters[&other].live
            || (reason == "same email" && self.differ(root, other))
            || (reason == SAME_NUMBER && self.differ_by_lei(root, other))
            || self.kept_apart(root, other);
        (!refused).then_some(schema)
    }

    fn join(&mut self, kept: Node, merged: Node, reason: &'static str, schema: String) -> Merge {
        let gone = self.clusters.remove(&merged).unwrap_or_default();
        let out = Merge {
            kept: self.nodes[kept].entity.id.clone(),
            merged: self.nodes[merged].entity.id.clone(),
            reason,
            schema: schema.clone(),
            moved: gone.members.iter().map(|at| self.nodes[*at].entity.id.clone()).collect(),
        };
        self.alone.remove(&kept);
        self.nodes[merged].parent = Some(kept);
        self.nodes[kept].entity.schema = schema;
        let cluster = self.clusters.entry(kept).or_default();
        cluster.members.extend(gone.members);
        cluster.fingerprints.extend(gone.fingerprints);
        cluster.facts.extend(gone.facts);
        cluster.live |= gone.live;
        out
    }

    /// Merge each of `ids` with everything that is the same thing by a strong identifier, the older
    /// entity kept, in the order given. The entities must be known.
    pub async fn merge(&mut self, conn: &mut PgConnection, ids: &[String]) -> Result<Vec<Merge>> {
        let given: Vec<Node> = ids.iter().filter_map(|id| self.index.get(id).copied()).collect();
        let mut out = Vec::new();
        loop {
            self.search(conn, &given).await?;
            self.alone.clear();
            let before = out.len();
            for at in &given {
                loop {
                    let mut root = self.root(*at);
                    let mut merged = false;
                    for (other, reason) in self.strong(root) {
                        // An earlier merge of this round may have changed either side.
                        let other = self.root(other);
                        if other == root {
                            continue;
                        }
                        let Some(schema) = self.may_merge(root, other, reason) else { continue };
                        let more = schema != self.nodes[root].entity.schema || self.leads_on(root, other);
                        let (kept, gone) =
                            if self.age(root) <= self.age(other) { (root, other) } else { (other, root) };
                        out.push(self.join(kept, gone, reason, schema));
                        root = kept;
                        merged = true;
                        // It may match others now, older ones first. For many entities at once the case
                        // is searched between rounds instead: a query for each merge takes too long.
                        if more {
                            if let [_] = given[..] {
                                self.search(conn, &given).await?;
                            }
                            break;
                        }
                    }
                    if !merged {
                        self.alone.insert(root);
                        break;
                    }
                }
            }
            // What was merged in may share values with entities nobody looked for yet.
            if out.len() == before {
                return Ok(out);
            }
        }
    }

    /// The weak rule two clusters meet, if one does and nothing speaks against the pair.
    fn weak(&self, a: Node, b: Node) -> Option<(f32, &'static str)> {
        let (small, big) = {
            let (a, b) = (&self.clusters[&a].facts, &self.clusters[&b].facts);
            if a.len() <= b.len() { (a, b) } else { (b, a) }
        };
        let shared: BTreeSet<&str> =
            small.iter().filter(|f| big.contains(f)).map(|f| group_of(self.facts[*f].0)).collect();
        let (_, score, reason) =
            RULES.iter().find(|(needs, _, _)| needs.iter().all(|group| shared.contains(group)))?;
        let refused = compatible(&self.nodes[a].entity.schema, &self.nodes[b].entity.schema).is_none()
            || self.differ(a, b)
            || self.kept_apart(a, b);
        (!refused).then_some((*score, reason))
    }

    /// The rule of an avatar link between two clusters, if they may be one thing.
    fn same_avatar(&self, a: Node, b: Node) -> Option<(f32, &'static str)> {
        let refused = compatible(&self.nodes[a].entity.schema, &self.nodes[b].entity.schema).is_none()
            || !self.clusters[&a].live
            || !self.clusters[&b].live
            || self.kept_apart(a, b);
        (!refused).then_some(SAME_AVATAR_RULE)
    }

    /// Whether a known avatar link joins two clusters.
    fn linked(&self, a: Node, b: Node) -> bool {
        self.avatars.iter().any(|(x, y)| {
            let (x, y) = (self.root(*x), self.root(*y));
            (x, y) == (a, b) || (y, x) == (a, b)
        })
    }

    fn suggestion(&self, a: Node, b: Node, (score, reason): (f32, &'static str)) -> Suggestion {
        let (a, b) = (&self.nodes[a].entity.id, &self.nodes[b].entity.id);
        let (a, b) = if a < b { (a, b) } else { (b, a) };
        Suggestion { a: a.clone(), b: b.clone(), reason, score }
    }

    /// The weak matches of `ids`, which [`Matcher::merge`] was called with, and those of the avatar links
    /// known. With `shared_by`, a value
    /// more entities than that hold says nothing.
    pub fn suggest(&self, ids: &[String], shared_by: Option<usize>) -> Vec<Suggestion> {
        let mut out = Vec::new();
        let mut done: HashSet<(Node, Node)> = HashSet::new();
        let mut suggested: HashSet<(Node, Node)> = HashSet::new();
        let mut roots: HashSet<Node> = HashSet::new();
        for id in ids {
            let Some(&at) = self.index.get(id) else { continue };
            let root = self.root(at);
            if !roots.insert(root) {
                continue;
            }
            let mut others: BTreeSet<Node> = BTreeSet::new();
            for fact in &self.clusters[&root].facts {
                let (prop, holders) = &self.facts[*fact];
                if ANCHORS.contains(prop) && shared_by.is_none_or(|most| holders.len() <= most) {
                    others.extend(holders.iter().map(|at| self.root(*at)).filter(|other| *other != root));
                }
            }
            for other in others {
                if !done.insert((root.min(other), root.max(other))) {
                    continue;
                }
                if let Some(rule) = self.weak(root, other) {
                    suggested.insert((root.min(other), root.max(other)));
                    out.push(self.suggestion(root, other, rule));
                }
            }
        }
        // No other rule scores lower, so a pair that has one keeps it.
        for (a, b) in &self.avatars {
            let (a, b) = (self.root(*a), self.root(*b));
            if a != b
                && suggested.insert((a.min(b), a.max(b)))
                && let Some(rule) = self.same_avatar(a, b)
            {
                out.push(self.suggestion(a, b, rule));
            }
        }
        out
    }

    /// The clusters known, by root.
    pub fn clusters(&self) -> impl Iterator<Item = ClusterView<'_>> {
        let id = |at: &Node| self.nodes[*at].entity.id.as_str();
        self.clusters.iter().map(move |(root, cluster)| ClusterView {
            root: id(root),
            members: cluster.members.iter().map(id).collect(),
            live: cluster.members.iter().filter(|at| self.nodes[**at].live).map(id).collect(),
        })
    }

    /// Which live members of one cluster belong together by what each states itself, or because the
    /// operator `decided` so: the same number for those that do.
    pub fn groups(&self, decided: &[(&str, &str)]) -> HashMap<String, usize> {
        let mut leader: Vec<Node> = (0..self.nodes.len()).collect();
        fn find(leader: &mut [Node], mut at: Node) -> Node {
            while leader[at] != at {
                leader[at] = leader[leader[at]];
                at = leader[at];
            }
            at
        }
        let mut join = |a: Node, b: Node| {
            let (a, b) = (find(&mut leader, a), find(&mut leader, b));
            leader[a] = b;
        };
        for (a, b) in decided {
            if let (Some(&a), Some(&b)) = (self.index.get(*a), self.index.get(*b)) {
                join(a, b);
            }
        }
        for holders in self.by_fingerprint.values() {
            for pair in self.by_cluster(holders) {
                pair.windows(2).for_each(|two| join(two[0], two[1]));
            }
        }
        for (prop, holders) in self.facts.iter().filter(|(prop, _)| ["email", REGISTERED].contains(prop)) {
            // An address doesn't join two that are different by a strong identifier, and a register number
            // not two with an LEI each, but both may belong with one that has none.
            let plain = |node: &Known| match *prop {
                "email" => node.entity.fingerprint.is_none(),
                _ => !node.facts.iter().any(|fact| self.facts[*fact].0 == "leiCode"),
            };
            let of_people: Vec<Node> = holders
                .iter()
                .copied()
                .filter(|at| is_a(&self.nodes[*at].entity.base_schema, "LegalEntity"))
                .collect();
            for same in self.by_cluster(&of_people) {
                let Some(plain) = same.iter().find(|at| plain(&self.nodes[**at])) else { continue };
                same.iter().for_each(|at| join(*plain, *at));
            }
        }
        let live = (0..self.nodes.len()).filter(|at| self.nodes[*at].live);
        live.map(|at| (self.nodes[at].entity.id.clone(), find(&mut leader, at))).collect()
    }

    /// Nodes by the cluster they are in.
    fn by_cluster(&self, nodes: &[Node]) -> Vec<Vec<Node>> {
        let mut out: HashMap<Node, Vec<Node>> = HashMap::new();
        for at in nodes {
            out.entry(self.root(*at)).or_default().push(*at);
        }
        out.into_values().filter(|nodes| nodes.len() > 1).collect()
    }

    /// What the rules say of a pair now, both known: `Err` when the two are one entity.
    pub fn weigh(&self, a: &str, b: &str) -> std::result::Result<Option<(f32, &'static str)>, SameEntity> {
        let (Some(&a), Some(&b)) = (self.index.get(a), self.index.get(b)) else { return Ok(None) };
        let (a, b) = (self.root(a), self.root(b));
        if a == b {
            return Err(SameEntity);
        }
        Ok(self.weak(a, b).or_else(|| if self.linked(a, b) { self.same_avatar(a, b) } else { None }))
    }
}

pub(crate) struct SameEntity;

/// A merged cluster, by ids.
pub(crate) struct ClusterView<'a> {
    pub root: &'a str,
    pub members: Vec<&'a str>,
    /// The members about which something is stated.
    pub live: Vec<&'a str>,
}
