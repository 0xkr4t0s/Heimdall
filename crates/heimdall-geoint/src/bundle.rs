//! The verification bundle (13 §7.1, 05 §2 rule 9; GEO-012): what a confirmed location rests on, captured
//! and hashed in the transaction that confirms it.
//!
//! Its parts are evidence items like any other: the region of the subject the operator compared, the
//! reference it was compared with (evidence already), the two side by side, and the investigation as
//! it stood, with every step of its trail. A manifest lists them with their hashes, and what the
//! operator marked for each clue of the place ([`crate::check`]); the `HdGeolocation` cites the
//! manifest, whose hash identifies the bundle.

use std::io::Read;

use heimdall_evidence::service::{EvidenceItem, Provenance, capture_bytes, get_item};
use heimdall_evidence::{EvidenceError, FilesystemBlobStore};
use heimdall_geoint_types::{CandidateView, ClueView, PyDateTime};
use heimdall_graph::routes::output::to_json;
use heimdall_store::Database;
use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::check::{self, MarkView};
use crate::picture::{Picture, PixelBox, Region, side_by_side};
use crate::service::{self, Confirmation, GeointError, Investigation, OPERATOR, Result};

/// The manifest's `type`, by which a reader (the case export, W1.1) knows a bundle.
pub const MANIFEST_TYPE: &str = "geolocation_verification";
/// Raised when the manifest's shape changes in a way a reader has to know about. 2 added `marks`;
/// everything version 1 has is as it was. `subject_frame` came later without a new version: it is
/// null for anything but a video, and a reader that doesn't know it loses nothing it had.
pub const MANIFEST_VERSION: i64 = 2;
/// What the parts' `transform` names as the tool.
const TOOL: &str = "heimdall-geoint";

/// What the operator confirms a candidate with.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BundleRequest {
    pub accuracy_m: Option<f64>,
    pub label: Option<String>,
    /// Of a video, the frame that was compared: it stands for the subject wherever a picture is needed.
    pub subject_frame_sha256: Option<String>,
    /// The part of the subject, or of its frame, that was compared; none: the whole picture.
    pub subject_box: Option<Region>,
    /// What it was compared with: any live evidence of the case but the subject.
    pub reference_sha256: Option<String>,
    /// The part of the reference that shows it; none: the whole picture.
    pub reference_box: Option<Region>,
    /// Why the operator is convinced, in their words.
    pub note: String,
}

/// One item of a bundle: `subject_crop`, `reference`, `side_by_side` or `trail`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Part {
    pub role: &'static str,
    pub sha256: String,
    pub mime: String,
    pub size: i64,
}

/// A part the bundle could have had, and why it has none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LeftOut {
    pub role: &'static str,
    pub why: String,
}

/// A bundle as captured. `sha256` is the manifest's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Bundle {
    pub sha256: String,
    pub parts: Vec<Part>,
    pub left_out: Vec<LeftOut>,
}

