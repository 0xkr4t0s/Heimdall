//! Which entities are one thing across cases (GRAPH-006, GRAPH-013): the rules of
//! `heimdall_graph::crosscase`, and the operator's own word, now or as it was on a past date.
//!
//! A link, never a merge. The rules are computed on each read; what is stored is only what the
//! operator said (`graph.same_as`), with the times it stood. A word is about two entities as they
//! were named and follows their merges, so between two merged clusters more than one can stand: the
//! last one counts.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use heimdall_core::ids::new_id;
use heimdall_core::timeutil::utcnow;
use heimdall_ftm::{Props, model};
use heimdall_graph::service::{compatible, lock_case};
use heimdall_store::audit::{self, Entry};
use serde::Serialize;
use sqlx::PgConnection;
use time::macros::datetime;
use time::{Duration, OffsetDateTime};

use crate::error::{ExploreError, Result};
use crate::sql::Scope;

/// The moment that stands for now: what counts then is what counts.
pub(crate) const NOW: OffsetDateTime = datetime!(9999-12-31 23:59:59 UTC);
/// Links in one answer; `truncated` says there were more.
pub const MAX_LINKS: usize = 100_000;

/// The properties a strong identifier that holds across cases is read from (`heimdall_ftm::identity`).
const IDENTITY: [&str; 16] = [
    "canonicalUrl",
    "icao24",
    "imoNumber",
    "ipAddress",
    "jurisdiction",
    "leiCode",
    "mmsi",
    "name",
    "onionAddress",
    "registrationNumber",
    "service",
    "sha256",
    "source",
    "sourceEventId",
    "url",
    "username",
];

/// The schemata that have one. The others with a strong identifier name entities in it, whose ids
/// belong to a case.
const IDENTIFIED: [&str; 14] = [
    "Company",
    "HdAirplane",
    "HdBreach",
    "HdCertificate",
    "HdConflictEvent",
    "HdDomain",
    "HdIpAddress",
    "HdOnionService",
    "HdWebResult",
    "LegalEntity",
    "Organization",
    "PublicBody",
    "UserAccount",
    "Vessel",
];

/// Why two entities are one thing, the best reason first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// The operator said so.
    Stated,
    /// The same strong identifier (03 §3).
    Identifier,
    /// The same email, for people and organisations whose strong identifiers don't differ.
    Email,
}

/// `a`, one of the entities asked about, is the same thing as `b`. Both are roots.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Link {
    pub a: String,
    pub b: String,
    pub why: Why,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    /// In the order of their ids, one for each pair.
    pub links: Vec<Link>,
    /// There are more than [`MAX_LINKS`].
    pub truncated: bool,
}

/// The entities of other cases that are the same thing as one of `ids`, as the graph is or, with
/// `at`, was at that moment. Only cases of `scope` are looked at. One step: what those are the same
/// as in turn takes another call.
pub async fn links(
    conn: &mut PgConnection,
    ids: &[String],
    scope: &Scope,
    at: Option<OffsetDateTime>,
) -> Result<Found> {
    let step = step(conn, ids, scope, at.unwrap_or(NOW)).await?;
    Ok(Found { links: step.links, truncated: step.truncated })
}

// --- entities at a moment -------------------------------------------------------------------------

/// A merged cluster as it was at a moment.
#[derive(Debug, Clone)]
pub(crate) struct Thing {
    /// The root.
    pub id: String,
    pub case_id: String,
    pub schema: String,
    /// The root and what was merged into it.
    pub members: Vec<String>,
    /// The strong identifiers its members had.
    fingerprints: BTreeSet<String>,
    /// Something was stated about it.
    pub live: bool,
}

impl Thing {
    fn is_legal_entity(&self) -> bool {
        model().get(&self.schema).is_some_and(|schema| schema.is_a("LegalEntity"))
    }

    /// Their strong identifiers say that they are two things.
    pub fn contradicts(&self, other: &Self) -> bool {
        !self.fingerprints.is_empty()
            && !other.fingerprints.is_empty()
            && self.fingerprints.is_disjoint(&other.fingerprints)
    }
}

