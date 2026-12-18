//! Cross-engine result fusion (MV-004/005, 04 §5.5): port of `fusion/fuse.py`. Pure: hits and
//! thumbnail hashes in, ranked groups out.
//!
//! 1. Hits are grouped by `canonical_url` (03 §3).
//! 2. Groups whose thumbnails' pHashes are within `phash_max_distance` (Hamming) are merged, single
//!    linkage: the same picture on two different pages becomes one group.
//! 3. Each group is scored `engine_weight·engines + frame_weight·frames + exact_match_bonus` (the
//!    bonus when any engine called it an exact match) and ranked by score, then by the best engine
//!    rank, then by the earliest date, then by URL, so equal inputs always give the same order.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use heimdall_core::config::FusionSettings;
use heimdall_geoint_types::datetime::PyDateTime;
use heimdall_geoint_types::lax::py_strip;
use heimdall_graph::routes::output::Pairs;
use serde::{Serialize, Serializer};
use serde_json::Value;

use crate::hits::RevImgHit;
use crate::url::{InvalidUrl, domain_of};

/// The adapter that fetches thumbnails into the case; its captures are the thumbnail cache.
pub const THUMBS_ADAPTER: &str = "media_thumbs";

/// The `extra` keys whose text becomes a group's hints (04 §5.4).
const HINT_KEYS: [&str; 5] = ["description", "entity", "entities", "labels", "text"];

/// A fetched thumbnail: the evidence item holding it and its pHash (`None` if it couldn't be
/// hashed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Thumb {
    pub sha256: String,
    pub phash: Option<String>,
    /// The `media_thumbs` run that fetched it (provenance in the graph).
    pub run_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ScoreBreakdown {
    pub engines: usize,
    pub frames: usize,
    pub exact: bool,
    pub engine_points: f64,
    pub frame_points: f64,
    pub exact_points: f64,
    pub total: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GroupHit {
    pub engine: String,
    pub frame_sha256: String,
    pub rank: i64,
    pub page_url: String,
    pub match_type: String,
    pub first_seen: Option<PyDateTime>,
}

/// One fused result, its fields in the Python model's order.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FusedGroup {
    /// The canonical URL of the group's best hit; stable while the group exists.
    pub key: String,
    pub canonical_url: String,
    pub page_url: String,
    pub page_title: Option<String>,
    pub site_name: Option<String>,
    pub domain: Option<String>,
    /// The original URL; served through `GET /api/thumbs` (06 §5).
    pub thumb_url: Option<String>,
    pub thumb_sha256: Option<String>,
    pub thumb_phash: Option<String>,
    pub image_url: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub engines: Vec<String>,
    pub frames: Vec<String>,
    pub match_types: Vec<String>,
    pub earliest: Option<PyDateTime>,
    pub best_rank: i64,
    pub score: ScoreBreakdown,
    /// Every canonical page URL in the group, best first.
    pub urls: Vec<String>,
    pub hits: Vec<GroupHit>,
    /// Engine → its labels, in the order first seen (04 §5.4).
    #[serde(serialize_with = "pairs")]
    pub hints: Vec<(String, Vec<String>)>,
    /// Its pages' `HdWebResult`s already in the graph (M2.13); filled by the caller.
    pub entity_ids: Vec<String>,
}

fn pairs<S: Serializer>(value: &[(String, Vec<String>)], s: S) -> Result<S::Ok, S::Error> {
    Pairs(value).serialize(s)
}

/// Where Python's `fuse` raises.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FuseError {
    /// `int(phash, 16)` refused a thumbnail's pHash (Python: `ValueError`; past 64 bits numpy's
    /// `OverflowError`). Hashes read from the database are always 16 hex digits.
    #[error("not a 64-bit hex pHash: {0:?}")]
    BadPhash(String),
    /// `min()` of a group's dates compared a time without a zone with one with a zone (Python:
    /// `TypeError`).
    #[error("can't compare offset-naive and offset-aware datetimes")]
    MixedDates,
    /// `urlsplit` refused the best hit's page URL (never for a URL `HttpUrl` accepted).
    #[error(transparent)]
    InvalidUrl(#[from] InvalidUrl),
}

