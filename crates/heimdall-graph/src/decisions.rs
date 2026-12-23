//! What the operator decided about AI proposals, and taking it back (UI-014, ADR-0071). There is no
//! Python version.
//!
//! A decision is what the operator did in one go: one proposal, or all that were left from a source. It
//! records the statements it accepted and turned down, the operator's values an edit made, the entities
//! that came along with a link, and the merges entity resolution made because of it. [`undo`] takes all
//! of that back, and the proposals wait again.
//!
//! An undo is all or nothing. It is refused, with the reason, once something was built on the decision:
//! a merge, or, about an entity the graph would no longer show, another value, a link, a note, a word on
//! another case or a block of a dossier. What comes later always names what it is about, so the operator
//! can take that back first.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use heimdall_core::new_id;
use heimdall_store::audit::{self, Entry};
use serde_json::json;
use sqlx::{Connection, PgConnection};
use time::OffsetDateTime;

use crate::error::{GraphError, Result};
use crate::imports::undo::{accounts_linked, recompute_fingerprints, review_suggestions, unmerge};
use crate::models::{Entity, MergeLog, Statement};
use crate::proposals::{self, OperatorValue, Proposal, live_entities, proposal_id, split_id};
use crate::resolution::{recompute_schema, referrers, resolve_many};
use crate::service::{
    cluster_of, clusters_of, entities_by_id, get_entity_row, lock_case, now, obj, refresh_roots, root_of,
    roots_of,
};

/// The most decisions one read lists.
pub const MAX_DECISIONS: usize = 200;
/// The most proposals one decision takes.
pub const MAX_CHOICES: usize = proposals::MAX_PROPOSALS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Accept,
    Reject,
}

impl Action {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accept => "accept",
            Self::Reject => "reject",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Accept, Self::Reject].into_iter().find(|a| a.as_str() == name)
    }
}

/// What became of a statement (`graph.proposal_decision_statement.role`).
const ACCEPTED: &str = "accepted";
const REJECTED: &str = "rejected";
const STATED: &str = "stated";
const RESTATED: &str = "restated";

/// What a decision does, noted while it is made.
#[derive(Debug, Clone)]
pub(crate) struct Record {
    /// Taken under the case's graph lock, so everything after it is this decision's or later.
    at: OffsetDateTime,
    /// The model's statements: what became of each, and whether its entity came along with a link.
    decided: BTreeMap<i64, (&'static str, bool)>,
    /// The operator's: the model's statement each replaced, and what it was if it was there already.
    stated: BTreeMap<i64, (i64, Option<OperatorValue>)>,
    brought_in: BTreeSet<String>,
}

impl Record {
    pub fn begin() -> Self {
        Self { at: now(), decided: BTreeMap::new(), stated: BTreeMap::new(), brought_in: BTreeSet::new() }
    }

    /// Before the entity gets what makes the graph show it.
    pub async fn shows(&mut self, conn: &mut PgConnection, entity_id: &str) -> Result<()> {
        if live_entities(conn, &BTreeSet::from([entity_id.to_owned()])).await?.is_empty() {
            self.brought_in.insert(entity_id.to_owned());
        }
        Ok(())
    }

    pub fn decided(&mut self, accepted: &[i64], rejected: &[i64], came_along: bool) {
        self.decided.extend(accepted.iter().map(|id| (*id, (ACCEPTED, came_along))));
        self.decided.extend(rejected.iter().map(|id| (*id, (REJECTED, came_along))));
    }

    pub fn stated(&mut self, id: i64, instead_of: i64, before: Option<OperatorValue>) {
        // Two edits can come to one value: it is as it was before the first.
        self.stated.entry(id).or_insert((instead_of, before));
    }