/// Clusters by their root, and the root of each entity in them.
#[derive(Debug, Default)]
pub(crate) struct Things {
    pub by_id: BTreeMap<String, Thing>,
    pub root: HashMap<String, String>,
}

impl Things {
    pub fn of(&self, id: &str) -> Option<&Thing> {
        self.by_id.get(self.root.get(id)?)
    }

    /// Every entity of every cluster.
    pub fn members(&self) -> Vec<String> {
        self.by_id.values().flat_map(|thing| thing.members.iter().cloned()).collect()
    }
}

/// What the entities `ids` were part of at `at`. Those that weren't there yet, don't exist or lie
/// outside `scope` are left out.
pub(crate) async fn things(
    conn: &mut PgConnection,
    ids: &[String],
    scope: &Scope,
    at: OffsetDateTime,
) -> Result<Things> {
    if ids.is_empty() {
        return Ok(Things::default());
    }
    // Merges are read from their log, which also has those that were undone.
    let rows = sqlx::query!(
        r#"WITH RECURSIVE up(id) AS (
               SELECT unnest($1::varchar[])
             UNION
               SELECT l.kept_id FROM up JOIN graph.merge_log l ON l.merged_id = up.id
               WHERE graph.stood_at(l.ts, l.undone_at, $2)
           ), down(root, id, into_id) AS (
               SELECT up.id, up.id, NULL::varchar FROM up
               WHERE NOT EXISTS (SELECT 1 FROM graph.merge_log l
                                 WHERE l.merged_id = up.id AND graph.stood_at(l.ts, l.undone_at, $2))
             UNION
               SELECT down.root, l.merged_id, l.kept_id FROM down JOIN graph.merge_log l ON l.kept_id = down.id
               WHERE graph.stood_at(l.ts, l.undone_at, $2)
           )
           SELECT down.root AS "root!", down.id AS "id!", down.into_id, e.case_id, e.base_schema
           FROM down JOIN graph.entity e ON e.id = down.id
           WHERE e.created_at <= $2 AND ($3::varchar[] IS NULL OR e.case_id = ANY($3::varchar[]))
           ORDER BY down.id"#,
        ids,
        at,
        scope.as_deref() as Option<&[String]>,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut out = Things::default();
    let mut base: HashMap<String, String> = HashMap::new();
    let mut merged: HashMap<String, Vec<String>> = HashMap::new();
    for row in rows {
        out.root.insert(row.id.clone(), row.root.clone());
        let thing = out.by_id.entry(row.root.clone()).or_insert_with(|| Thing {
            id: row.root,
            case_id: row.case_id,
            schema: String::new(),
            members: Vec::new(),
            fingerprints: BTreeSet::new(),
            live: false,
        });
        thing.members.push(row.id.clone());
        if let Some(into) = row.into_id {
            merged.entry(into).or_default().push(row.id.clone());
        }
        base.insert(row.id, row.base_schema);
    }
    for thing in out.by_id.values_mut() {
        thing.schema = schema_of(&thing.id, &base, &merged);
    }
    let members = out.members();
    identify(conn, &mut out, &members, &base, at).await?;
    let live = sqlx::query_scalar!(
        "SELECT e.id FROM graph.entity e WHERE e.id = ANY($1::varchar[]) AND EXISTS (\
         SELECT 1 FROM graph.statement st WHERE st.entity_id = e.id \
         AND graph.known_at(st.first_seen, st.retracted_at, st.ai_status, st.decided_at, $2) OFFSET 0)",
        &members,
        at,
    )
    .fetch_all(&mut *conn)
    .await?;
    for id in live {
        if let Some(thing) = out.root.get(&id).and_then(|root| out.by_id.get_mut(root)) {
            thing.live = true;
        }
    }
    Ok(out)
}

