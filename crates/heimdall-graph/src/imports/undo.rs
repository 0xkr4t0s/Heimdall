//! An import taken back.
//!
//! What the case holds afterwards is what it would hold if the file had never been loaded: values only
//! imports state go once no import that still stands states them, and entities the values had brought
//! together come apart, unless what is left still says that they are one. Decisions of the operator
//! stay: a merge they made, a pair they keep apart. One they made about an entity that only the import
//! stated goes on for what had been merged into that entity when they made it. No row is deleted but
//! open suggestions that nothing supports any more.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use heimdall_ftm::Props;
use heimdall_store::audit::{self, Entry};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgConnection;
use time::OffsetDateTime;

use super::load::{SUGGESTIONS, plan_for_growth, refresh_statistics};
use super::{Import, get};
use crate::error::{GraphError, Result};
use crate::matching::{Matcher, Merge, SameEntity};
use crate::models::MergeLog;
use crate::resolution::{
    SYSTEM, entity, keep_apart, merge_unaudited, recompute_schema, referrers, resolve_many, write_merges,
};
use crate::service::{SAME_AVATAR, compatible, lock_case, now, obj, own_props_of, refresh_roots, roots_of};

/// What an undo did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoReport {
    /// Values taken back.
    pub retracted: usize,
    /// Values of the file that stay, because another import or the operator states them too.
    pub kept: usize,
    /// Entities nothing is stated about any more.
    pub removed: usize,
    /// Merges taken back, less those that what is left still asks for.
    pub unmerged: usize,
}

/// Undo an import, in one step and for good: loading the file again is a new import. Refused (409)
/// when it was undone already.
pub async fn undo(conn: &mut PgConnection, import_id: &str, actor: &str) -> Result<Import> {
    let import = get(conn, import_id).await?;
    let case_id = import.case_id.as_str();
    lock_case(conn, case_id).await?;
    plan_for_growth(conn).await?;
    let at = now();
    let done = sqlx::query!(
        "UPDATE graph.import SET undone_at = $2, undone_by = $3 WHERE id = $1 AND undone_at IS NULL",
        import_id,
        at,
        actor,
    )
    .execute(&mut *conn)
    .await?;
    if done.rows_affected() == 0 {
        return Err(GraphError::new(409, "this import was already undone"));
    }
    let mut report = UndoReport::default();
    let concerned = sqlx::query_scalar!(
        "UPDATE graph.statement st SET retracted_at = $2 FROM graph.import_statement l \
         WHERE l.import_id = $1 AND st.id = l.statement_id AND st.retracted_at IS NULL AND st.import_only \
           AND NOT EXISTS (SELECT 1 FROM graph.import_statement o JOIN graph.import i ON i.id = o.import_id \
                           WHERE o.statement_id = st.id AND i.undone_at IS NULL) \
         RETURNING st.entity_id",
        import_id,
        at,
    )
    .fetch_all(&mut *conn)
    .await?;
    report.retracted = concerned.len();
    let kept = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM graph.import_statement l JOIN graph.statement st ON st.id = l.statement_id
           WHERE l.import_id = $1 AND st.retracted_at IS NULL"#,
        import_id,
    )
    .fetch_one(&mut *conn)
    .await?;
    report.kept = usize::try_from(kept).unwrap_or(0);
    let concerned: Vec<String> = concerned.into_iter().collect::<BTreeSet<_>>().into_iter().collect();
    recompute_fingerprints(conn, &concerned).await?;

    let clusters = Clusters::read(conn, case_id, &concerned).await?;
    report.removed = concerned.iter().filter(|id| !clusters.live.contains(*id)).count();
    let empty: Vec<String> = clusters.members().filter(|id| !clusters.live.contains(*id)).cloned().collect();
    let named = named(conn, &empty).await?;
    let apart = clusters.come_apart(&named);
    hand_on_kept_apart(conn, case_id, &clusters).await?;
    let mut entries = unmerge(conn, case_id, actor, ("import_id", import_id), &apart).await?;
    let members: Vec<String> = clusters.members().cloned().collect();
    for members in clusters.clusters.values() {
        if members.len() > 1 {
            for id in members {
                recompute_schema(conn, id).await?;
            }
        }
    }
    let live: Vec<String> = members.iter().filter(|id| clusters.live.contains(*id)).cloned().collect();
    let mut again = live.clone();
    // Accounts that came apart may still share an avatar.
    again.extend(avatar_links(conn, &members).await?.into_iter().filter(|id| !clusters.live.contains(id)));
    let resolved = resolve_many(conn, case_id, &again, Some(SUGGESTIONS)).await?;
    let handed_on = hand_on_merges(conn, &clusters).await?;
    // Some come apart only to merge again, around another entity.
    report.unmerged = apart.len().saturating_sub(resolved.merged + handed_on.len());
    entries.extend(resolved.audit);
    entries.extend(handed_on);
    entries.extend(keep_named(conn, case_id, &clusters, &named).await?);
    let roots = roots_of(conn, members.clone()).await?;
    let mut stale: BTreeSet<String> = roots.values().cloned().collect();
    stale.extend(referrers(conn, &members).await?);
    refresh_roots(conn, &Vec::from_iter(stale)).await?;
    let stated: HashSet<&String> = live.iter().filter_map(|id| roots.get(id)).collect();
    let emptied: BTreeSet<&String> = roots.values().filter(|root| !stated.contains(root)).collect();
    // A proposal still waits for the operator on the entity it is about.
    sqlx::query!(
        "UPDATE graph.entity e SET emptied = true WHERE id = ANY($1::varchar[]) \
         AND NOT EXISTS (SELECT 1 FROM graph.statement st WHERE st.entity_id = e.id AND st.retracted_at IS NULL)",
        &Vec::from_iter(emptied.into_iter().cloned()),
    )
    .execute(&mut *conn)
    .await?;
    let mut reviewed = members.clone();
    reviewed.extend(accounts_linked(conn, &concerned).await?);
    reviewed.extend(roots_of(conn, reviewed.clone()).await?.into_values());
    review_suggestions(conn, case_id, &reviewed).await?;

    sqlx::query!(
        "UPDATE graph.import SET undo_report = $2 WHERE id = $1",
        import_id,
        serde_json::to_value(&report).unwrap_or_default(),
    )
    .execute(&mut *conn)
    .await?;
    refresh_statistics(conn, report.retracted).await?;
    for entry in entries {
        audit::append(conn, entry).await?;
    }
    let mut details = obj(serde_json::to_value(&report).unwrap_or_default());
    details.extend(obj(json!({"import_id": import_id})));
    let entry =
        Entry::new(actor, "graph.import_undo").case(case_id).subject("evidence", &import.evidence_sha256);
    audit::append(conn, entry.details(details)).await?;
    get(conn, import_id).await
}

