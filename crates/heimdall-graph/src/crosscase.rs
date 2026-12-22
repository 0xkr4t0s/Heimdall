//! Cross-case matching (03 §3, §4, GRAPH-006), ported from `heimdall/graph/crosscase.py`: entities
//! of one case that are the same thing as an entity of another case.
//!
//! The rules are entity resolution's strong matches (GRAPH-003), applied across cases: the same
//! 03 §3 fingerprint, or, for people and organisations, the same email unless their strong
//! identifiers differ. Cases never share rows, so a match is a link, never a merge: it is computed
//! on each read and nothing is stored. Merged clusters count as one entity on each side (any
//! member's fingerprint or email matches; the root is reported). Only live values count.
//!
//! New in Rust: the operator's own word on two entities (`graph.same_as`, GRAPH-013, written by
//! `heimdall-explore`) goes before the rules, both ways.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use heimdall_ftm::model;
use sqlx::PgConnection;

use crate::error::Result;
use crate::models::Entity;
use crate::pytext::casefold;
use crate::service::{cluster_of, clusters_of, compatible, entities_by_id, is_a, root_of, roots_of};

pub const STRONG: &str = "same strong identifier";
pub const EMAIL: &str = "same email";
/// The operator said that the two are the same (GRAPH-013).
pub const STATED: &str = "stated by you";
/// Per answer, after filtering; `truncated` says more were left out.
pub const MAX_MATCHES: usize = 500;

/// Email is a strong identifier only for people and organisations (GRAPH-003).
fn email_schemata() -> Vec<String> {
    let mut out: Vec<String> =
        model().schemata().filter(|s| s.is_a("LegalEntity")).map(|s| s.name.clone()).collect();
    out.sort();
    out
}

#[derive(Debug, Clone, PartialEq)]
pub struct CrossCaseMatch {
    /// The root in the case asked about.
    pub entity: Entity,
    /// The root in the other case.
    pub other: Entity,
    pub reason: &'static str,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CrossCaseMatches {
    /// By caption, then the entity, the other case and the other entity.
    pub items: Vec<CrossCaseMatch>,
    pub truncated: bool,
}

async fn by_fingerprint(
    conn: &mut PgConnection,
    case_id: &str,
    members: Option<&[String]>,
) -> Result<Vec<(String, String)>> {
    let rows = sqlx::query!(
        "SELECT mine.id AS mine, theirs.id AS theirs FROM graph.entity mine \
         JOIN graph.entity theirs ON theirs.fingerprint = mine.fingerprint AND theirs.case_id != mine.case_id \
         WHERE mine.case_id = $1 AND mine.fingerprint IS NOT NULL \
           AND ($2::varchar[] IS NULL OR mine.id = ANY($2::varchar[])) \
         ORDER BY mine.id, theirs.id",
        case_id,
        members as Option<&[String]>,
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows.into_iter().map(|r| (r.mine, r.theirs)).collect())
}

async fn by_email(
    conn: &mut PgConnection,
    case_id: &str,
    members: Option<&[String]>,
) -> Result<Vec<(String, String)>> {
    let schemata = email_schemata();
    let rows = sqlx::query!(
        "SELECT DISTINCT mine.entity_id AS mine, theirs.entity_id AS theirs FROM graph.statement mine \
         JOIN graph.entity mine_e ON mine_e.id = mine.entity_id \
         JOIN graph.statement theirs ON theirs.prop = 'email' AND theirs.value_norm = mine.value_norm \
           AND theirs.case_id != mine.case_id \
         JOIN graph.entity theirs_e ON theirs_e.id = theirs.entity_id \
         WHERE mine.case_id = $1 AND mine.prop = 'email' AND mine.value_norm IS NOT NULL \
           AND mine_e.schema = ANY($2::varchar[]) AND theirs_e.schema = ANY($2::varchar[]) \
           AND mine.retracted_at IS NULL AND (mine.ai_status IS NULL OR mine.ai_status = 'accepted') \
           AND theirs.retracted_at IS NULL AND (theirs.ai_status IS NULL OR theirs.ai_status = 'accepted') \
           AND ($3::varchar[] IS NULL OR mine.entity_id = ANY($3::varchar[])) \
         ORDER BY mine.entity_id, theirs.entity_id",
        case_id,
        &schemata,
        members as Option<&[String]>,
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows.into_iter().map(|r| (r.mine, r.theirs)).collect())
}

/// What the operator said about these entities and others: the two and whether they are the same,
/// the last word first.
async fn stated(
    conn: &mut PgConnection,
    case_id: &str,
    members: Option<&[String]>,
) -> Result<Vec<(String, String, bool)>> {
    let rows = sqlx::query!(
        r#"SELECT mine.id AS mine, CASE WHEN s.entity_a = mine.id THEN s.entity_b ELSE s.entity_a END AS "theirs!", s.same
           FROM graph.same_as s JOIN graph.entity mine ON mine.id IN (s.entity_a, s.entity_b)
           WHERE s.withdrawn_at IS NULL AND mine.case_id = $1
             AND ($2::varchar[] IS NULL OR mine.id = ANY($2::varchar[]))
           ORDER BY s.decided_at DESC, s.id DESC"#,
        case_id,
        members as Option<&[String]>,
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows.into_iter().map(|r| (r.mine, r.theirs, r.same)).collect())
}