/// The most specific of an entity's own schema and those of what was merged into it (GRAPH-004).
/// A merge only joins schemata of which one is a kind of the other, so their order doesn't matter.
fn schema_of(id: &str, base: &HashMap<String, String>, merged: &HashMap<String, Vec<String>>) -> String {
    let own = base.get(id).cloned().unwrap_or_default();
    merged
        .get(id)
        .into_iter()
        .flatten()
        .fold(own, |schema, child| compatible(&schema, &schema_of(child, base, merged)).unwrap_or(schema))
}

/// The strong identifiers of the members, each from what was stated about it (03 §3).
async fn identify(
    conn: &mut PgConnection,
    out: &mut Things,
    members: &[String],
    base: &HashMap<String, String>,
    at: OffsetDateTime,
) -> Result<()> {
    let able: Vec<String> = members
        .iter()
        .filter(|id| base.get(*id).is_some_and(|schema| IDENTIFIED.contains(&schema.as_str())))
        .cloned()
        .collect();
    if able.is_empty() {
        return Ok(());
    }
    let wanted: Vec<String> = IDENTITY.iter().map(|prop| (*prop).to_owned()).collect();
    let rows = sqlx::query!(
        "SELECT st.entity_id, st.prop, st.value FROM graph.statement st \
         WHERE st.entity_id = ANY($1::varchar[]) AND st.prop = ANY($2::varchar[]) \
         AND graph.known_at(st.first_seen, st.retracted_at, st.ai_status, st.decided_at, $3) ORDER BY st.id",
        &able,
        &wanted,
        at,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut stated: HashMap<String, BTreeMap<String, Vec<String>>> = HashMap::new();
    for row in rows {
        stated.entry(row.entity_id).or_default().entry(row.prop).or_default().push(row.value);
    }
    for (id, props) in stated {
        let props: Props = props.into_iter().collect();
        let Some(schema) = base.get(&id) else { continue };
        // One that can't be read identifies nothing, as when it is written.
        let Ok(Some(fingerprint)) = heimdall_ftm::fingerprint(schema, &props) else { continue };
        if let Some(thing) = out.root.get(&id).and_then(|root| out.by_id.get_mut(root)) {
            thing.fingerprints.insert(fingerprint);
        }
    }
    Ok(())
}

// --- the operator's word --------------------------------------------------------------------------

/// What the operator said about two entities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    pub id: String,
    /// The two, as they were named.
    pub entity_a: String,
    pub entity_b: String,
    pub same: bool,
    pub note: String,
    pub decided_at: OffsetDateTime,
    pub withdrawn_at: Option<OffsetDateTime>,
}

/// The words that stood at `at` about any of `ids`, the last one first.
async fn words(conn: &mut PgConnection, ids: &[String], at: OffsetDateTime) -> Result<Vec<Word>> {
    Ok(sqlx::query_as!(
        Word,
        "SELECT id, entity_a, entity_b, same, note, decided_at, withdrawn_at FROM graph.same_as \
         WHERE (entity_a = ANY($1::varchar[]) OR entity_b = ANY($1::varchar[])) \
         AND graph.stood_at(decided_at, withdrawn_at, $2) ORDER BY decided_at DESC, id DESC",
        ids,
        at,
    )
    .fetch_all(&mut *conn)
    .await?)
}

