//! How two sets are connected (GRAPH-012): the shortest chains of links between something in one
//! and something else in the other.
//!
//! The search reads the graph outwards from both ends, a step at a time and from the smaller side,
//! until the steps taken add up to the length it looks for. Every chain of that length then lies in
//! what was read, and is put together here. A chain touches the two sets only with its ends, goes
//! through no entity twice, and through things, never through a relationship's own entity: that one
//! is the link.
//!
//! Four things link two entities: a relationship, a property that names an entity, the same value
//! in both, and being the same thing in another case. [`crate::links`] says what each link is.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};

use heimdall_graph::crosscase::cross_case_matches;
use heimdall_graph::edges::edge_schemata;
use heimdall_graph::service::roots_of;
use heimdall_http::FieldError;
use heimdall_http::problem::LocPart;
use sqlx::{PgConnection, Row};

use crate::check::{Picks, Way, check_chains};
use crate::error::{ExploreError, Result};
use crate::links::{Link, describe};
use crate::query::{Chains, Set};
use crate::run::{Asked, fetch, members};
use crate::sql::{self, LIVE, Scope};

/// Entities each end can have.
pub const MAX_ENDS: usize = 10_000;
/// Entities that can be ruled out as part of a chain.
const MAX_AVOIDED: usize = 200_000;
/// Entities a search reads its way through before it stops.
const MAX_REACHED: usize = 200_000;
/// Links it reads.
const MAX_READ: usize = 2_000_000;
/// Chains put together, of which the best are listed, and the steps that may take.
const MAX_FOUND: usize = 5_000;
const MAX_STEPS: usize = 5_000_000;
/// Hubs and shared members named in an answer.
pub const MAX_NAMED: usize = 20;
/// After this, no further step is taken.
const TIME: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    /// The shortest first; of one length, those through the least connected things first.
    pub chains: Vec<Chain>,
    /// Chains found, listed or not.
    pub total: usize,
    /// There are more than `total`.
    pub more: bool,
    /// Entities in each set.
    pub from: usize,
    pub to: usize,
    /// Those in both sets, when there are two.
    pub both: usize,
    pub in_both: Vec<Thing>,
    /// Every chain of up to this many links was looked at.
    pub searched: usize,
    /// Why it wasn't more, when the search was cut short.
    pub stopped: Option<Stopped>,
    /// What chains went round, the most connected first, and how many of them there were.
    pub hubs: Vec<Hub>,
    pub hubs_total: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Chain {
    /// From one end to the other.
    pub things: Vec<Thing>,
    /// What links each to the next; one shorter than `things`.
    pub links: Vec<Vec<Link>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thing {
    pub id: String,
    pub case_id: String,
    pub case_title: String,
    pub schema: String,
    pub caption: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stopped {
    /// Too much lies between the two.
    Size,
    Time,
}

/// Something that connects too much to say anything.
#[derive(Debug, Clone, PartialEq)]
pub enum Hub {
    /// A thing, with how many links it has.
    Thing(Thing, i64),
    /// A value of a case, with how many entities hold it.
    Value { case_id: String, kind: String, value: String, n: i64 },
}

impl Hub {
    fn n(&self) -> i64 {
        match self {
            Self::Thing(_, n) | Self::Value { n, .. } => *n,
        }
    }
}

/// Finds the chains `query` asks for. `loc` is where the request has it; `scope` holds the only
/// cases it may read, `None` for all.
pub async fn chains(conn: &mut PgConnection, query: &Chains, loc: &[LocPart], scope: Scope) -> Result<Found> {
    let started = Instant::now();
    let way = check_chains(query, &loc.to_vec()).map_err(ExploreError::Invalid)?;
    let mut web = Web { scope: scope.clone(), started: Some(started), ..Web::default() };
    let from = ends(conn, &query.from, loc, "from", &scope, &mut web).await?;
    let to = match &query.to {
        Some(to) => ends(conn, to, loc, "to", &scope, &mut web).await?,
        None => from.clone(),
    };
    let of = |ends: &[u32]| ends.iter().copied().collect::<HashSet<u32>>();
    let (in_from, in_to) = (of(&from), of(&to));
    let both: Vec<u32> = match &query.to {
        Some(_) => from.iter().copied().filter(|id| in_to.contains(id)).collect(),
        None => Vec::new(),
    };
    if let Some(avoid) = &query.avoid {
        let loc = [loc, &["avoid".into()]].concat();
        let asked = Asked::new(conn, avoid, &loc, scope.clone()).await?;
        let (found, total) = members(conn, &asked, MAX_AVOIDED).await?;
        few(found.len(), total, MAX_AVOIDED, &loc)?;
        web.avoid = found.into_iter().map(|member| member.id).collect();
    }
    web.through = roots_of(conn, query.through.iter().cloned()).await?.into_values().collect();

    let (mut found, mut more) = (Vec::new(), false);
    let mut searched = 0;
    let mut stopped = None;
    if from.is_empty() || to.is_empty() {
        searched = way.max_links;
    } else {
        for end in from.iter().chain(&to) {
            web.state[*end as usize] = State::End;
        }
        let mut sides = [Side::new(from.clone()), Side::new(to.clone())];
        let mut most = way.max_links;
        let mut length = 1;
        while length <= most {
            // Everything of this length has been read once the steps from both ends add up to it.
            while stopped.is_none() && sides[0].depth + sides[1].depth < length {
                let side = usize::from(sides[1].front.len() < sides[0].front.len());
                stopped = web.step(conn, &way, &mut sides[side]).await?;
            }
            if stopped.is_some() {
                break;
            }
            let ends = Ends { from: &from, to: &to, in_from: &in_from, in_to: &in_to };
            let (paths, cut, late) = web.of_length(conn, &way, &ends, length).await?;
            stopped = late;
            if stopped.is_some() {
                break;
            }
            if !paths.is_empty() && found.is_empty() {
                most = most.min(length + way.longer);
            }
            more |= cut;
            web.rank(paths, &mut found);
            searched = length;
            length += 1;
        }
        if stopped.is_none() {
            // Longer ones than the shortest weren't asked for; there is nothing left to look for.
            searched = if found.is_empty() { way.max_links } else { most };
        }
    }

    let total = found.len();
    found.truncate(way.limit);
    let hubs = web.hubs(conn, &way).await?;
    let mut named: BTreeSet<&str> = BTreeSet::new();
    named.extend(found.iter().flatten().chain(both.iter().take(MAX_NAMED)).map(|n| web.id(*n)));
    named.extend(hubs.0.iter().map(|(id, _)| id.as_str()));
    let things = things(conn, named.into_iter().map(str::to_owned).collect()).await?;
    let mut pairs: BTreeSet<(&str, &str)> = BTreeSet::new();
    pairs.extend(found.iter().flat_map(|chain| chain.windows(2).map(|two| (web.id(two[0]), web.id(two[1])))));
    let links = describe(conn, &pairs, &way, &web).await?;

    let chains = found.iter().map(|path| Chain {
        things: path.iter().filter_map(|n| things.get(web.id(*n)).cloned()).collect(),
        links: path
            .windows(2)
            .map(|two| links.get(&(web.id(two[0]), web.id(two[1]))).cloned().unwrap_or_default())
            .collect(),
    });
    let mut listed: Vec<Hub> = hubs.1;
    listed.extend(hubs.0.iter().filter_map(|(id, n)| Some(Hub::Thing(things.get(id)?.clone(), *n))));
    listed.sort_by_key(|hub| std::cmp::Reverse(hub.n()));
    listed.truncate(MAX_NAMED);
    Ok(Found {
        chains: chains.collect(),
        total,
        more,
        from: from.len(),
        to: to.len(),
        both: both.len(),
        in_both: both.iter().take(MAX_NAMED).filter_map(|n| things.get(web.id(*n)).cloned()).collect(),
        searched,
        stopped,
        hubs: listed,
        hubs_total: hubs.2,
    })
}

fn few(found: usize, total: i64, most: usize, loc: &[LocPart]) -> Result<()> {
    if found < usize::try_from(total).unwrap_or(usize::MAX) {
        let msg = format!("at most {most} entities, and this has {total}; narrow it");
        return Err(ExploreError::Invalid(vec![FieldError { loc: loc.to_vec(), msg }]));
    }
    Ok(())
}

/// The things of a set, by number. Its relationships are links and no ends.
async fn ends(
    conn: &mut PgConnection,
    set: &Set,
    loc: &[LocPart],
    part: &str,
    scope: &Scope,
    web: &mut Web,
) -> Result<Vec<u32>> {
    let loc = [loc, &[part.into()]].concat();
    let asked = Asked::new(conn, set, &loc, scope.clone()).await?;
    let (found, total) = members(conn, &asked, MAX_ENDS).await?;
    few(found.len(), total, MAX_ENDS, &loc)?;
    let links = edge_schemata();
    let things = found.into_iter().filter(|member| !links.contains(&member.schema));
    Ok(things.map(|member| web.number(&member.id, &member.case_id)).collect())
}

/// Entities by id, as an answer shows them.
async fn things(conn: &mut PgConnection, ids: Vec<String>) -> Result<BTreeMap<String, Thing>> {
    let rows = sqlx::query_as!(
        Thing,
        r#"SELECT e.id, e.case_id, c.title AS case_title, e.schema, e.caption
           FROM graph.entity e JOIN core."case" c ON c.id = e.case_id WHERE e.id = ANY($1::varchar[])"#,
        &ids,
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows.into_iter().map(|thing| (thing.id.clone(), thing)).collect())
}

/// Which of `ids`, roots of any case, are the same thing as an entity of another case: pairs of
/// one of them and the other, with why.
async fn elsewhere(
    conn: &mut PgConnection,
    cases: BTreeSet<&str>,
    scope: &Scope,
    out: &mut HashMap<String, Vec<Same>>,
) -> Result<()> {
    let within = |case: &str| scope.as_ref().is_none_or(|cases| cases.iter().any(|id| id == case));
    for case in cases {
        for found in cross_case_matches(conn, case, None, usize::MAX).await?.items {
            if within(&found.other.case_id) {
                out.entry(found.entity.id).or_default().push(Same {
                    id: found.other.id,
                    case_id: found.other.case_id,
                    why: found.reason,
                });
            }
        }
    }
    Ok(())
}

/// The same thing in another case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Same {
    pub id: String,
    pub case_id: String,
    pub why: &'static str,
}

/// How far the search has come from one end.
struct Side {
    seen: HashSet<u32>,
    /// What is `depth` links from the end, and not read yet.
    front: Vec<u32>,
    depth: usize,
}

impl Side {
    fn new(ends: Vec<u32>) -> Self {
        Self { seen: ends.iter().copied().collect(), front: ends, depth: 0 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Not looked at.
    New,
    /// A chain can go through it.
    Way,
    /// A chain can't: a hub, a relationship, something to avoid, or not in the graph (AI-001).
    Out,
    /// It is in one of the two sets.
    End,
}

struct Ends<'a> {
    from: &'a [u32],
    to: &'a [u32],
    in_from: &'a HashSet<u32>,
    in_to: &'a HashSet<u32>,
}

/// Nothing is this near.
const FAR: (u8, u32) = (u8::MAX, u32::MAX);

/// A value of a case: its case, its kind and its pivot form.
pub(crate) type Held = (String, String, String);

/// What has been read of the graph, with its entities as numbers.
#[derive(Default)]
pub(crate) struct Web {
    scope: Scope,
    started: Option<Instant>,
    ids: Vec<String>,
    numbers: HashMap<String, u32>,
    cases: Vec<String>,
    state: Vec<State>,
    /// How many links it has, for one a chain can go through.
    links: Vec<u32>,
    /// What each is linked to, both ways; the same one can be there more than once.
    near: Vec<Vec<u32>>,
    /// Its own links have been read.
    read: Vec<bool>,
    links_read: usize,
    avoid: HashSet<String>,
    through: HashSet<String>,
    hubs: Vec<u32>,
    /// Values that too many entities share.
    pub(crate) common: HashSet<Held>,
    /// The same things in other cases, for the cases asked about.
    pub(crate) same: HashMap<String, Vec<Same>>,
    matched: BTreeSet<String>,
}

impl Web {
    fn id(&self, n: u32) -> &str {
        &self.ids[n as usize]
    }

    fn number(&mut self, id: &str, case_id: &str) -> u32 {
        if let Some(n) = self.numbers.get(id) {
            return *n;
        }
        // MAX_REACHED is checked after each step, and a step reads at most MAX_READ links.
        let n = u32::try_from(self.ids.len()).unwrap_or(u32::MAX);
        self.numbers.insert(id.to_owned(), n);
        self.ids.push(id.to_owned());
        self.cases.push(case_id.to_owned());
        self.state.push(State::New);
        self.links.push(0);
        self.near.push(Vec::new());
        self.read.push(false);
        n
    }

    fn join(&mut self, a: u32, b: u32) {
        if a != b {
            self.near[a as usize].push(b);
            self.near[b as usize].push(a);
        }
    }

    fn late(&self) -> bool {
        self.started.is_some_and(|started| started.elapsed() > TIME)
    }

    /// The cases these are in: the only ones their links can be read from.
    fn cases_of(&self, nodes: &[u32]) -> Vec<String> {
        nodes.iter().map(|n| &self.cases[*n as usize]).collect::<BTreeSet<_>>().into_iter().cloned().collect()
    }

    /// Goes one link further from one end.
    async fn step(&mut self, conn: &mut PgConnection, way: &Way, side: &mut Side) -> Result<Option<Stopped>> {
        side.depth += 1;
        let front = std::mem::take(&mut side.front);
        self.look_at(conn, way, &front).await?;
        let open: Vec<u32> = front.into_iter().filter(|n| self.passes(*n)).collect();
        if !self.read_links(conn, way, &open).await? {
            return Ok(Some(Stopped::Size));
        }
        for n in &open {
            for next in &self.near[*n as usize] {
                if self.state[*next as usize] != State::End && side.seen.insert(*next) {
                    side.front.push(*next);
                }
            }
        }
        Ok(if self.ids.len() > MAX_REACHED {
            Some(Stopped::Size)
        } else {
            self.late().then_some(Stopped::Time)
        })
    }

    fn passes(&self, n: u32) -> bool {
        matches!(self.state[n as usize], State::Way | State::End)
    }

    /// Finds out which of `nodes` a chain can go through.
    async fn look_at(&mut self, conn: &mut PgConnection, way: &Way, nodes: &[u32]) -> Result<()> {
        let mut new: Vec<u32> = Vec::new();
        for n in nodes {
            let state = &mut self.state[*n as usize];
            if *state == State::New {
                // Out, unless the graph says otherwise below.
                *state = State::Out;
                if !self.avoid.contains(&self.ids[*n as usize]) {
                    new.push(*n);
                }
            }
        }
        if new.is_empty() {
            return Ok(());
        }
        let ids = new.iter().map(|n| self.id(*n).to_owned()).collect();
        let mut sql = sql::picked(&Picks::Ids(ids), &Some(self.cases_of(&new)));
        let most = i64::try_from(way.hub).unwrap_or(i64::MAX).saturating_add(1);
        sql.push(" SELECT p.id, (SELECT count(*) FROM (");
        for (n, (near, far)) in
            [("source_id", "target_id"), ("target_id", "source_id")].into_iter().enumerate()
        {
            sql.push(if n > 0 { " UNION ALL " } else { "" });
            sql.push(format_args!(
                "SELECT 1 FROM graph.edge ed WHERE ed.case_id = p.case_id AND ed.{near} = p.id AND ed.{far} <> p.id"
            ));
            sql::named(&mut sql, &way.by);
        }
        sql.push(" LIMIT ").push_bind(most).push(") x) AS links FROM picked p WHERE NOT p.schema = ANY(");
        sql.push_bind(edge_schemata()).push("::varchar[]) ORDER BY p.id");
        for row in fetch(conn, sql).await? {
            let Some(n) = self.numbers.get(row.try_get::<&str, _>("id")?).copied() else { continue };
            let links: i64 = row.try_get("links")?;
            self.links[n as usize] = u32::try_from(links).unwrap_or(u32::MAX);
            if links < most || self.through.contains(self.id(n)) {
                self.state[n as usize] = State::Way;
            } else {
                self.hubs.push(n);
            }
        }
        Ok(())
    }

    /// Reads what `nodes` are linked to; false when that is too much.
    async fn read_links(&mut self, conn: &mut PgConnection, way: &Way, nodes: &[u32]) -> Result<bool> {
        let nodes: Vec<u32> = nodes.iter().copied().filter(|n| !self.read[*n as usize]).collect();
        if nodes.is_empty() {
            return Ok(true);
        }
        let ids: Vec<String> = nodes.iter().map(|n| self.id(*n).to_owned()).collect();
        let cases: Vec<String> = nodes.iter().map(|n| self.cases[*n as usize].clone()).collect();
        let left = |web: &Self| i64::try_from(MAX_READ.saturating_sub(web.links_read)).unwrap_or(0) + 1;

        let mut sql = sql::Sql::new("WITH f AS (SELECT * FROM unnest(");
        sql.push_bind(ids.clone()).push("::varchar[], ").push_bind(cases.clone());
        sql.push("::varchar[]) f(id, case_id)) SELECT DISTINCT near, far FROM (");
        for (n, (near, far)) in
            [("source_id", "target_id"), ("target_id", "source_id")].into_iter().enumerate()
        {
            sql.push(if n > 0 { " UNION ALL " } else { "" });
            sql.push(format_args!(
                "SELECT ed.{near} AS near, ed.{far} AS far FROM f JOIN graph.edge ed \
                 ON ed.case_id = f.case_id AND ed.{near} = f.id WHERE ed.source_id <> ed.target_id"
            ));
            sql::named(&mut sql, &way.by);
        }
        sql.push(") x ORDER BY near, far LIMIT ").push_bind(left(self));
        for row in fetch(conn, sql).await? {
            let near = self.numbers[row.try_get::<&str, _>("near")?];
            let case_id = self.cases[near as usize].clone();
            let far = self.number(row.try_get("far")?, &case_id);
            self.join(near, far);
            self.links_read += 1;
        }
        if self.links_read > MAX_READ {
            return Ok(false);
        }

        if !way.shared.is_empty() && !self.read_values(conn, way, &ids, &cases, left(self)).await? {
            return Ok(false);
        }
        if way.across {
            let new: BTreeSet<&str> =
                cases.iter().map(String::as_str).filter(|case| !self.matched.contains(*case)).collect();
            let done: Vec<String> = new.iter().map(|case| (*case).to_owned()).collect();
            elsewhere(conn, new, &self.scope, &mut self.same).await?;
            self.matched.extend(done);
            for n in &nodes {
                for same in self.same.get(self.id(*n)).cloned().unwrap_or_default() {
                    let other = self.number(&same.id, &same.case_id);
                    self.join(*n, other);
                    self.links_read += 1;
                }
            }
        }
        for n in nodes {
            self.read[n as usize] = true;
        }
        Ok(self.links_read <= MAX_READ)
    }

    /// Reads which entities hold a value that one of `ids` holds.
    async fn read_values(
        &mut self,
        conn: &mut PgConnection,
        way: &Way,
        ids: &[String],
        cases: &[String],
        left: i64,
    ) -> Result<bool> {
        let within: BTreeSet<&String> = cases.iter().collect();
        let within = Some(within.into_iter().cloned().collect());
        let mut sql = sql::picked(&Picks::Ids(Vec::new()), &within);
        // The members of each cluster hold its values.
        sql.push(", f AS (SELECT * FROM unnest(").push_bind(ids.to_vec()).push("::varchar[], ");
        sql.push_bind(cases.to_vec());
        sql.push(format_args!(
            "::varchar[]) f(id, case_id)), \
             own(root, member, case_id) AS (SELECT f.id, f.id, f.case_id FROM f \
             UNION ALL SELECT f.id, m.member, f.case_id FROM f JOIN merged m ON m.root = f.id), \
             held AS MATERIALIZED (SELECT DISTINCT own.root, own.case_id, st.prop_type, st.value_norm FROM own \
             JOIN graph.statement st ON st.entity_id = own.member WHERE {LIVE} AND st.value_norm <> '' \
             AND st.prop = ANY("
        ));
        sql.push_bind(way.shared.clone());
        sql.push(format_args!(
            "::varchar[])), \
             vals AS MATERIALIZED (SELECT DISTINCT case_id, prop_type, value_norm FROM held), \
             holds AS MATERIALIZED (SELECT v.*, x.id FROM vals v CROSS JOIN LATERAL (\
             SELECT DISTINCT {} AS id FROM {} WHERE st.value_norm = v.value_norm AND st.case_id = v.case_id \
             AND st.prop_type = v.prop_type AND {LIVE} AND st.prop = ANY(",
            sql::ROOT,
            sql::STATEMENTS
        ));
        sql.push_bind(way.shared.clone()).push("::varchar[]) LIMIT ");
        sql.push_bind(i64::try_from(way.hub).unwrap_or(i64::MAX).saturating_add(1));
        sql.push(
            ") x), \
             many AS (SELECT case_id, prop_type, value_norm FROM holds GROUP BY 1, 2, 3 HAVING count(*) > ",
        );
        sql.push_bind(i64::try_from(way.hub).unwrap_or(i64::MAX));
        sql.push(
            ") (SELECT case_id, prop_type, value_norm, NULL AS root, NULL AS id FROM many) \
             UNION ALL (SELECT DISTINCT NULL, NULL, NULL, held.root, holds.id FROM held \
             JOIN holds USING (case_id, prop_type, value_norm) \
             WHERE holds.id <> held.root AND NOT EXISTS (SELECT 1 FROM many WHERE many.case_id = held.case_id \
             AND many.prop_type = held.prop_type AND many.value_norm = held.value_norm) \
             ORDER BY held.root, holds.id LIMIT ",
        );
        sql.push_bind(left).push(")");
        for row in fetch(conn, sql).await? {
            let Some(root) = row.try_get::<Option<&str>, _>("root")? else {
                self.common.insert((
                    row.try_get("case_id")?,
                    row.try_get("prop_type")?,
                    row.try_get("value_norm")?,
                ));
                continue;
            };
            let root = self.numbers[root];
            let case_id = self.cases[root as usize].clone();
            let other = self.number(row.try_get("id")?, &case_id);
            self.join(root, other);
            self.links_read += 1;
        }
        Ok(self.links_read <= MAX_READ)
    }

    /// How near each entity is to `ends`, and to a second one of them, with which: a chain that
    /// starts at the nearest has to end at the other.
    fn nearest(&self, ends: &[u32], length: usize) -> Vec<[(u8, u32); 2]> {
        let mut out = vec![[FAR; 2]; self.ids.len()];
        let mut front: Vec<(u32, u32)> = Vec::new();
        for end in ends {
            out[*end as usize][0] = (0, *end);
            front.push((*end, *end));
        }
        for far in 1..=length {
            let far = u8::try_from(far).unwrap_or(u8::MAX);
            let mut next = Vec::new();
            for (n, end) in front {
                for m in &self.near[n as usize] {
                    let two = &mut out[*m as usize];
                    if two[0].1 == end || two[1] != FAR {
                        continue;
                    }
                    two[usize::from(two[0] != FAR)] = (far, end);
                    // Chains only end in the two sets.
                    if matches!(self.state[*m as usize], State::New | State::Way) {
                        next.push((*m, end));
                    }
                }
            }
            front = next;
        }
        out
    }

    /// The chains of exactly `length` links, whether there are more, and whether it got late.
    async fn of_length(
        &mut self,
        conn: &mut PgConnection,
        way: &Way,
        ends: &Ends<'_>,
        length: usize,
    ) -> Result<(Vec<Vec<u32>>, bool, Option<Stopped>)> {
        let mut to = self.nearest(ends.to, length);
        let reaches = |to: &[[(u8, u32); 2]]| {
            ends.from.iter().any(|end| usize::from(distance(&to[*end as usize], *end)) <= length)
        };
        if !reaches(&to) {
            return Ok((Vec::new(), false, None));
        }
        // What lies between was read as linked to one end; whether a chain can go through it is
        // only known of what was read further from.
        let from = self.nearest(ends.from, length);
        let between = |n: &u32| {
            let n = *n as usize;
            self.state[n] == State::New && usize::from(from[n][0].0) + usize::from(to[n][0].0) <= length
        };
        let new: Vec<u32> = (0..u32::try_from(self.ids.len()).unwrap_or(u32::MAX)).filter(between).collect();
        if !new.is_empty() {
            self.look_at(conn, way, &new).await?;
            to = self.nearest(ends.to, length);
        }
        if self.late() {
            return Ok((Vec::new(), false, Some(Stopped::Time)));
        }
        if !reaches(&to) {
            return Ok((Vec::new(), false, None));
        }
        for near in &mut self.near {
            near.sort_unstable();
            near.dedup();
        }
        let mut walk = Walk { web: self, ends, to, length, found: Vec::new(), steps: 0, cut: false };
        for start in ends.from {
            if usize::from(distance(&walk.to[*start as usize], *start)) <= length {
                walk.on(&mut vec![*start]);
            }
        }
        Ok((walk.found, walk.cut, None))
    }

    /// Adds chains of one length after the shorter ones, those through the least connected first.
    fn rank(&self, mut paths: Vec<Vec<u32>>, found: &mut Vec<Vec<u32>>) {
        paths.sort_by_cached_key(|path| {
            let links: u64 = path[1..path.len() - 1].iter().map(|n| u64::from(self.links[*n as usize])).sum();
            (links, path.iter().map(|n| self.id(*n).to_owned()).collect::<Vec<_>>())
        });
        found.extend(paths);
    }

    /// The hubs to name: things by id, and values, with how much each connects; and how many there
    /// were.
    async fn hubs(
        &self,
        conn: &mut PgConnection,
        way: &Way,
    ) -> Result<(Vec<(String, i64)>, Vec<Hub>, usize)> {
        let total = self.hubs.len() + self.common.len();
        let limit = i64::try_from(MAX_NAMED).unwrap_or(i64::MAX);
        let mut things = Vec::new();
        if !self.hubs.is_empty() {
            let ids: Vec<String> = self.hubs.iter().map(|n| self.id(*n).to_owned()).collect();
            let mut sql = sql::Sql::new("SELECT id, count(*) AS n FROM (");
            for (n, (near, far)) in
                [("source_id", "target_id"), ("target_id", "source_id")].into_iter().enumerate()
            {
                sql.push(if n > 0 { " UNION ALL " } else { "" });
                sql.push(format_args!(
                    "SELECT ed.{near} AS id FROM graph.edge ed WHERE ed.{far} <> ed.{near} AND ed.case_id = ANY("
                ));
                sql.push_bind(self.cases_of(&self.hubs)).push(format_args!(") AND ed.{near} = ANY("));
                sql.push_bind(ids.clone()).push("::varchar[])");
                sql::named(&mut sql, &way.by);
            }
            sql.push(") x GROUP BY id ORDER BY n DESC, id LIMIT ").push_bind(limit);
            for row in fetch(conn, sql).await? {
                things.push((row.try_get("id")?, row.try_get("n")?));
            }
        }
        let mut values = Vec::new();
        if !self.common.is_empty() {
            let mut common: Vec<&Held> = self.common.iter().collect();
            common.sort();
            let part = |part: fn(&Held) -> &String| common.iter().map(|held| part(held).clone()).collect();
            let (cases, kinds, norms): (Vec<String>, Vec<String>, Vec<String>) =
                (part(|held| &held.0), part(|held| &held.1), part(|held| &held.2));
            let mut sql = sql::picked(&Picks::Ids(Vec::new()), &Some(cases.clone()));
            sql.push(" SELECT v.case_id, v.kind, v.norm, min(left(st.value, 1000)) AS value, ");
            sql.push(format_args!("count(DISTINCT {}) AS n FROM unnest(", sql::ROOT));
            sql.push_bind(cases)
                .push("::varchar[], ")
                .push_bind(kinds)
                .push("::varchar[], ")
                .push_bind(norms);
            sql.push(format_args!(
                "::text[]) v(case_id, kind, norm) CROSS JOIN LATERAL (SELECT * FROM graph.statement s \
                 WHERE s.value_norm = v.norm AND s.case_id = v.case_id AND s.prop_type = v.kind) st \
                 LEFT JOIN merged m ON m.member = st.entity_id WHERE {LIVE} AND st.prop = ANY("
            ));
            sql.push_bind(way.shared.clone());
            sql.push("::varchar[]) GROUP BY 1, 2, 3 ORDER BY n DESC, 1, 2, 3 LIMIT ").push_bind(limit);
            for row in fetch(conn, sql).await? {
                values.push(Hub::Value {
                    case_id: row.try_get("case_id")?,
                    kind: row.try_get("kind")?,
                    value: row.try_get("value")?,
                    n: row.try_get("n")?,
                });
            }
        }
        Ok((things, values, total))
    }
}

/// How near something is to an end other than `start`.
fn distance(two: &[(u8, u32); 2], start: u32) -> u8 {
    if two[0].1 == start { two[1].0 } else { two[0].0 }
}

/// Puts chains together, never further than an end can still be reached from.
struct Walk<'a> {
    web: &'a Web,
    ends: &'a Ends<'a>,
    to: Vec<[(u8, u32); 2]>,
    length: usize,
    found: Vec<Vec<u32>>,
    steps: usize,
    cut: bool,
}

impl Walk<'_> {
    fn on(&mut self, path: &mut Vec<u32>) {
        let (start, last) = (path[0], path[path.len() - 1]);
        let left = self.length - (path.len() - 1);
        let web = self.web;
        for next in &web.near[last as usize] {
            self.steps += 1;
            if self.found.len() >= MAX_FOUND || self.steps > MAX_STEPS {
                self.cut = true;
                return;
            }
            if left == 1 {
                // Between two that are in both sets, a chain counts once.
                let twice = || self.ends.in_from.contains(next) && self.ends.in_to.contains(&start);
                if self.ends.in_to.contains(next)
                    && *next != start
                    && !(twice() && web.id(*next) < web.id(start))
                {
                    path.push(*next);
                    self.found.push(path.clone());
                    path.pop();
                }
            } else if web.state[*next as usize] == State::Way
                && usize::from(distance(&self.to[*next as usize], start)) < left
                && !path.contains(next)
            {
                path.push(*next);
                self.on(path);
                path.pop();
            }
        }
    }
}
