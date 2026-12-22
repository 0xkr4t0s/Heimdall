//! The operator's marks on a place (UI-008, 13 §11.3, card V4b): for each clue the place is judged on,
//! whether it looks the same in the picture it was compared with, and where it is in both pictures.
//!
//! A mark is saved as it is made and is the operator's working state until the place is confirmed;
//! the verification bundle then lists the marks ([`crate::bundle`]) and they no longer change. Marks
//! aren't in the trail, which the agent reads, and the solver doesn't see them.

use std::collections::BTreeMap;

use heimdall_geoint_types::{CandidateView, ClueView, PyDateTime};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::picture::Region;
use crate::service::{self, GeointError, Investigation, Result, Writer};

/// What the operator can say about a clue. "Can't tell" is a full answer (ADR-0052).
pub const VERDICTS: [&str; 3] = ["same", "different", "cant_tell"];
/// More pictures than anyone compares one clue in.
pub const MAX_REGIONS: usize = 100;

/// All the operator has marked for one clue of a place; saving it replaces what was there.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct MarkIn {
    /// One of [`VERDICTS`]; none: not judged (yet, or any more).
    #[serde(default)]
    pub verdict: Option<String>,
    /// The picture the clue was compared with; none beside a verdict: judged without one.
    #[serde(default)]
    pub reference_sha256: Option<String>,
    /// Where the clue is, by picture.
    #[serde(default)]
    pub regions: BTreeMap<String, Region>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MarkView {
    pub candidate_id: String,
    pub clue_id: String,
    pub verdict: Option<String>,
    pub reference_sha256: Option<String>,
    pub regions: BTreeMap<String, Region>,
    /// When the verdict was given.
    pub marked_at: Option<PyDateTime>,
    pub updated_at: PyDateTime,
}

struct MarkRecord {
    candidate_id: String,
    clue_id: String,
    verdict: Option<String>,
    reference_sha256: Option<String>,
    regions: Value,
    marked_at: Option<OffsetDateTime>,
    updated_at: OffsetDateTime,
}

impl TryFrom<MarkRecord> for MarkView {
    type Error = GeointError;

    fn try_from(r: MarkRecord) -> Result<Self> {
        Ok(Self {
            candidate_id: r.candidate_id,
            clue_id: r.clue_id,
            verdict: r.verdict,
            reference_sha256: r.reference_sha256,
            regions: serde_json::from_value(r.regions)
                .map_err(|e| GeointError::Internal(format!("check_mark.regions: {e}")))?,
            marked_at: r.marked_at.map(PyDateTime::from_offset),
            updated_at: PyDateTime::from_offset(r.updated_at),
        })
    }
}

/// The clues a place is judged on: every one it rests on or that speaks against it, except those the
/// operator rejected. `clues` are the investigation's, whose order is kept.
pub fn place_clues<'a>(cand: &CandidateView, clues: &'a [ClueView]) -> Vec<&'a ClueView> {
    clues
        .iter()
        .filter(|c| {
            c.status != "rejected" && (cand.supports.contains(&c.id) || cand.contradicts.contains(&c.id))
        })
        .collect()
}

/// What is marked on a candidate, by clue id. 404 when there is no such candidate.
pub async fn list_marks(conn: &mut PgConnection, candidate_id: &str) -> Result<Vec<MarkView>> {
    service::candidate(conn, candidate_id).await?;
    marks_of(conn, candidate_id).await
}

pub(crate) async fn marks_of(conn: &mut PgConnection, candidate_id: &str) -> Result<Vec<MarkView>> {
    sqlx::query_as!(
        MarkRecord,
        "SELECT candidate_id, clue_id, verdict, reference_sha256, regions, marked_at, updated_at
         FROM geoint.check_mark WHERE candidate_id = $1 ORDER BY clue_id",
        candidate_id
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(MarkView::try_from)
    .collect()
}

/// Every picture named must be evidence of the case. One deleted since is still taken: the clue was
/// compared with it.
async fn check_pictures(conn: &mut PgConnection, inv: &Investigation, mark: &MarkIn) -> Result<()> {
    if mark.reference_sha256.as_deref() == Some(inv.subject_sha256.as_str()) {
        return Err(GeointError::new(422, "the reference is the subject itself"));
    }
    let named: Vec<String> = mark.reference_sha256.iter().chain(mark.regions.keys()).cloned().collect();
    let known = sqlx::query_scalar!(
        "SELECT sha256 FROM evidence.item WHERE case_id = $1 AND sha256 = ANY($2)",
        inv.case_id,
        &named
    )
    .fetch_all(&mut *conn)
    .await?;
    match named.iter().find(|sha256| !known.contains(sha256)) {
        Some(sha256) => Err(GeointError::new(422, format!("{sha256} is not evidence of this case"))),
        None => Ok(()),
    }
}

/// Saves what the operator marked for one clue of a candidate. The verdict and what it was given
/// against are audited when they change; a region alone isn't.
pub async fn save_mark(
    conn: &mut PgConnection,
    candidate_id: &str,
    clue_id: &str,
    mark: &MarkIn,
) -> Result<MarkView> {
    // The lock keeps a mark from changing while the bundle that lists it is made.
    let (inv, cand) = service::confirmable(conn, candidate_id, true).await?;
    if !cand.supports.iter().chain(&cand.contradicts).any(|id| id == clue_id) {
        return Err(GeointError::new(404, "the candidate has no such clue"));
    }
    check_pictures(conn, &inv, mark).await?;
    let before = sqlx::query!(
        "SELECT verdict, reference_sha256, marked_at FROM geoint.check_mark
         WHERE candidate_id = $1 AND clue_id = $2",
        candidate_id,
        clue_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    let (was, against, marked_at) =
        before.map_or((None, None, None), |r| (r.verdict, r.reference_sha256, r.marked_at));
    let judged = mark.verdict != was || (was.is_some() && mark.reference_sha256 != against);
    let at = service::now();
    let marked_at = if judged { mark.verdict.as_ref().map(|_| at) } else { marked_at };
    let saved = sqlx::query_as!(
        MarkRecord,
        "INSERT INTO geoint.check_mark
             (candidate_id, clue_id, verdict, reference_sha256, regions, marked_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         ON CONFLICT (candidate_id, clue_id) DO UPDATE SET
             verdict = EXCLUDED.verdict, reference_sha256 = EXCLUDED.reference_sha256,
             regions = EXCLUDED.regions, marked_at = EXCLUDED.marked_at, updated_at = EXCLUDED.updated_at
         RETURNING candidate_id, clue_id, verdict, reference_sha256, regions, marked_at, updated_at",
        candidate_id,
        clue_id,
        mark.verdict,
        mark.reference_sha256,
        json!(mark.regions),
        marked_at,
        at,
    )
    .fetch_one(&mut *conn)
    .await?;
    if judged {
        service::audit_entry(
            conn,
            &Writer::operator(),
            "geoint.candidate.mark",
            &inv,
            ("candidate", candidate_id),
            vec![
                ("clue_id", json!(clue_id)),
                ("verdict", json!(mark.verdict)),
                ("reference_sha256", json!(mark.reference_sha256)),
            ],
        )
        .await?;
    }
    saved.try_into()
}