/// Say that two entities of different cases are the same, or aren't. It takes the place of what was
/// said about the two before. Returns the word that stands, and whether it is new.
pub async fn state(
    conn: &mut PgConnection,
    one: &str,
    other: &str,
    same: bool,
    note: &str,
) -> Result<(Word, bool)> {
    let ids = [one.to_owned(), other.to_owned()];
    let named = sqlx::query!(
        "SELECT id, case_id FROM graph.entity WHERE id = ANY($1::varchar[]) ORDER BY case_id, id",
        &ids,
    )
    .fetch_all(&mut *conn)
    .await?;
    if let Some(unknown) = ids.iter().find(|id| !named.iter().any(|row| row.id == **id)) {
        return Err(ExploreError::refused(404, format!("no such entity: {unknown}")));
    }
    let cases: BTreeSet<&str> = named.iter().map(|row| row.case_id.as_str()).collect();
    if cases.len() < 2 {
        let detail = "these are in the same case; merge them, or keep them apart, there";
        return Err(ExploreError::refused(422, detail));
    }
    // In one order, so that two of these can't wait for each other.
    for case_id in &cases {
        lock_case(conn, case_id).await?;
    }
    let found = things(conn, &ids, &None, NOW).await?;
    let (Some(a), Some(b)) = (found.of(one), found.of(other)) else {
        return Err(ExploreError::refused(404, "no such entity"));
    };
    if !(a.live && b.live) {
        let detail = "nothing is stated about one of these, or only by a model whose word wasn't accepted";
        return Err(ExploreError::refused(422, detail));
    }
    if same && compatible(&a.schema, &b.schema).is_none() {
        let detail = format!("a {} can't be the same as a {}", a.schema, b.schema);
        return Err(ExploreError::refused(422, detail));
    }
    let standing: Vec<Word> = words(conn, &a.members, NOW)
        .await?
        .into_iter()
        .filter(|word| b.members.contains(&word.entity_a) || b.members.contains(&word.entity_b))
        .collect();
    if let [word] = standing.as_slice()
        && word.same == same
        && word.note == note
    {
        return Ok((word.clone(), false));
    }
    let now = now();
    let old: Vec<String> = standing.iter().map(|word| word.id.clone()).collect();
    withdraw_all(conn, &old, now).await?;
    let (entity_a, entity_b) = if a.id < b.id { (&a.id, &b.id) } else { (&b.id, &a.id) };
    let word = Word {
        id: new_id(),
        entity_a: entity_a.clone(),
        entity_b: entity_b.clone(),
        same,
        note: note.to_owned(),
        decided_at: now,
        withdrawn_at: None,
    };
    sqlx::query!(
        "INSERT INTO graph.same_as (id, entity_a, entity_b, same, note, decided_at) VALUES ($1, $2, $3, $4, $5, $6)",
        word.id,
        word.entity_a,
        word.entity_b,
        word.same,
        word.note,
        word.decided_at,
    )
    .execute(&mut *conn)
    .await?;
    let action = if same { "entity.same_as" } else { "entity.not_same_as" };
    for own in [a, b] {
        audit::append(conn, about(action, &word.id, own).detail("replaces", old.clone())).await?;
    }
    Ok((word, true))
}

/// Take back a word. The rules of matching decide again.
pub async fn withdraw(conn: &mut PgConnection, id: &str) -> Result<()> {
    let gone = || ExploreError::refused(404, "nothing is said under this id, or it was taken back");
    let ends = sqlx::query!(
        "SELECT s.entity_a, s.entity_b, a.case_id AS case_a, b.case_id AS case_b FROM graph.same_as s \
         JOIN graph.entity a ON a.id = s.entity_a JOIN graph.entity b ON b.id = s.entity_b WHERE s.id = $1",
        id,
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(gone)?;
    for case_id in BTreeSet::from([ends.case_a, ends.case_b]) {
        lock_case(conn, &case_id).await?;
    }
    if withdraw_all(conn, &[id.to_owned()], now()).await? == 0 {
        return Err(gone());
    }
    let found = things(conn, &[ends.entity_a.clone(), ends.entity_b.clone()], &None, NOW).await?;
    if let (Some(a), Some(b)) = (found.of(&ends.entity_a), found.of(&ends.entity_b)) {
        for own in [a, b] {
            audit::append(conn, about("entity.same_as_withdraw", id, own)).await?;
        }
    }
    Ok(())
}

async fn withdraw_all(conn: &mut PgConnection, ids: &[String], at: OffsetDateTime) -> Result<u64> {
    let done = sqlx::query!(
        "UPDATE graph.same_as SET withdrawn_at = $2 WHERE id = ANY($1::varchar[]) AND withdrawn_at IS NULL",
        ids,
        at,
    )
    .execute(&mut *conn)
    .await?;
    Ok(done.rows_affected())
}

/// An audit row for one side. It doesn't name the other, because the log of a case leaves with its
/// export (05 §7); the row of the other case has the same `same_as_id`.
fn about(action: &str, id: &str, own: &Thing) -> Entry {
    Entry::new("operator", action).case(&own.case_id).subject("entity", &own.id).detail("same_as_id", id)
}

/// Now, as exact as Postgres keeps it.
fn now() -> OffsetDateTime {
    let now = utcnow();
    now - Duration::nanoseconds(i64::from(now.nanosecond() % 1000))
}

// --- one step -------------------------------------------------------------------------------------

/// What some entities are the same as, with all it was read from.
#[derive(Debug, Default)]
pub(crate) struct Step {
    pub links: Vec<Link>,
    /// The entities asked about and everything that was looked at.
    pub things: Things,
    /// What the operator said about those asked about, the last one first.
    pub words: Vec<Word>,
    pub truncated: bool,
}

fn pair<'a>(a: &'a str, b: &'a str) -> (&'a str, &'a str) {
    if a < b { (a, b) } else { (b, a) }
}