/// The fingerprints of entities that lost values, from what they still state.
pub(crate) async fn recompute_fingerprints(conn: &mut PgConnection, ids: &[String]) -> Result<()> {
    let with = sqlx::query!(
        r#"SELECT id, base_schema, fingerprint AS "fingerprint!" FROM graph.entity
           WHERE id = ANY($1::varchar[]) AND fingerprint IS NOT NULL"#,
        ids,
    )
    .fetch_all(&mut *conn)
    .await?;
    let ids: Vec<String> = with.iter().map(|e| e.id.clone()).collect();
    let props = own_props_of(conn, &ids).await?;
    let (mut changed, mut fingerprints) = (Vec::new(), Vec::new());
    for entity in with {
        let props = props.get(&entity.id);
        if props.is_some_and(|props| still_has(&entity.base_schema, props, &entity.fingerprint)) {
            continue;
        }
        let fp = props.and_then(|props| heimdall_ftm::fingerprint(&entity.base_schema, props).ok().flatten());
        if fp.as_ref() != Some(&entity.fingerprint) {
            changed.push(entity.id);
            fingerprints.push(fp);
        }
    }
    sqlx::query!(
        "UPDATE graph.entity e SET fingerprint = n.fingerprint \
         FROM unnest($1::varchar[], $2::varchar[]) AS n(id, fingerprint) WHERE e.id = n.id",
        &changed,
        &fingerprints as &[Option<String>],
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Whether one of the values gives this fingerprint. An entity with two register numbers goes by the one
/// that was known first, which needn't be the first in the list.
fn still_has(schema: &str, props: &Props, fingerprint: &str) -> bool {
    props.iter().any(|(prop, values)| {
        values.iter().any(|value| {
            let mut with = props.clone();
            with.set(prop, [value.clone()]);
            heimdall_ftm::fingerprint(schema, &with).ok().flatten().as_deref() == Some(fingerprint)
        })
    })
}

/// Those of `ids` that a live statement names.
async fn named(conn: &mut PgConnection, ids: &[String]) -> Result<HashSet<String>> {
    Ok(sqlx::query_scalar!(
        "SELECT DISTINCT value FROM graph.statement WHERE prop_type = 'entity' AND value = ANY($1::text[]) \
         AND retracted_at IS NULL AND (ai_status IS NULL OR ai_status = 'accepted')",
        ids,
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .collect())
}

/// The avatar links of these accounts.
async fn avatar_links(conn: &mut PgConnection, accounts: &[String]) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar!(
        "SELECT DISTINCT e.id FROM graph.statement st JOIN graph.entity e ON e.id = st.entity_id \
         WHERE st.prop_type = 'entity' AND st.value = ANY($1::text[]) AND e.schema = $2 \
         AND st.retracted_at IS NULL AND (st.ai_status IS NULL OR st.ai_status = 'accepted')",
        accounts,
        SAME_AVATAR,
    )
    .fetch_all(&mut *conn)
    .await?)
}

/// The accounts that those of `ids` which are avatar links joined, also by a value taken back.
pub(crate) async fn accounts_linked(conn: &mut PgConnection, ids: &[String]) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar!(
        "SELECT DISTINCT st.value FROM graph.statement st JOIN graph.entity e ON e.id = st.entity_id \
         WHERE st.entity_id = ANY($1::varchar[]) AND st.prop_type = 'entity' AND e.schema = $2",
        ids,
        SAME_AVATAR,
    )
    .fetch_all(&mut *conn)
    .await?)
}