    /// Write the decision down, once everything it does is done. Returns its id.
    pub async fn keep(
        &self,
        conn: &mut PgConnection,
        case_id: &str,
        action: Action,
        actor: &str,
    ) -> Result<String> {
        let id = new_id();
        let merges = sqlx::query_scalar!(
            "SELECT id FROM graph.merge_log WHERE case_id = $1 AND ts >= $2 AND undone_at IS NULL ORDER BY ts, id",
            case_id,
            self.at,
        )
        .fetch_all(&mut *conn)
        .await?;
        sqlx::query!(
            "INSERT INTO graph.proposal_decision (id, case_id, actor, action, decided_at, brought_in, merges) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
            id,
            case_id,
            actor,
            action.as_str(),
            self.at,
            &Vec::from_iter(self.brought_in.iter().cloned()),
            &merges,
        )
        .execute(&mut *conn)
        .await?;
        let (ids, what): (Vec<i64>, Vec<(&str, bool)>) = self.decided.iter().unzip();
        let (roles, along): (Vec<String>, Vec<bool>) =
            what.into_iter().map(|(role, along)| (role.to_owned(), along)).unzip();
        sqlx::query!(
            "INSERT INTO graph.proposal_decision_statement (decision_id, statement_id, role, came_along) \
             SELECT $1, id, role, came_along \
             FROM unnest($2::bigint[], $3::varchar[], $4::boolean[]) AS n(id, role, came_along)",
            id,
            &ids,
            &roles,
            &along,
        )
        .execute(&mut *conn)
        .await?;
        for (statement_id, (instead_of, before)) in &self.stated {
            sqlx::query!(
                "INSERT INTO graph.proposal_decision_statement (decision_id, statement_id, role, instead_of, \
                 seen_at, prior_last_seen, prior_confidence, prior_import_only) \
                 SELECT $1, id, $3, $4, last_seen, $5, $6, $7 FROM graph.statement WHERE id = $2",
                id,
                statement_id,
                if before.is_some() { RESTATED } else { STATED },
                instead_of,
                before.as_ref().map(|b| b.last_seen),
                before.as_ref().map(|b| b.confidence),
                before.as_ref().map(|b| b.import_only),
            )
            .execute(&mut *conn)
            .await?;
        }
        Ok(id)
    }
}

// Deciding several at once

/// One proposal of a decision. The statements and edits are read for an acceptance only, as
/// [`proposals::accept`] reads them.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub proposal_id: String,
    pub statement_ids: Option<Vec<i64>>,
    pub edits: Vec<(i64, String)>,
}

/// A proposal a decision left as it was, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub proposal_id: String,
    pub detail: String,
}

/// Accept or reject proposals of a case as one decision, which one [`undo`] takes back. A proposal that
/// can't be decided is left open and named, and doesn't stop the others; when none can, the first reason
/// is the error.
pub async fn decide(
    conn: &mut PgConnection,
    case_id: &str,
    action: Action,
    choices: &[Choice],
    actor: &str,
) -> Result<(Decision, Vec<Refused>)> {
    lock_case(conn, case_id).await?;
    let mut record = Record::begin();
    let (mut refused, mut first) = (Vec::new(), None);
    for choice in in_order(conn, case_id, choices).await? {
        let pid = &choice.proposal_id;
        if came_along(conn, &record, pid).await? {
            // It was taken as the model proposed it. Only two proposals that link to each other get here
            // with a choice of the operator's; the others are decided before what links to them.
            if choice.statement_ids.is_some() || !choice.edits.is_empty() {
                let detail = "it came along with a link before your changes to it were read".to_owned();
                refused.push(Refused { proposal_id: pid.clone(), detail });
            }
            continue;
        }
        let mut savepoint = conn.begin().await?;
        let mut noted = record.clone();
        let done = match action {
            Action::Accept => {
                let ids = choice.statement_ids.as_deref();
                proposals::accept_one(&mut savepoint, &mut noted, case_id, pid, ids, &choice.edits, actor)
                    .await
                    .map(|_| ())
            }
            Action::Reject => {
                proposals::reject_one(&mut savepoint, &mut noted, case_id, pid, actor).await.map(|_| ())
            }
        };
        match done {
            Ok(()) => {
                savepoint.commit().await?;
                record = noted;
            }
            Err(GraphError::Refused { status, detail }) => {
                savepoint.rollback().await?;
                refused.push(Refused { proposal_id: pid.clone(), detail: detail.clone() });
                first.get_or_insert(GraphError::Refused { status, detail });
            }
            Err(err) => return Err(err),
        }
    }
    if record.decided.is_empty() {
        return Err(first.unwrap_or_else(|| GraphError::new(422, "choose the proposals to decide")));
    }
    let id = record.keep(conn, case_id, action, actor).await?;
    let decision =
        read(conn, case_id, Some(&id), 1).await?.pop().ok_or_else(|| GraphError::new(404, NOT_FOUND))?;
    Ok((decision, refused))
}