pub(crate) async fn step(
    conn: &mut PgConnection,
    ids: &[String],
    scope: &Scope,
    at: OffsetDateTime,
) -> Result<Step> {
    let mine = things(conn, ids, scope, at).await?;
    let members = mine.members();
    let words = words(conn, &members, at).await?;
    let by_email = emails(conn, &mine, scope, at).await?;
    let mut wanted: BTreeSet<String> = members.iter().cloned().collect();
    wanted.extend(words.iter().flat_map(|word| [word.entity_a.clone(), word.entity_b.clone()]));
    wanted.extend(by_email.iter().map(|(_, id)| id.clone()));
    wanted.extend(alike(conn, &mine, scope, at).await?);
    let things = things(conn, &Vec::from_iter(wanted), scope, at).await?;

    // The last word between two clusters counts.
    let mut said: HashMap<(&str, &str), bool> = HashMap::new();
    for word in &words {
        if let (Some(a), Some(b)) = (things.of(&word.entity_a), things.of(&word.entity_b)) {
            said.entry(pair(&a.id, &b.id)).or_insert(word.same);
        }
    }
    let mut prints: HashMap<&str, Vec<&Thing>> = HashMap::new();
    for thing in things.by_id.values() {
        for fingerprint in &thing.fingerprints {
            prints.entry(fingerprint).or_default().push(thing);
        }
    }
    let mut mailboxes: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    for (email, id) in &by_email {
        if let Some(thing) = things.of(id).filter(|thing| thing.is_legal_entity()) {
            mailboxes.entry(email).or_default().insert(&thing.id);
        }
    }
    let mut emails_of: HashMap<&str, Vec<&str>> = HashMap::new();
    for (email, held) in &mailboxes {
        for id in held {
            emails_of.entry(id).or_default().push(email);
        }
    }
    let mut stated: HashMap<&str, Vec<&str>> = HashMap::new();
    for ((a, b), _) in said.iter().filter(|(_, same)| **same) {
        stated.entry(a).or_default().push(b);
        stated.entry(b).or_default().push(a);
    }

    let mut links = Vec::new();
    let mut truncated = false;
    'all: for id in mine.by_id.keys() {
        let Some(own) = things.by_id.get(id).filter(|own| own.live) else { continue };
        let find = |id: &&str| things.by_id.get(*id);
        // The best reason first: one link for each pair.
        let said_so = stated.get(id.as_str()).into_iter().flatten().filter_map(find);
        let alike = own.fingerprints.iter().filter_map(|print| prints.get(print.as_str())).flatten().copied();
        let held = emails_of.get(id.as_str()).into_iter().flatten();
        let written = held.filter_map(|email| mailboxes.get(email)).flatten().filter_map(find);
        let others = said_so
            .map(|other| (other, Why::Stated))
            .chain(alike.map(|other| (other, Why::Identifier)))
            .chain(written.map(|other| (other, Why::Email)));
        let mut met: HashSet<&str> = HashSet::new();
        for (other, why) in others {
            let fits = other.live
                && other.case_id != own.case_id
                && said.get(&pair(&own.id, &other.id)) != Some(&false)
                && compatible(&own.schema, &other.schema).is_some()
                && (why != Why::Email || !own.contradicts(other));
            if !fits || !met.insert(&other.id) {
                continue;
            }
            if links.len() == MAX_LINKS {
                truncated = true;
                break 'all;
            }
            links.push(Link { a: own.id.clone(), b: other.id.clone(), why });
        }
    }
    links.sort();
    Ok(Step { links, things, words, truncated })
}