/// Group, score and rank. `thumbs` maps a hit's `thumb_url` to its fetched thumbnail.
pub fn fuse(
    hits: &[RevImgHit],
    thumbs: &HashMap<String, Thumb>,
    weights: &FusionSettings,
) -> Result<Vec<FusedGroup>, FuseError> {
    let mut by_url: BTreeMap<&str, Vec<&RevImgHit>> = BTreeMap::new();
    for hit in hits {
        by_url.entry(hit.canonical_url.as_str()).or_default().push(hit);
    }
    let urls: Vec<&str> = by_url.keys().copied().collect();
    let mut parent: Vec<usize> = (0..urls.len()).collect();

    // pHash → the URL groups whose thumbnails have it.
    let mut owners: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, url) in urls.iter().enumerate() {
        for h in &by_url[url] {
            let thumb = h.thumb_url.as_ref().and_then(|u| thumbs.get(u));
            if let Some(phash) = thumb.and_then(|t| t.phash.as_deref()).filter(|p| !p.is_empty()) {
                owners.entry(phash).or_default().push(i);
            }
        }
    }
    let unique: Vec<&str> = owners.keys().copied().collect();
    let values = unique
        .iter()
        .map(|p| u64::from_str_radix(p, 16).map_err(|_| FuseError::BadPhash((*p).to_owned())))
        .collect::<Result<Vec<u64>, _>>()?;
    for (a, phash) in unique.iter().enumerate() {
        let first = owners[phash][0];
        for b in a..unique.len() {
            if (values[b] ^ values[a]).count_ones() <= weights.phash_max_distance {
                for &i in owners[phash].iter().chain(&owners[unique[b]]) {
                    union(&mut parent, first, i);
                }
            }
        }
    }
    // Clusters in the order their roots first appear (a dict in Python).
    let mut order: Vec<usize> = Vec::new();
    let mut clusters: HashMap<usize, Vec<&RevImgHit>> = HashMap::new();
    for (i, url) in urls.iter().enumerate() {
        let root = find(&mut parent, i);
        let members = clusters.entry(root).or_insert_with(|| {
            order.push(root);
            Vec::new()
        });
        members.extend(by_url[url].iter().copied());
    }
    let mut groups = Vec::with_capacity(order.len());
    for root in order {
        groups.push(group(clusters.remove(&root).unwrap_or_default(), thumbs, weights)?);
    }
    groups.sort_by(group_order);
    Ok(groups)
}