/// Each choice once, what a proposal links to before the proposal itself: an entity that comes along is
/// accepted as proposed, and the operator may have edited it.
async fn in_order<'a>(
    conn: &mut PgConnection,
    case_id: &str,
    choices: &'a [Choice],
) -> Result<Vec<&'a Choice>> {
    let at: HashMap<&str, usize> =
        choices.iter().enumerate().rev().map(|(i, c)| (c.proposal_id.as_str(), i)).collect();
    let mut links: HashMap<usize, Vec<usize>> = HashMap::new();
    for link in sqlx::query!(
        r#"SELECT run_id AS "run_id!", entity_id, value FROM graph.statement WHERE case_id = $1 AND origin = 'ai'
           AND ai_status = 'proposed' AND retracted_at IS NULL AND run_id IS NOT NULL AND prop_type = 'entity'
           ORDER BY id"#,
        case_id,
    )
    .fetch_all(&mut *conn)
    .await?
    {
        let from = at.get(proposal_id(&link.run_id, &link.entity_id).as_str());
        let to = at.get(proposal_id(&link.run_id, &link.value).as_str());
        if let (Some(from), Some(to)) = (from, to) {
            links.entry(*from).or_default().push(*to);
        }
    }
    let mut out = Vec::with_capacity(at.len());
    let mut seen = BTreeSet::new();
    for i in 0..choices.len() {
        // Depth first: an entry comes back, marked as done, after everything it links to.
        let mut stack = vec![(at[choices[i].proposal_id.as_str()], false)];
        while let Some((i, done)) = stack.pop() {
            if done {
                out.push(&choices[i]);
            } else if seen.insert(i) {
                stack.push((i, true));
                stack.extend(links.get(&i).into_iter().flatten().rev().map(|to| (*to, false)));
            }
        }
    }
    Ok(out)
}

/// Whether this decision has already accepted the proposal, because something linked to it.
async fn came_along(conn: &mut PgConnection, record: &Record, pid: &str) -> Result<bool> {
    let along: Vec<i64> = record.decided.iter().filter(|(_, (_, along))| *along).map(|(id, _)| *id).collect();
    let Ok((run_id, entity_id)) = split_id(pid) else { return Ok(false) };
    if along.is_empty() {
        return Ok(false);
    }
    Ok(sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM graph.statement
                          WHERE id = ANY($1::bigint[]) AND run_id = $2 AND entity_id = $3) AS "yes!""#,
        &along,
        run_id,
        entity_id,
    )
    .fetch_one(&mut *conn)
    .await?)
}

// Reads

/// A decision that stands.
#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    pub id: String,
    pub case_id: String,
    pub action: Action,
    pub actor: String,
    pub decided_at: OffsetDateTime,
    /// Entities merged because of it.
    pub merged: usize,
    /// Those that were chosen, then those that came along, each in the order proposed.
    pub proposals: Vec<Decided>,
}

/// A proposal as it was decided.
#[derive(Debug, Clone, PartialEq)]
pub struct Decided {
    /// Its statements have the state the decision gave them (`ai_status`).
    pub proposal: Proposal,
    /// Accepted because an accepted link names it.
    pub came_along: bool,
    /// The graph didn't show the entity before.
    pub brought_in: bool,
    /// The operator's value in place of a statement's, by the statement's id.
    pub edits: BTreeMap<i64, String>,
}

/// The case's decisions that stand, newest first.
pub async fn list(conn: &mut PgConnection, case_id: &str, limit: usize) -> Result<Vec<Decision>> {
    read(conn, case_id, None, limit).await
}