/// The merged clusters an undo touches, after the values are gone.
struct Clusters {
    /// By root, with every member.
    clusters: BTreeMap<String, Vec<String>>,
    /// The standing merge of each merged-away member.
    merges: BTreeMap<String, MergeLog>,
    /// What each member had merged into it.
    merged_into: BTreeMap<String, Vec<String>>,
    live: HashSet<String>,
    /// For each live member, which others it still belongs with: the number of its group.
    group: HashMap<String, usize>,
}

impl Clusters {
    async fn read(conn: &mut PgConnection, case_id: &str, ids: &[String]) -> Result<Self> {
        let mut matcher = Matcher::new(case_id);
        matcher.add(conn, ids).await?;
        let mut clusters = BTreeMap::new();
        let mut live = HashSet::new();
        for cluster in matcher.clusters() {
            live.extend(cluster.live.iter().map(|id| (*id).to_owned()));
            clusters
                .insert(cluster.root.to_owned(), cluster.members.iter().map(|id| (*id).to_owned()).collect());
        }
        let away: Vec<String> = clusters
            .iter()
            .flat_map(|(root, ids): (&String, &Vec<String>)| ids.iter().filter(move |id| *id != root))
            .cloned()
            .collect();
        let merges = sqlx::query_as!(
            MergeLog,
            "SELECT id, case_id, kept_id, merged_id, actor, reason, suggestion_id, ts, undone_at \
             FROM graph.merge_log WHERE merged_id = ANY($1::varchar[]) AND undone_at IS NULL",
            &away,
        )
        .fetch_all(&mut *conn)
        .await?;
        let merges: BTreeMap<String, MergeLog> =
            merges.into_iter().map(|log| (log.merged_id.clone(), log)).collect();
        let decided = merges.values().filter(|log| log.actor != SYSTEM);
        let decided: Vec<(&str, &str)> =
            decided.map(|log| (log.kept_id.as_str(), log.merged_id.as_str())).collect();
        let group = matcher.groups(&decided);
        let mut merged_into: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for log in merges.values() {
            merged_into.entry(log.kept_id.clone()).or_default().push(log.merged_id.clone());
        }
        Ok(Self { clusters, merges, merged_into, live, group })
    }

    fn members(&self) -> impl Iterator<Item = &String> {
        self.clusters.values().flatten()
    }