fn failed(err: EvidenceError) -> GeointError {
    GeointError::Internal(err.to_string())
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn is_picture(item: &EvidenceItem) -> bool {
    item.mime.starts_with("image/")
}

/// The live item `sha256` of the case, or 422 naming `what`.
async fn live(conn: &mut PgConnection, case_id: &str, sha256: &str, what: &str) -> Result<EvidenceItem> {
    get_item(conn, sha256, case_id)
        .await
        .map_err(failed)?
        .filter(|item| item.deleted_at.is_none())
        .ok_or_else(|| GeointError::new(422, format!("{what} {sha256} is not live evidence of this case")))
}

/// The file of an item, whose bytes must still be the ones that were captured.
fn read_blob(store: &FilesystemBlobStore, sha256: &str, what: &str) -> Result<Vec<u8>> {
    let mut raw = Vec::new();
    store
        .open(sha256)
        .map_err(|e| e.to_string())
        .and_then(|mut file| file.read_to_end(&mut raw).map_err(|e| e.to_string()))
        .map_err(|e| GeointError::new(409, format!("the {what}'s file can't be read: {e}")))?;
    if hex::encode(Sha256::digest(&raw)) != sha256 {
        return Err(GeointError::new(
            409,
            format!("the {what}'s file no longer has the hash it was captured with; verify the evidence"),
        ));
    }
    Ok(raw)
}

/// The pictures drawn for a bundle, before anything is stored.
#[derive(Default)]
struct Drawn {
    crop: Option<(PixelBox, Vec<u8>)>,
    reference_box: Option<PixelBox>,
    side_by_side: Option<Vec<u8>>,
    left_out: Vec<LeftOut>,
}

/// Cuts and compares the pictures. A region that was asked for must be cut; a comparison that can't
/// be drawn is left out with the reason.
fn draw(
    store: &FilesystemBlobStore,
    subject: &EvidenceItem,
    reference: Option<&EvidenceItem>,
    req: &BundleRequest,
) -> Result<Drawn> {
    let mut out = Drawn::default();
    let compare = |why: String| LeftOut { role: "side_by_side", why };
    let unusable =
        |what: &str, why: String| GeointError::new(422, format!("the {what} has no region: {why}"));

    if req.subject_box.is_some() && !is_picture(subject) {
        return Err(unusable("subject", format!("it is {}, not a picture", subject.mime)));
    }
    if let (Some(_), Some(item)) = (req.reference_box, reference)
        && !is_picture(item)
    {
        return Err(unusable("reference", format!("it is {}, not a picture", item.mime)));
    }
    let comparable = match reference {
        None => {
            out.left_out.push(LeftOut { role: "reference", why: "no reference was chosen".to_owned() });
            out.left_out.push(compare("there is no reference to compare with".to_owned()));
            false
        }
        Some(item) if !is_picture(item) => {
            out.left_out.push(compare(format!("the reference is {}, not a picture", item.mime)));
            false
        }
        Some(_) if !is_picture(subject) => {
            out.left_out.push(compare(format!("the subject is {}, not a picture", subject.mime)));
            false
        }
        Some(_) => true,
    };
    if req.subject_box.is_none() {
        let why = "no region of the subject was marked";
        out.left_out.insert(0, LeftOut { role: "subject_crop", why: why.to_owned() });
    }
    if req.subject_box.is_none() && !comparable {
        return Ok(out);
    }

    let mut left = match Picture::open(&read_blob(store, &subject.sha256, "subject")?) {
        Ok(picture) => Some(picture),
        Err(why) if req.subject_box.is_some() => return Err(unusable("subject", why)),
        Err(why) => {
            out.left_out.push(compare(format!("the subject can't be shown: {why}")));
            None
        }
    };
    if let (Some(region), Some(picture)) = (&req.subject_box, &left) {
        let at = picture.pixels(region);
        let cut = picture.crop(at);
        out.crop = Some((at, cut.png().map_err(GeointError::Internal)?));
        left = Some(cut);
    }
    let (Some(left), Some(item), true) = (left, reference, comparable) else { return Ok(out) };
    let right = match Picture::open(&read_blob(store, &item.sha256, "reference")?) {
        Ok(picture) => picture,
        Err(why) if req.reference_box.is_some() => return Err(unusable("reference", why)),
        Err(why) => {
            out.left_out.push(compare(format!("the reference can't be shown: {why}")));
            return Ok(out);
        }
    };
    let right = match &req.reference_box {
        Some(region) => {
            let at = right.pixels(region);
            out.reference_box = Some(at);
            right.crop(at)
        }
        None => right,
    };
    out.side_by_side = Some(side_by_side(&left, &right).map_err(GeointError::Internal)?);
    Ok(out)
}

fn box_json(at: Option<PixelBox>) -> Value {
    at.map_or(Value::Null, |b| json!({"x": b.x, "y": b.y, "width": b.width, "height": b.height}))
}

/// Captures parts as evidence derived from the subject (or, pictures, from the frame of a video).
#[derive(Clone, Copy)]
struct Capture<'a> {
    store: &'a FilesystemBlobStore,
    case_id: &'a str,
    subject_sha256: &'a str,
    investigation_id: &'a str,
    candidate_id: &'a str,
}