async fn read(
    conn: &mut PgConnection,
    case_id: &str,
    only: Option<&str>,
    limit: usize,
) -> Result<Vec<Decision>> {
    let rows = sqlx::query!(
        "SELECT id, action, actor, decided_at, brought_in, merges FROM graph.proposal_decision \
         WHERE case_id = $1 AND undone_at IS NULL AND ($2::varchar IS NULL OR id = $2) \
         ORDER BY decided_at DESC, id DESC LIMIT $3",
        case_id,
        only,
        i64::try_from(limit).unwrap_or(i64::MAX),
    )
    .fetch_all(&mut *conn)
    .await?;
    let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
    let links = sqlx::query!(
        "SELECT l.decision_id, l.statement_id, l.role, l.came_along, l.instead_of, st.value \
         FROM graph.proposal_decision_statement l JOIN graph.statement st ON st.id = l.statement_id \
         WHERE l.decision_id = ANY($1::varchar[])",
        &ids,
    )
    .fetch_all(&mut *conn)
    .await?;
    let ai: Vec<i64> = links.iter().filter(|l| l.instead_of.is_none()).map(|l| l.statement_id).collect();
    let statements = sqlx::query_as!(
        Statement,
        "SELECT id, key, entity_id, case_id, prop, prop_type, value, value_norm, lang, origin, adapter, run_id, \
         evidence_sha256, confidence, observed_at, first_seen, last_seen, ai_status, ai_meta, retracted_at \
         FROM graph.statement WHERE id = ANY($1::bigint[]) ORDER BY prop, id",
        &ai,
    )
    .fetch_all(&mut *conn)
    .await?;
    let named: BTreeSet<String> = statements
        .iter()
        .map(|st| st.entity_id.clone())
        .chain(statements.iter().filter(|st| st.prop_type == "entity").map(|st| st.value.clone()))
        .collect();
    let named = captions(conn, &Vec::from_iter(named)).await?;
    // The model's statement each replaces is part of one standing decision only.
    let edited: HashMap<i64, &String> =
        links.iter().filter_map(|l| Some((l.instead_of?, &l.value))).collect();

    let place: HashMap<&str, usize> = rows.iter().enumerate().map(|(i, r)| (r.id.as_str(), i)).collect();
    let decided: HashMap<i64, (usize, bool)> = links
        .iter()
        .filter(|l| l.instead_of.is_none())
        .map(|l| (l.statement_id, (place[l.decision_id.as_str()], l.came_along)))
        .collect();
    // By decision, then whether it came along, run and entity.
    let mut groups: BTreeMap<(usize, bool, String, String), Vec<Statement>> = BTreeMap::new();
    for st in statements {
        let Some((i, along)) = decided.get(&st.id) else { continue };
        let key = (*i, *along, st.run_id.clone().unwrap_or_default(), st.entity_id.clone());
        groups.entry(key).or_default().push(st);
    }
    let mut out: Vec<Decision> = rows
        .iter()
        .map(|r| Decision {
            id: r.id.clone(),
            case_id: case_id.to_owned(),
            action: Action::from_name(&r.action).unwrap_or(Action::Accept),
            actor: r.actor.clone(),
            decided_at: r.decided_at,
            merged: r.merges.len(),
            proposals: Vec::new(),
        })
        .collect();
    for ((i, came_along, run_id, entity_id), statements) in groups {
        let Some((entity, caption)) = named.get(&entity_id) else { continue };
        let Some(created_at) = statements.iter().map(|st| st.first_seen).min() else { continue };
        let mut targets: Vec<(String, String)> = Vec::new();
        for st in statements.iter().filter(|st| st.prop_type == "entity") {
            if !targets.iter().any(|(id, _)| *id == st.value) {
                let caption = named.get(&st.value).map_or(&st.value, |(_, caption)| caption);
                targets.push((st.value.clone(), caption.clone()));
            }
        }
        let edits =
            statements.iter().filter_map(|st| Some((st.id, (*edited.get(&st.id)?).clone()))).collect();
        out[i].proposals.push(Decided {
            brought_in: rows[i].brought_in.contains(&entity_id),
            came_along,
            edits,
            proposal: Proposal {
                id: proposal_id(&run_id, &entity_id),
                run_id,
                entity: entity.clone(),
                preview_caption: caption.clone(),
                adapter: statements.first().and_then(|st| st.adapter.clone()),
                created_at,
                statements,
                targets,
            },
        });
    }
    for decision in &mut out {
        let first = |d: &Decided| d.proposal.statements.iter().map(|st| st.id).min();
        decision.proposals.sort_by_key(|d| (d.came_along, first(d)));
    }
    Ok(out)
}