async fn live_ids(conn: &mut PgConnection, ids: &[String]) -> Result<BTreeSet<String>> {
    Ok(sqlx::query_scalar!(
        "SELECT DISTINCT entity_id FROM graph.statement WHERE entity_id = ANY($1::varchar[]) \
         AND retracted_at IS NULL AND (ai_status IS NULL OR ai_status = 'accepted')",
        ids,
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .collect())
}

async fn fingerprints(
    conn: &mut PgConnection,
    clusters: &BTreeMap<String, Vec<String>>,
) -> Result<HashMap<String, BTreeSet<String>>> {
    let members: HashMap<&str, &str> = clusters
        .iter()
        .flat_map(|(root, cluster)| cluster.iter().map(move |m| (m.as_str(), root.as_str())))
        .collect();
    let ids: Vec<String> = members.keys().map(|m| (*m).to_owned()).collect();
    let rows = sqlx::query!(
        r#"SELECT id, fingerprint AS "fingerprint!" FROM graph.entity WHERE id = ANY($1::varchar[]) AND fingerprint IS NOT NULL"#,
        &ids,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut out: HashMap<String, BTreeSet<String>> =
        clusters.keys().map(|r| (r.clone(), BTreeSet::new())).collect();
    for row in rows {
        if row.fingerprint.is_empty() {
            continue;
        }
        if let Some(root) = members.get(row.id.as_str()) {
            out.entry((*root).to_owned()).or_default().insert(row.fingerprint);
        }
    }
    Ok(out)
}

/// Entities of `case_id` (or just `entity_id`'s cluster) that match an entity of another case,
/// with the other entity and the reason, ordered by caption; at most `limit` of them.
pub async fn cross_case_matches(
    conn: &mut PgConnection,
    case_id: &str,
    entity_id: Option<&str>,
    limit: usize,
) -> Result<CrossCaseMatches> {
    let members = match entity_id {
        Some(id) => {
            let root = root_of(conn, id).await?;
            Some(cluster_of(conn, &root).await?)
        }
        None => None,
    };
    let strong = by_fingerprint(conn, case_id, members.as_deref()).await?;
    let email = by_email(conn, case_id, members.as_deref()).await?;
    let stated = stated(conn, case_id, members.as_deref()).await?;
    let ends = strong.iter().chain(&email).flat_map(|(a, b)| [a.clone(), b.clone()]);
    let ends = ends.chain(stated.iter().flat_map(|(a, b, _)| [a.clone(), b.clone()]));
    let roots = roots_of(conn, ends).await?;
    // Two merged entities can have more than one word between them: the last one counts.
    let mut words: BTreeMap<(String, String), bool> = BTreeMap::new();
    for (a, b, same) in &stated {
        words.entry((roots[a].clone(), roots[b].clone())).or_insert(*same);
    }
    let mut pairs: Vec<((String, String), &'static str)> =
        words.iter().filter(|(_, same)| **same).map(|(pair, _)| (pair.clone(), STATED)).collect();
    let mut known = HashSet::new();
    for (list, reason) in [(&strong, STRONG), (&email, EMAIL)] {
        for (a, b) in list {
            let key = (roots[a].clone(), roots[b].clone());
            if !words.contains_key(&key) && known.insert(key.clone()) {
                pairs.push((key, reason));
            }
        }
    }
    if pairs.is_empty() {
        return Ok(CrossCaseMatches { items: Vec::new(), truncated: false });
    }

    let ids: BTreeSet<String> = pairs.iter().flat_map(|((a, b), _)| [a.clone(), b.clone()]).collect();
    let id_list: Vec<String> = ids.iter().cloned().collect();
    let entities: HashMap<String, Entity> =
        entities_by_id(conn, &id_list).await?.into_iter().map(|e| (e.id.clone(), e)).collect();
    let clusters = clusters_of(conn, ids.iter().cloned()).await?;
    let all: Vec<String> = clusters.values().flatten().cloned().collect();
    let live = live_ids(conn, &all).await?;
    let fps = fingerprints(conn, &clusters).await?;
    let empty = BTreeSet::new();

    let mut out = Vec::new();
    for ((a, b), reason) in pairs {
        let (Some(mine), Some(other)) = (entities.get(&a), entities.get(&b)) else { continue };
        let has_live = |root: &str| clusters.get(root).is_some_and(|c| c.iter().any(|m| live.contains(m)));
        if !(has_live(&a) && has_live(&b)) {
            continue; // only AI proposals so far (AI-001)
        }
        if compatible(&mine.schema, &other.schema).is_none() {
            continue;
        }
        if reason == EMAIL {
            if !is_a(&mine.schema, "LegalEntity") {
                continue; // email is strong only for people and organisations
            }
            let (fa, fb) = (fps.get(&a).unwrap_or(&empty), fps.get(&b).unwrap_or(&empty));
            if !fa.is_empty() && !fb.is_empty() && fa.is_disjoint(fb) {
                continue; // different strong identifiers: two things that share a mailbox
            }
        }
        out.push(CrossCaseMatch { entity: mine.clone(), other: other.clone(), reason });
    }
    out.sort_by(|x, y| {
        (casefold(&x.entity.caption), &x.entity.id, &x.other.case_id, &x.other.id).cmp(&(
            casefold(&y.entity.caption),
            &y.entity.id,
            &y.other.case_id,
            &y.other.id,
        ))
    });
    let truncated = out.len() > limit;
    out.truncate(limit);
    Ok(CrossCaseMatches { items: out, truncated })
}