impl Capture<'_> {
    async fn part(
        &self,
        conn: &mut PgConnection,
        role: &'static str,
        name: &str,
        data: Vec<u8>,
        transform: Value,
    ) -> Result<Part> {
        let mut map = object(json!({
            "tool": TOOL,
            "tool_version": env!("CARGO_PKG_VERSION"),
            "investigation_id": self.investigation_id,
            "candidate_id": self.candidate_id,
        }));
        map.extend(object(transform));
        let mut provenance = Provenance::derived(OPERATOR, self.subject_sha256, map);
        provenance.original_name = Some(name.to_owned());
        let item = capture_bytes(conn, self.store, self.case_id, data, &provenance).await.map_err(failed)?;
        Ok(Part {
            role,
            sha256: item.sha256.to_string(),
            mime: item.mime,
            size: i64::try_from(item.size).unwrap_or(i64::MAX),
        })
    }
}

/// How an item came to be, for the manifest: enough to judge it without the database.
fn origin(item: &EvidenceItem) -> Map<String, Value> {
    object(json!({
        "sha256": item.sha256,
        "mime": item.mime,
        "size": item.size,
        "name": item.original_name,
        "origin": item.origin,
        "source_url": item.source_url,
        "captured_at": PyDateTime::from_offset(item.captured_at),
        "adapter": item.adapter,
        "adapter_version": item.adapter_version,
        "derived_from": item.derived_from_sha256,
        "transform": item.transform,
    }))
}

fn part_json(part: &Part, more: Value) -> Value {
    let mut map = object(more);
    map.insert("role".to_owned(), json!(part.role));
    map.insert("sha256".to_owned(), json!(part.sha256));
    map.insert("mime".to_owned(), json!(part.mime));
    map.insert("size".to_owned(), json!(part.size));
    Value::Object(map)
}

/// What the operator marked, clue by clue, for the manifest: every clue the place is judged on, in the
/// investigation's order. 409 while one isn't marked (UI-008).
async fn marks_json(
    conn: &mut PgConnection,
    inv: &Investigation,
    cand: &CandidateView,
    clues: &[ClueView],
) -> Result<Vec<Value>> {
    let clues = check::place_clues(cand, clues);
    let marks = check::marks_of(conn, &cand.id).await?;
    let marked: Vec<(&ClueView, &MarkView, &str)> = clues
        .iter()
        .filter_map(|clue| {
            let mark = marks.iter().find(|m| m.clue_id == clue.id)?;
            Some((*clue, mark, mark.verdict.as_deref()?))
        })
        .collect();
    let left = clues.len() - marked.len();
    if left > 0 {
        let what = if left == 1 { "clue isn't" } else { "clues aren't" };
        return Err(GeointError::new(
            409,
            format!("{left} {what} marked yet; mark each one as same, different or can't tell first"),
        ));
    }
    let mut out = Vec::new();
    for (clue, mark, verdict) in marked {
        // A clue read from a frame is compared on that frame.
        let picture = clue.frame_sha256.as_ref().unwrap_or(&inv.subject_sha256);
        let drawn = mark.regions.get(picture).map(|r| r.to_vec());
        let reference = match &mark.reference_sha256 {
            Some(sha256) => {
                let item = get_item(conn, sha256, &inv.case_id).await.map_err(failed)?;
                json!({
                    "sha256": sha256,
                    "name": item.and_then(|i| i.original_name),
                    "region": mark.regions.get(sha256),
                })
            }
            None => Value::Null,
        };
        out.push(json!({
            "clue_id": clue.id,
            "type": clue.clue_type,
            "summary": clue.summary,
            "origin": clue.origin,
            "side": if cand.supports.contains(&clue.id) { "supports" } else { "contradicts" },
            "verdict": verdict,
            "marked_at": mark.marked_at,
            "subject": {"sha256": picture, "region": drawn.or_else(|| clue.bbox.clone())},
            "reference": reference,
        }));
    }
    Ok(out)
}