/// Entities by id with a caption each: from what is stated or still proposed about it, or, where all of
/// that was turned down, from what had been proposed.
async fn captions(conn: &mut PgConnection, ids: &[String]) -> Result<HashMap<String, (Entity, String)>> {
    let rows = sqlx::query!(
        r#"SELECT entity_id, prop, value, coalesce(ai_status = 'rejected', false) AS "rejected!"
           FROM graph.statement WHERE entity_id = ANY($1::varchar[]) AND retracted_at IS NULL ORDER BY id"#,
        ids,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut values: HashMap<(String, bool), Vec<(String, String)>> = HashMap::new();
    for row in rows {
        values.entry((row.entity_id, row.rejected)).or_default().push((row.prop, row.value));
    }
    let mut out = HashMap::new();
    for entity in entities_by_id(conn, ids).await? {
        let of = |rejected| values.get(&(entity.id.clone(), rejected));
        let values = of(false).or_else(|| of(true)).map_or(&[][..], Vec::as_slice);
        let caption = heimdall_ftm::caption(&entity.schema, values).unwrap_or_default();
        out.insert(entity.id.clone(), (entity, caption));
    }
    Ok(out)
}

// Undo

const NOT_FOUND: &str = "decision not found";

/// What an undo did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Undone {
    pub decision_id: String,
    /// The proposals that wait again.
    pub proposal_ids: Vec<String>,
    /// Merges taken back, less those that what is left still asks for.
    pub unmerged: usize,
}

/// One statement of a decision, as it is now.
struct Link {
    statement_id: i64,
    role: String,
    seen_at: Option<OffsetDateTime>,
    prior_last_seen: Option<OffsetDateTime>,
    prior_confidence: Option<f32>,
    prior_import_only: Option<bool>,
    entity_id: String,
    run_id: Option<String>,
    prop_type: String,
    value: String,
    last_seen: OffsetDateTime,
    ai_status: Option<String>,
    retracted_at: Option<OffsetDateTime>,
}