fn find(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

fn union(parent: &mut [usize], i: usize, j: usize) {
    let (ri, rj) = (find(parent, i), find(parent, j));
    if ri != rj {
        parent[ri.max(rj)] = ri.min(rj);
    }
}

/// `datetime.timestamp()`, correctly rounded as Python divides the microseconds; a time without a
/// zone is read as UTC (the deployment's local time).
fn timestamp(at: &PyDateTime) -> f64 {
    let micros = at.utc().unix_timestamp_nanos() / 1000;
    format!("{micros}e-6").parse().unwrap_or(f64::INFINITY)
}

/// `(-score, best rank, earliest date, URL)`.
fn group_order(a: &FusedGroup, b: &FusedGroup) -> Ordering {
    let earliest = |g: &FusedGroup| g.earliest.as_ref().map_or(f64::INFINITY, timestamp);
    float_order(-a.score.total, -b.score.total)
        .then(a.best_rank.cmp(&b.best_rank))
        .then(float_order(earliest(a), earliest(b)))
        .then_with(|| a.canonical_url.cmp(&b.canonical_url))
}

/// Floats as a Python tuple compares them: equal unless one is less than the other.
fn float_order(a: f64, b: f64) -> Ordering {
    a.partial_cmp(&b).unwrap_or(Ordering::Equal)
}

/// `(rank, exact first, engine, canonical URL)`.
fn hit_order(a: &&RevImgHit, b: &&RevImgHit) -> Ordering {
    let exact = |h: &RevImgHit| u8::from(h.match_type != "exact");
    a.rank
        .cmp(&b.rank)
        .then(exact(a).cmp(&exact(b)))
        .then_with(|| a.engine.cmp(&b.engine))
        .then_with(|| a.canonical_url.cmp(&b.canonical_url))
}

/// `min()` of the dates: the first of the earliest, comparing times with a zone by their instant
/// and times without one by their wall clock; mixing the two raises.
fn earliest(dates: &[&PyDateTime]) -> Result<Option<PyDateTime>, FuseError> {
    let Some((first, rest)) = dates.split_first() else { return Ok(None) };
    let mut best = **first;
    for d in rest {
        if d.offset.is_some() != best.offset.is_some() {
            return Err(FuseError::MixedDates);
        }
        let less = match best.offset {
            Some(_) => d.utc() < best.utc(),
            None => d.local < best.local,
        };
        if less {
            best = **d;
        }
    }
    Ok(Some(best))
}

fn group(
    mut members: Vec<&RevImgHit>,
    thumbs: &HashMap<String, Thumb>,
    w: &FusionSettings,
) -> Result<FusedGroup, FuseError> {
    members.sort_by(hit_order);
    let best = members[0];
    let engines: Vec<String> =
        members.iter().map(|h| h.engine.clone()).collect::<BTreeSet<_>>().into_iter().collect();
    let frames: Vec<String> =
        members.iter().map(|h| h.frame_sha256.clone()).collect::<BTreeSet<_>>().into_iter().collect();
    let exact = members.iter().any(|h| h.match_type == "exact");
    #[allow(clippy::cast_precision_loss)] // counts of hits
    let (n_engines, n_frames) = (engines.len() as f64, frames.len() as f64);
    let exact_points = if exact { w.exact_match_bonus } else { 0.0 };
    let score = ScoreBreakdown {
        engines: engines.len(),
        frames: frames.len(),
        exact,
        engine_points: w.engine_weight * n_engines,
        frame_points: w.frame_weight * n_frames,
        exact_points,
        total: w.engine_weight * n_engines + w.frame_weight * n_frames + exact_points,
    };
    let dates: Vec<&PyDateTime> = members.iter().filter_map(|h| h.first_seen.as_ref()).collect();
    let thumb_hit = members
        .iter()
        .find(|h| h.thumb_url.as_ref().is_some_and(|u| thumbs.contains_key(u)))
        .or_else(|| members.iter().find(|h| h.thumb_url.is_some()));
    let thumb = thumb_hit.and_then(|h| h.thumb_url.as_ref()).and_then(|u| thumbs.get(u));
    let sized = members.iter().find(|h| h.width.is_some_and(|v| v != 0) && h.height.is_some_and(|v| v != 0));
    let truthy = |pick: fn(&RevImgHit) -> &Option<String>| {
        members.iter().find_map(|h| pick(h).as_ref().filter(|s| !s.is_empty()).cloned())
    };
    let mut urls: Vec<String> = Vec::new();
    for h in &members {
        if !urls.contains(&h.canonical_url) {
            urls.push(h.canonical_url.clone());
        }
    }
    Ok(FusedGroup {
        key: best.canonical_url.clone(),
        canonical_url: best.canonical_url.clone(),
        page_url: best.page_url.clone(),
        page_title: truthy(|h| &h.page_title),
        site_name: truthy(|h| &h.site_name),
        domain: domain_of(&best.page_url)?,
        thumb_url: thumb_hit.and_then(|h| h.thumb_url.clone()),
        thumb_sha256: thumb.map(|t| t.sha256.clone()),
        thumb_phash: thumb.and_then(|t| t.phash.clone()),
        image_url: members.iter().find_map(|h| h.image_url.clone()),
        width: sized.and_then(|h| h.width),
        height: sized.and_then(|h| h.height),
        engines,
        frames,
        match_types: members
            .iter()
            .map(|h| h.match_type.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
        earliest: earliest(&dates)?,
        best_rank: best.rank,
        score,
        urls,
        hits: members
            .iter()
            .map(|h| GroupHit {
                engine: h.engine.clone(),
                frame_sha256: h.frame_sha256.clone(),
                rank: h.rank,
                page_url: h.page_url.clone(),
                match_type: h.match_type.clone(),
                first_seen: h.first_seen,
            })
            .collect(),
        hints: hints(&members),
        entity_ids: Vec::new(),
    })
}

fn hints(members: &[&RevImgHit]) -> Vec<(String, Vec<String>)> {
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    for h in members {
        for key in HINT_KEYS {
            let values: Vec<&Value> = match h.extra.get(key) {
                Some(Value::Array(items)) => items.iter().collect(),
                Some(v) => vec![v],
                None => vec![&Value::Null],
            };
            for v in values {
                let Value::String(s) = v else { continue };
                let text = py_strip(s);
                if text.is_empty() {
                    continue;
                }
                add_hint(&mut out, &h.engine, text);
            }
        }
    }
    out
}

fn add_hint(out: &mut Vec<(String, Vec<String>)>, engine: &str, text: &str) {
    let i = match out.iter().position(|(e, _)| e == engine) {
        Some(i) => i,
        None => {
            out.push((engine.to_owned(), Vec::new()));
            out.len() - 1
        }
    };
    if !out[i].1.iter().any(|t| t == text) {
        out[i].1.push(text.to_owned());
    }
}