/// The emails of people and organisations among `mine`, with every entity that held one of them.
async fn emails(
    conn: &mut PgConnection,
    mine: &Things,
    scope: &Scope,
    at: OffsetDateTime,
) -> Result<Vec<(String, String)>> {
    let people: Vec<String> = mine
        .by_id
        .values()
        .filter(|thing| thing.is_legal_entity())
        .flat_map(|thing| thing.members.iter().cloned())
        .collect();
    if people.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query!(
        r#"SELECT DISTINCT st.value_norm AS "email!", st.entity_id FROM graph.statement st
           WHERE st.prop = 'email' AND st.value_norm IN (
               SELECT own.value_norm FROM graph.statement own
               WHERE own.entity_id = ANY($1::varchar[]) AND own.prop = 'email'
                 AND graph.known_at(own.first_seen, own.retracted_at, own.ai_status, own.decided_at, $2))
             AND graph.known_at(st.first_seen, st.retracted_at, st.ai_status, st.decided_at, $2)
             AND ($3::varchar[] IS NULL OR st.case_id = ANY($3::varchar[]))"#,
        &people,
        at,
        scope.as_deref() as Option<&[String]>,
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows.into_iter().map(|row| (row.email, row.entity_id)).collect())
}

/// Entities that may have had a strong identifier of `mine`: those that have it now, and for a past
/// moment those that stated a value of it and may have lost it since. [`things`] says who had.
async fn alike(
    conn: &mut PgConnection,
    mine: &Things,
    scope: &Scope,
    at: OffsetDateTime,
) -> Result<Vec<String>> {
    let prints: BTreeSet<String> =
        mine.by_id.values().flat_map(|thing| thing.fingerprints.iter().cloned()).collect();
    if prints.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = sqlx::query_scalar!(
        "SELECT id FROM graph.entity WHERE fingerprint = ANY($1::varchar[]) \
         AND ($2::varchar[] IS NULL OR case_id = ANY($2::varchar[]))",
        &Vec::from_iter(prints),
        scope.as_deref() as Option<&[String]>,
    )
    .fetch_all(&mut *conn)
    .await?;
    if at < NOW {
        let holders: Vec<String> = mine
            .by_id
            .values()
            .filter(|thing| !thing.fingerprints.is_empty())
            .flat_map(|thing| thing.members.iter().cloned())
            .collect();
        // What names a kind of thing, a country or a platform is no lead: too many state it.
        let telling: Vec<String> = IDENTITY
            .iter()
            .filter(|prop| !["jurisdiction", "service", "source"].contains(prop))
            .map(|prop| (*prop).to_owned())
            .collect();
        let identified: Vec<String> = IDENTIFIED.iter().map(|schema| (*schema).to_owned()).collect();
        out.extend(
            sqlx::query_scalar!(
                "SELECT DISTINCT st.entity_id FROM graph.statement own \
                 JOIN graph.statement st ON st.value_norm = own.value_norm AND st.prop = own.prop \
                 JOIN graph.entity e ON e.id = st.entity_id AND e.base_schema = ANY($4::varchar[]) \
                 WHERE own.entity_id = ANY($1::varchar[]) AND own.prop = ANY($2::varchar[]) \
                 AND graph.known_at(own.first_seen, own.retracted_at, own.ai_status, own.decided_at, $3) \
                 AND graph.known_at(st.first_seen, st.retracted_at, st.ai_status, st.decided_at, $3) \
                 AND ($5::varchar[] IS NULL OR st.case_id = ANY($5::varchar[]))",
                &holders,
                &telling,
                at,
                &identified,
                scope.as_deref() as Option<&[String]>,
            )
            .fetch_all(&mut *conn)
            .await?,
        );
    }
    Ok(out)
}