/// Take a decision back: its proposals wait again, the operator's edits, the entities it brought in and
/// the merges it caused are gone, and captions, edges and merge suggestions are what the rest says.
/// Refused (409) when it was undone already or something was built on it. A refusal comes after some of
/// the work is done, so the caller has to roll its transaction back.
pub async fn undo(conn: &mut PgConnection, decision_id: &str, actor: &str) -> Result<Undone> {
    let case_id =
        sqlx::query_scalar!("SELECT case_id FROM graph.proposal_decision WHERE id = $1", decision_id)
            .fetch_optional(&mut *conn)
            .await?
            .ok_or_else(|| GraphError::new(404, NOT_FOUND))?;
    lock_case(conn, &case_id).await?;
    let decision = sqlx::query!(
        "UPDATE graph.proposal_decision SET undone_at = $2, undone_by = $3 WHERE id = $1 AND undone_at IS NULL \
         RETURNING decided_at, brought_in, merges",
        decision_id,
        now(),
        actor,
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(|| GraphError::new(409, "this decision was already undone"))?;
    let since = decision.decided_at;
    let links = sqlx::query_as!(
        Link,
        "SELECT l.statement_id, l.role, l.seen_at, l.prior_last_seen, l.prior_confidence, l.prior_import_only, \
         st.entity_id, st.run_id, st.prop_type, st.value, st.last_seen, st.ai_status, st.retracted_at \
         FROM graph.proposal_decision_statement l JOIN graph.statement st ON st.id = l.statement_id \
         WHERE l.decision_id = $1 ORDER BY l.statement_id",
        decision_id,
    )
    .fetch_all(&mut *conn)
    .await?;
    let about: BTreeSet<String> = links.iter().map(|l| l.entity_id.clone()).collect();
    let about: Vec<String> = about.into_iter().collect();
    let roots = roots_of(conn, about.clone()).await?;
    let clusters = clusters_of(conn, roots.values().cloned()).await?;
    let mut touched: BTreeSet<String> = clusters.values().flatten().cloned().collect();
    touched.extend(about.iter().cloned());
    let touched: Vec<String> = touched.into_iter().collect();
    // As the operator knows them: an entity that goes has no caption of its own afterwards.
    let names: HashMap<String, String> = entities_by_id(conn, &Vec::from_iter(roots.values().cloned()))
        .await?
        .into_iter()
        .map(|e| (e.id, e.caption))
        .collect();
    let name =
        |id: &str| roots.get(id).and_then(|root| names.get(root)).cloned().unwrap_or_else(|| id.into());

    let gone = links.iter().find(|l| {
        l.role != REJECTED && l.retracted_at.is_some()
            || l.role == ACCEPTED && l.ai_status.as_deref() != Some(ACCEPTED)
    });
    if let Some(gone) = gone {
        let what =
            if gone.prop_type == "entity" { "a link".to_owned() } else { format!("“{}”", gone.value) };
        return Err(GraphError::new(
            409,
            format!(
                "{what} of {} was taken back or split off since, so this decision can't be undone any more",
                name(&gone.entity_id)
            ),
        ));
    }
    // Nothing rests on what was only turned down.
    if links.iter().any(|l| l.role != REJECTED) {
        refuse_merged_since(conn, &touched, &decision.merges, since).await?;
    }
    let about_now: BTreeSet<String> = about.iter().cloned().collect();
    let shown_before = live_entities(conn, &about_now).await?;

    let reopened: Vec<i64> = links
        .iter()
        .filter(|l| [ACCEPTED, REJECTED].contains(&l.role.as_str()) && l.retracted_at.is_none())
        .map(|l| l.statement_id)
        .collect();
    sqlx::query!(
        "UPDATE graph.statement SET ai_status = 'proposed', decided_at = NULL WHERE id = ANY($1::bigint[])",
        &reopened,
    )
    .execute(&mut *conn)
    .await?;
    let mut withdrawn = 0;
    for link in links.iter().filter(|l| [STATED, RESTATED].contains(&l.role.as_str())) {
        withdrawn += usize::from(withdraw(conn, decision_id, link).await?);
    }

    let merges = sqlx::query_as!(
        MergeLog,
        "SELECT id, case_id, kept_id, merged_id, actor, reason, suggestion_id, ts, undone_at \
         FROM graph.merge_log WHERE id = ANY($1::varchar[]) AND undone_at IS NULL ORDER BY ts, id",
        &decision.merges,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut entries =
        unmerge(conn, &case_id, actor, ("decision_id", decision_id), &Vec::from_iter(&merges)).await?;
    recompute_fingerprints(conn, &about).await?;
    for id in &touched {
        recompute_schema(conn, id).await?;
    }
    // What came apart may still be one by what others say.
    let live = stated(conn, &touched).await?;
    let resolved = resolve_many(conn, &case_id, &live, None).await?;
    let unmerged = merges.len().saturating_sub(resolved.merged);
    entries.extend(resolved.audit);
    let now_roots: BTreeSet<String> = roots_of(conn, touched.clone()).await?.into_values().collect();
    let mut stale = now_roots.clone();
    stale.extend(referrers(conn, &touched).await?);
    refresh_roots(conn, &Vec::from_iter(stale)).await?;
    let mut reviewed: BTreeSet<String> = touched.iter().cloned().chain(now_roots).collect();
    reviewed.extend(accounts_linked(conn, &about).await?);
    review_suggestions(conn, &case_id, &Vec::from_iter(reviewed)).await?;

    let shown = live_entities(conn, &about_now).await?;
    for id in &shown_before {
        if !shown.contains(id) {
            refuse_built_on(conn, &case_id, id, &name(id), since).await?;
        } else if decision.brought_in.contains(id) {
            refuse_said_since(conn, id, &name(id)).await?;
        }
    }

    let proposal_ids: BTreeSet<String> = links
        .iter()
        .filter(|l| reopened.contains(&l.statement_id))
        .filter_map(|l| Some(proposal_id(l.run_id.as_deref()?, &l.entity_id)))
        .collect();
    for entry in entries {
        audit::append(conn, entry).await?;
    }
    let entry =
        Entry::new(actor, "ai_proposal.undo").case(&case_id).subject("proposal_decision", decision_id);
    audit::append(
        conn,
        entry.details(obj(json!({
            "reopened": reopened.len(),
            "withdrawn": withdrawn,
            "unmerged": unmerged,
            "entities": about,
        }))),
    )
    .await?;
    Ok(Undone {
        decision_id: decision_id.to_owned(),
        proposal_ids: proposal_ids.into_iter().collect(),
        unmerged,
    })
}

/// Take back what an edit did to one of the operator's statements. Returns whether it is gone.
async fn withdraw(conn: &mut PgConnection, decision_id: &str, link: &Link) -> Result<bool> {
    // A later decision came to the same value. It then holds it in this one's place, so that undoing
    // both, in whichever order, leaves what was there before. Not when somebody else said it between the
    // two: the later one then goes back to their word.
    let handed_on = sqlx::query!(
        "UPDATE graph.proposal_decision_statement n \
         SET role = $3, prior_last_seen = $4, prior_confidence = $5, prior_import_only = $6 \
         WHERE n.statement_id = $1 AND n.prior_last_seen = $7 AND n.decision_id = ( \
             SELECT d.id FROM graph.proposal_decision_statement x JOIN graph.proposal_decision d ON d.id = x.decision_id \
             WHERE x.statement_id = $1 AND x.role = 'restated' AND d.undone_at IS NULL \
               AND d.decided_at > (SELECT decided_at FROM graph.proposal_decision WHERE id = $2) \
             ORDER BY d.decided_at, d.id LIMIT 1)",
        link.statement_id,
        decision_id,
        link.role,
        link.prior_last_seen,
        link.prior_confidence,
        link.prior_import_only,
        link.seen_at,
    )
    .execute(&mut *conn)
    .await?;
    // Said again since by somebody: it is theirs too.
    if handed_on.rows_affected() > 0 || link.seen_at != Some(link.last_seen) {
        return Ok(false);
    }
    if link.role == STATED {
        sqlx::query!("UPDATE graph.statement SET retracted_at = $2 WHERE id = $1", link.statement_id, now())
            .execute(&mut *conn)
            .await?;
        return Ok(true);
    }
    // One that only an import stated goes with the import, which may have been undone meanwhile.
    let gone = sqlx::query_scalar!(
        r#"UPDATE graph.statement st SET last_seen = $2, confidence = $3, import_only = $4,
             retracted_at = CASE WHEN $4 AND NOT EXISTS (
                 SELECT 1 FROM graph.import_statement l JOIN graph.import i ON i.id = l.import_id
                 WHERE l.statement_id = st.id AND i.undone_at IS NULL) THEN $5::timestamptz END
           WHERE id = $1 RETURNING retracted_at IS NOT NULL AS "gone!""#,
        link.statement_id,
        link.prior_last_seen,
        link.prior_confidence,
        link.prior_import_only,
        now(),
    )
    .fetch_one(&mut *conn)
    .await?;
    Ok(gone)
}

/// Those of `ids` about which something is stated.
async fn stated(conn: &mut PgConnection, ids: &[String]) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar!(
        "SELECT DISTINCT entity_id FROM graph.statement WHERE entity_id = ANY($1::varchar[]) \
         AND retracted_at IS NULL AND (ai_status IS NULL OR ai_status = 'accepted') ORDER BY entity_id",
        ids,
    )
    .fetch_all(&mut *conn)
    .await?)
}