    /// The merges that don't hold any more. One the system made is taken back when nothing of what it
    /// brought in belongs with anything else that is left; where parts of a cluster belong with others
    /// across its merges, or it is held together by an entity nothing is stated about any more, those
    /// are taken back, and resolution merges anew what is one.
    fn come_apart(&self, named: &HashSet<String>) -> Vec<&MergeLog> {
        let mut size: HashMap<usize, usize> = HashMap::new();
        for group in self.group.values() {
            *size.entry(*group).or_default() += 1;
        }
        let mut below: HashMap<&str, Vec<&str>> = HashMap::new();
        for log in self.merges.values() {
            below.entry(&log.kept_id).or_default().push(&log.merged_id);
        }
        let mut out = Vec::new();
        for (root, members) in &self.clusters {
            if members.len() < 2 {
                continue;
            }
            let system = |id: &str| self.merges.get(id).filter(|log| log.actor == SYSTEM);
            let everything_left = members.iter().filter(|id| self.live.contains(*id)).count();
            let mut cut: BTreeSet<&str> = BTreeSet::new();
            for id in members.iter().filter(|id| system(id).is_some()) {
                let part = self.groups_in(id, &below, &BTreeSet::new());
                let left: usize = part.values().sum();
                let closed = part.iter().all(|(group, n)| size.get(group) == Some(n));
                // An entity nothing is stated about leaves too, unless a value still names it: that
                // then leads to what it was merged into.
                let needed = left == 0 && everything_left > 0 && self.names_into(id, &below, named);
                if closed && !needed {
                    cut.insert(id);
                }
            }
            // Nothing is stated about it itself any more, only about what was merged into it: it would
            // go on lending them its place and its schema. They merge anew without it.
            for id in members.iter().filter(|id| !self.live.contains(*id)) {
                if self.groups_in(id, &below, &BTreeSet::new()).is_empty() {
                    continue;
                }
                let merged = below.get(id.as_str()).into_iter().flatten().copied();
                cut.extend(merged.chain([id.as_str()]).filter(|id| system(id).is_some()));
            }
            for start in std::iter::once(root.as_str()).chain(cut.clone()) {
                if self.groups_in(start, &below, &cut).len() > 1 {
                    for id in self.reach(start, &below, &cut) {
                        if id != start && system(id).is_some() {
                            cut.insert(id);
                        }
                    }
                }
            }
            out.extend(cut.into_iter().filter_map(|id| self.merges.get(id)));
        }
        out
    }

    /// Whom a decision made at `at` about `id` is about now. While something is stated about the entity,
    /// that is itself. Else it is what the system had made one with it by then, if that belongs together:
    /// it is what the operator saw under that name. A merge after the decision says nothing about it.
    fn stands_for<'a>(&'a self, id: &'a str, at: OffsetDateTime) -> Option<&'a str> {
        if self.live.contains(id) {
            return Some(id);
        }
        let mut seen = vec![id];
        let mut next = 0;
        while let Some(id) = seen.get(next).copied() {
            next += 1;
            let up = self.merges.get(id).into_iter();
            let down = self.merged_into.get(id).into_iter().flatten().filter_map(|id| self.merges.get(id));
            for log in up.chain(down).filter(|log| log.actor == SYSTEM && log.ts <= at) {
                let other = if log.merged_id == id { &log.kept_id } else { &log.merged_id };
                if !seen.contains(&other.as_str()) {
                    seen.push(other);
                }
            }
        }
        let mut left = seen.into_iter().filter(|id| self.live.contains(*id));
        let first = left.next()?;
        left.all(|id| self.group.get(id) == self.group.get(first)).then_some(first)
    }

    /// The operator's merges of which one side or both have nothing stated about them any more, as pairs
    /// of what they are about now.
    fn decided_about(&self) -> Vec<(&str, &str, &MergeLog)> {
        let decided = |log: &&MergeLog| log.actor != SYSTEM;
        let ends = |log: &MergeLog| [log.kept_id.clone(), log.merged_id.clone()];
        let mut out = Vec::new();
        let mut done: HashSet<&str> = HashSet::new();
        for log in self.merges.values().filter(decided) {
            if done.contains(log.id.as_str()) || ends(log).iter().all(|id| self.live.contains(id)) {
                continue;
            }
            // The operator's merges that hang together through entities nothing is stated about say one
            // thing: all of these are one.
            let mut group = vec![log];
            let mut next = 0;
            while let Some(log) = group.get(next).copied() {
                next += 1;
                done.insert(&log.id);
                for id in [&log.kept_id, &log.merged_id].into_iter().filter(|id| !self.live.contains(*id)) {
                    let up = self.merges.get(id).into_iter();
                    let down = self.merged_into.get(id).into_iter().flatten();
                    for log in up.chain(down.filter_map(|id| self.merges.get(id))).filter(decided) {
                        if !group.iter().any(|known| known.id == log.id) {
                            group.push(log);
                        }
                    }
                }
            }
            let about = group
                .iter()
                .flat_map(|log| [&log.kept_id, &log.merged_id].map(|id| (self.stands_for(id, log.ts), *log)));
            let about: Vec<(&str, &MergeLog)> = about.filter_map(|(id, log)| Some((id?, log))).collect();
            if let Some(((first, _), others)) = about.split_first() {
                out.extend(others.iter().filter(|(id, _)| id != first).map(|(id, log)| (*first, *id, *log)));
            }
        }
        out
    }