/// Builds the candidate's verification bundle and confirms the candidate citing it, in one
/// transaction: either the location is in the graph with its bundle, or nothing happened (files
/// already written stay in the store unreferenced, as after any capture that is rolled back). The
/// pictures are drawn before the investigation is locked.
pub async fn confirm_with_bundle(
    db: &Database,
    store: &FilesystemBlobStore,
    candidate_id: &str,
    req: &BundleRequest,
) -> Result<(CandidateView, Bundle)> {
    let (subject, frame, reference) = {
        let mut conn = db.acquire().await?;
        let (inv, _) = service::confirmable(&mut conn, candidate_id, false).await?;
        if inv.goal.is_some() {
            return Err(GeointError::new(
                409,
                "the investigation has no picture to compare; confirm without a bundle",
            ));
        }
        if req.reference_sha256.as_deref() == Some(inv.subject_sha256.as_str()) {
            return Err(GeointError::new(422, "the reference is the subject itself"));
        }
        if req.reference_sha256.is_none() && req.reference_box.is_some() {
            return Err(GeointError::new(422, "a region of the reference needs a reference"));
        }
        let subject = live(&mut conn, &inv.case_id, &inv.subject_sha256, "subject").await?;
        let frame = match &req.subject_frame_sha256 {
            Some(sha256) => {
                let frame = live(&mut conn, &inv.case_id, sha256, "frame").await?;
                let of_it = frame.derived_from_sha256.as_deref() == Some(&*subject.sha256);
                if !subject.mime.starts_with("video/") || !is_picture(&frame) || !of_it {
                    return Err(GeointError::new(422, format!("{sha256} is not a frame of the subject")));
                }
                Some(frame)
            }
            None => None,
        };
        if req.reference_sha256.is_some() && req.reference_sha256 == req.subject_frame_sha256 {
            return Err(GeointError::new(422, "the reference is the subject itself"));
        }
        let reference = match &req.reference_sha256 {
            Some(sha256) => Some(live(&mut conn, &inv.case_id, sha256, "reference").await?),
            None => None,
        };
        (subject, frame, reference)
    };
    // What the pictures are cut from.
    let shown = frame.clone().unwrap_or_else(|| subject.clone());
    let drawn = {
        let (store, subject, reference, req) = (store.clone(), shown.clone(), reference.clone(), req.clone());
        tokio::task::spawn_blocking(move || draw(&store, &subject, reference.as_ref(), &req))
            .await
            .map_err(|e| GeointError::Internal(e.to_string()))??
    };

    let mut tx = db.begin().await?;
    let conn: &mut PgConnection = &mut tx;
    let (inv, cand) = service::confirmable(conn, candidate_id, true).await?;
    if let Some(item) = &frame {
        live(conn, &inv.case_id, &item.sha256, "frame").await?;
    }
    if let Some(item) = &reference {
        // It may have been deleted while the pictures were drawn.
        live(conn, &inv.case_id, &item.sha256, "reference").await?;
    }
    let clues = service::clues_of(conn, &inv.id).await?;
    let marks = marks_json(conn, &inv, &cand, &clues).await?;
    let capture = Capture {
        store,
        case_id: &inv.case_id,
        subject_sha256: &subject.sha256,
        investigation_id: &inv.id,
        candidate_id,
    };
    let from_picture = Capture { subject_sha256: &shown.sha256, ..capture };
    let mut parts = Vec::new();
    let mut listed = Vec::new();
    if let Some((at, png)) = drawn.crop {
        let how = json!({"op": "crop", "box": box_json(Some(at))});
        let part = from_picture.part(conn, "subject_crop", "subject_crop.png", png, how).await?;
        listed.push(part_json(&part, json!({"box": box_json(Some(at))})));
        parts.push(part);
    }
    if let Some(item) = &reference {
        let part =
            Part { role: "reference", sha256: item.sha256.clone(), mime: item.mime.clone(), size: item.size };
        listed.push(part_json(&part, Value::Object(origin(item))));
        parts.push(part);
    }
    if let (Some(png), Some(item)) = (drawn.side_by_side, &reference) {
        let left = parts.iter().find(|p| p.role == "subject_crop").map_or(&shown.sha256, |p| &p.sha256);
        let sides = json!({
            "left": {"sha256": left},
            "right": {"sha256": item.sha256, "box": box_json(drawn.reference_box)},
        });
        let mut transform = object(sides.clone());
        transform.insert("op".to_owned(), json!("side_by_side"));
        let part = from_picture
            .part(conn, "side_by_side", "side_by_side.png", png, Value::Object(transform))
            .await?;
        listed.push(part_json(&part, sides));
        parts.push(part);
    }
    // The investigation as it stands, every step of it: what `GET /geoint/investigations/{id}` answers.
    let state = service::read_state(conn, &inv.id, None, i64::MAX).await?;
    let steps = json!({"steps": state.steps_total});
    let trail = to_json(&state).map_err(|e| GeointError::Internal(e.to_string()))?;
    let mut transform = object(steps.clone());
    transform.insert("op".to_owned(), json!("geolocation_trail"));
    let part = capture.part(conn, "trail", "trail.json", trail, Value::Object(transform)).await?;
    listed.push(part_json(&part, steps));
    parts.push(part);

    // The challenge pass's newest verdict on this candidate (GEO-024), so a reader sees what spoke
    // against it without opening the trail.
    let challenge = state.steps.iter().rev().map(|s| &s.payload).find(|p| {
        p.get("event").is_some_and(|e| e == "challenge")
            && p.get("candidate_id").is_some_and(|id| *id == cand.id)
            && !p.contains_key("error")
    });
    let (latitude, longitude, radius) = service::point_and_radius(conn, &cand).await?;
    let label = req.label.as_deref().unwrap_or(&cand.label).trim();
    let said = marks.iter().map(|m| json!({"clue_id": m["clue_id"], "verdict": m["verdict"]})).collect();
    let manifest = json!({
        "type": MANIFEST_TYPE,
        "version": MANIFEST_VERSION,
        "created_at": PyDateTime::from_offset(OffsetDateTime::now_utc()),
        "case_id": inv.case_id,
        "investigation_id": inv.id,
        "candidate_id": cand.id,
        "location": {
            "latitude": latitude,
            "longitude": longitude,
            "accuracy_m": req.accuracy_m.or(radius),
            "label": label,
        },
        "note": req.note.trim(),
        "marks": marks,
        "challenge": challenge,
        "subject": origin(&subject),
        "subject_frame": frame.as_ref().map(origin),
        "parts": listed,
        "left_out": drawn.left_out,
    });
    let manifest = serde_json::to_vec_pretty(&manifest).map_err(|e| GeointError::Internal(e.to_string()))?;
    let manifest =
        capture.part(conn, "manifest", "verification.json", manifest, json!({"op": MANIFEST_TYPE})).await?;

    let how = Confirmation {
        evidence_sha256: Some(manifest.sha256.clone()),
        accuracy_m: req.accuracy_m,
        label: req.label.clone(),
        note: req.note.trim().to_owned(),
        bundle: parts.iter().map(|p| json!({"role": p.role, "sha256": p.sha256, "mime": p.mime})).collect(),
        marks: said,
    };
    let cand = service::confirm_candidate(conn, candidate_id, &how).await?;
    tx.commit().await?;
    Ok((cand, Bundle { sha256: manifest.sha256, parts, left_out: drawn.left_out }))
}