/// A merge since rests on what the entities stated then, and says that they are one with all of it.
async fn refuse_merged_since(
    conn: &mut PgConnection,
    touched: &[String],
    own: &[String],
    since: OffsetDateTime,
) -> Result<()> {
    let merge = sqlx::query!(
        "SELECT k.caption AS kept, m.caption AS merged \
         FROM graph.merge_log l JOIN graph.entity k ON k.id = l.kept_id JOIN graph.entity m ON m.id = l.merged_id \
         WHERE l.merged_id = ANY($1::varchar[]) AND l.undone_at IS NULL AND l.ts >= $2 \
           AND NOT l.id = ANY($3::varchar[]) ORDER BY l.ts DESC, l.id DESC LIMIT 1",
        touched,
        since,
        own,
    )
    .fetch_optional(&mut *conn)
    .await?;
    match merge {
        None => Ok(()),
        Some(m) => Err(GraphError::new(
            409,
            format!("{} was merged into {} since; undo that merge first", m.merged, m.kept),
        )),
    }
}

/// The graph would no longer show this entity. Refuse if something that came since names it.
async fn refuse_built_on(
    conn: &mut PgConnection,
    case_id: &str,
    entity_id: &str,
    name: &str,
    since: OffsetDateTime,
) -> Result<()> {
    let root = root_of(conn, entity_id).await?;
    let ids = cluster_of(conn, &root).await?;
    let link = sqlx::query_scalar!(
        "SELECT entity_id FROM graph.statement WHERE prop_type = 'entity' AND value = ANY($1::text[]) \
         AND NOT entity_id = ANY($1::varchar[]) AND retracted_at IS NULL \
         AND (ai_status IS NULL OR ai_status = 'accepted') AND greatest(first_seen, decided_at) >= $2 \
         ORDER BY id LIMIT 1",
        &ids as &[String],
        since,
    )
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(holder) = link {
        let root = root_of(conn, &holder).await?;
        let holder = get_entity_row(conn, &root).await?.map_or(holder, |e| {
            // A relationship's caption is its type already.
            if e.caption.is_empty() { e.schema } else { e.caption }
        });
        return Err(GraphError::new(409, format!("{holder} links to {name} since; take that back first")));
    }
    let note = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM core.note WHERE entity_id = ANY($1::varchar[]) AND created_at >= $2) AS "yes!""#,
        &ids as &[String],
        since,
    )
    .fetch_one(&mut *conn)
    .await?;
    if note {
        return Err(GraphError::new(409, format!("a note was written about {name} since; delete it first")));
    }
    let word = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM graph.same_as WHERE withdrawn_at IS NULL AND decided_at >= $2
             AND (entity_a = ANY($1::varchar[]) OR entity_b = ANY($1::varchar[]))) AS "yes!""#,
        &ids as &[String],
        since,
    )
    .fetch_one(&mut *conn)
    .await?;
    if word {
        return Err(GraphError::new(
            409,
            format!(
                "you said since whether {name} is the same as something in another case; withdraw that first"
            ),
        ));
    }
    let dossier = sqlx::query_scalar!(
        "SELECT d.title FROM core.dossier d JOIN core.dossier_block b ON b.dossier_id = d.id \
         WHERE d.case_id = $1 AND b.placed_at >= $3 AND EXISTS (SELECT 1 FROM unnest($2::varchar[]) AS e(id) \
             WHERE jsonb_path_exists(b.block, '$.** ? (@ == $id)', jsonb_build_object('id', e.id))) \
         ORDER BY b.placed_at LIMIT 1",
        case_id,
        &ids as &[String],
        since,
    )
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(title) = dossier {
        return Err(GraphError::new(
            409,
            format!("{name} was put into the dossier “{title}” since; take that block out first"),
        ));
    }
    Ok(())
}

/// The decision brought this entity in, and without it the graph shows the entity still: more was said
/// about it.
async fn refuse_said_since(conn: &mut PgConnection, entity_id: &str, name: &str) -> Result<()> {
    let root = root_of(conn, entity_id).await?;
    let ids = cluster_of(conn, &root).await?;
    let more = sqlx::query!(
        "SELECT prop, prop_type, value FROM graph.statement WHERE entity_id = ANY($1::varchar[]) \
         AND retracted_at IS NULL AND (ai_status IS NULL OR ai_status = 'accepted') ORDER BY id LIMIT 1",
        &ids as &[String],
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(more) = more else { return Ok(()) };
    let what =
        if more.prop_type == "entity" { more.prop } else { format!("{} “{}”", more.prop, more.value) };
    Err(GraphError::new(409, format!("{name} was given more since ({what}); take that back first")))
}