    /// `start` and what is merged into it, not going past the merges in `cut`.
    fn reach<'a>(
        &self,
        start: &'a str,
        below: &HashMap<&'a str, Vec<&'a str>>,
        cut: &BTreeSet<&str>,
    ) -> Vec<&'a str> {
        let mut out = vec![start];
        let mut next = 0;
        while let Some(id) = out.get(next).copied() {
            next += 1;
            out.extend(below.get(id).into_iter().flatten().filter(|id| !cut.contains(*id)));
        }
        out
    }

    /// How many live members of each group there are in [`Clusters::reach`].
    fn groups_in(
        &self,
        start: &str,
        below: &HashMap<&str, Vec<&str>>,
        cut: &BTreeSet<&str>,
    ) -> HashMap<usize, usize> {
        let mut out = HashMap::new();
        for id in self.reach(start, below, cut) {
            if let Some(group) = self.group.get(id) {
                *out.entry(*group).or_default() += 1;
            }
        }
        out
    }

    fn names_into(&self, id: &str, below: &HashMap<&str, Vec<&str>>, named: &HashSet<String>) -> bool {
        self.reach(id, below, &BTreeSet::new()).into_iter().any(|id| named.contains(id))
    }
}

/// Take back merges, because of what the pair of names in `why` says for the audit log. The pairs are not
/// kept apart from then on: nobody said that they differ.
pub(crate) async fn unmerge(
    conn: &mut PgConnection,
    case_id: &str,
    actor: &str,
    (why, why_id): (&str, &str),
    merges: &[&MergeLog],
) -> Result<Vec<Entry>> {
    let ids: Vec<String> = merges.iter().map(|log| log.id.clone()).collect();
    let merged: Vec<String> = merges.iter().map(|log| log.merged_id.clone()).collect();
    sqlx::query!("UPDATE graph.entity SET merged_into = NULL WHERE id = ANY($1::varchar[])", &merged)
        .execute(&mut *conn)
        .await?;
    sqlx::query!("UPDATE graph.merge_log SET undone_at = $2 WHERE id = ANY($1::varchar[])", &ids, now())
        .execute(&mut *conn)
        .await?;
    let entry = |log: &&MergeLog| {
        Entry::new(actor, "entity.merge_undo")
            .case(case_id)
            .subject("entity", &log.kept_id)
            .details(obj(json!({"merge_id": log.id, "merged_id": log.merged_id, why: why_id})))
    };
    Ok(merges.iter().map(entry).collect())
}

/// Merge what the operator made one through entities that nothing is stated about any more. Returns the
/// audit rows.
async fn hand_on_merges(conn: &mut PgConnection, clusters: &Clusters) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for (a, b, log) in clusters.decided_about() {
        let roots = roots_of(conn, [a, b]).await?;
        if roots[a] == roots[b] {
            continue;
        }
        let (a, b) = (entity(conn, &roots[a]).await?, entity(conn, &roots[b]).await?);
        // One of them can be of another kind without what the import said.
        if compatible(&a.schema, &b.schema).is_none() {
            continue;
        }
        let (kept, gone) = if (a.created_at, &a.id) <= (b.created_at, &b.id) { (a, b) } else { (b, a) };
        let merged = merge_unaudited(conn, &kept.id, &gone.id, &log.actor, &log.reason, None);
        entries.push(merged.await?.1);
    }
    Ok(entries)
}

/// Keep apart what the operator kept apart under the name of entities that nothing is stated about any
/// more. Before anything is resolved anew, which would else merge or suggest it again.
async fn hand_on_kept_apart(conn: &mut PgConnection, case_id: &str, clusters: &Clusters) -> Result<()> {
    let gone: Vec<String> = clusters.members().filter(|id| !clusters.live.contains(*id)).cloned().collect();
    let pairs = sqlx::query!(
        r#"SELECT entity_a AS "a!", entity_b AS "b!", reason AS "reason!", updated_at AS "at!"
           FROM graph.merge_suggestion WHERE status = 'rejected' AND entity_a = ANY($1::varchar[])
           UNION SELECT entity_a, entity_b, reason, updated_at
           FROM graph.merge_suggestion WHERE status = 'rejected' AND entity_b = ANY($1::varchar[])"#,
        &gone,
    )
    .fetch_all(&mut *conn)
    .await?;
    let known: HashSet<&str> = clusters.members().map(String::as_str).collect();
    for pair in &pairs {
        // The other one may be in a cluster that this undo doesn't touch.
        let about = [pair.a.as_str(), pair.b.as_str()]
            .map(|id| if known.contains(id) { clusters.stands_for(id, pair.at) } else { Some(id) });
        let [Some(a), Some(b)] = about else { continue };
        let one = clusters.group.get(a).is_some_and(|group| clusters.group.get(b) == Some(group));
        if !one && (a, b) != (pair.a.as_str(), pair.b.as_str()) {
            keep_apart(conn, case_id, a, b, &pair.reason).await?;
        }
    }
    Ok(())
}

/// An entity nothing is stated about, but which some value still names, leads to what it was one with:
/// a register's record names the entity it was given at the time. Where that has come apart into
/// several, the name leads nowhere, because none of them is more it than the others.
async fn keep_named(
    conn: &mut PgConnection,
    case_id: &str,
    clusters: &Clusters,
    named: &HashSet<String>,
) -> Result<Vec<Entry>> {
    let mut merges = Vec::new();
    for members in clusters.clusters.values() {
        let lost: Vec<&String> =
            members.iter().filter(|id| named.contains(*id) && !clusters.live.contains(*id)).collect();
        if members.len() < 2 || lost.is_empty() {
            continue;
        }
        let roots = roots_of(conn, members.clone()).await?;
        let left: BTreeSet<&String> =
            members.iter().filter(|id| clusters.live.contains(*id)).map(|id| &roots[id]).collect();
        let (Some(kept), 1) = (left.first(), left.len()) else { continue };
        let lost: BTreeSet<&String> = lost.into_iter().map(|id| &roots[id]).filter(|r| r != kept).collect();
        let schema = entity(conn, kept).await?.schema;
        for root in lost {
            merges.push(Merge {
                kept: (*kept).clone(),
                merged: root.clone(),
                reason: "all that is left of it",
                schema: schema.clone(),
                moved: Vec::new(),
            });
        }
    }
    write_merges(conn, case_id, &merges).await
}

/// Open suggestions about these entities, by what is stated now: one that nothing supports any more
/// goes, the others get the best reason that is left.
pub(crate) async fn review_suggestions(conn: &mut PgConnection, case_id: &str, ids: &[String]) -> Result<()> {
    let open = sqlx::query!(
        "SELECT id, entity_a, entity_b, reason, score FROM graph.merge_suggestion \
         WHERE status = 'open' AND entity_a = ANY($1::varchar[]) \
         UNION SELECT id, entity_a, entity_b, reason, score FROM graph.merge_suggestion \
         WHERE status = 'open' AND entity_b = ANY($1::varchar[])",
        ids,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut matcher = Matcher::new(case_id);
    let pairs: Vec<String> =
        open.iter().flat_map(|s| [s.entity_a.clone(), s.entity_b.clone()]).flatten().collect();
    matcher.add(conn, &pairs).await?;
    let known: Vec<String> =
        matcher.clusters().flat_map(|cluster| cluster.members).map(str::to_owned).collect();
    let links = avatar_links(conn, &known).await?;
    matcher.add_avatars(conn, &links).await?;
    let mut gone = Vec::new();
    for s in open {
        let (Some(id), Some(a), Some(b)) = (s.id, s.entity_a, s.entity_b) else { continue };
        match matcher.weigh(&a, &b) {
            // One entity by now: the list passes over it.
            Err(SameEntity) => {}
            Ok(None) => gone.push(id),
            Ok(Some((score, reason))) if s.score != Some(score) || s.reason.as_deref() != Some(reason) => {
                sqlx::query!(
                    "UPDATE graph.merge_suggestion SET score = $2, reason = $3, updated_at = $4 WHERE id = $1",
                    id,
                    score,
                    reason,
                    now(),
                )
                .execute(&mut *conn)
                .await?;
            }
            Ok(Some(_)) => {}
        }
    }
    sqlx::query!("DELETE FROM graph.merge_suggestion WHERE id = ANY($1::varchar[])", &gone)
        .execute(&mut *conn)
        .await?;
    Ok(())
}
