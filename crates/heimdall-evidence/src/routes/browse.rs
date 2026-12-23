//! Looking through a case's evidence (UI-010): groups, the stored text in parts, small pictures.

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::Response;
use heimdall_http::{IntRule, Problem, QueryParams, SignedIn, StrRule, Validator};
use sqlx::PgConnection;

use super::{
    EvidenceState, RouteError, RouteResult, case_exists, case_id_param, cursor_at, cursor_param,
    evidence_fields, json, live_item,
};
use crate::browse::{self, Entry, Filter, Group, Kind};
use crate::pydantic::{Obj, list};
use crate::service::ORIGINS;
use crate::thumbnail;

/// Part of a thumbnail's ETag: raise it when they are made differently, and clear the cache.
const THUMBNAIL_VERSION: u32 = 1;

/// The `q`, `kind` and `origin` parameters.
pub(super) fn filter_params(query: &QueryParams, v: &mut Validator) -> Filter {
    let text = v.opt_string(query.param("q"), StrRule::any().max_length(500));
    let text = text.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
    if text.as_ref().is_some_and(|t| t.contains('\0')) {
        v.error(vec!["query".into(), "q".into()], "Value error, no null characters");
    }
    Filter {
        text,
        kinds: v.opt_choices(query.params("kind"), &Kind::NAMES),
        origins: v.opt_choices(query.params("origin"), &ORIGINS),
    }
}

/// `EvidenceEntryOut`.
fn entry_out(entry: &Entry) -> String {
    evidence_fields(&entry.item)
        .str("kind", entry.kind.as_str())
        .bool("thumbnail", entry.thumbnail)
        .bool("matches", entry.matches)
        .int("text_length", entry.text_length)
        .opt_str("excerpt", entry.excerpt.as_deref())
        .finish()
}

/// `EvidenceGroupOut`.
fn group_out(group: &Group) -> String {
    let first = group.first.as_ref();
    Obj::new()
        .str("id", &group.id)
        .datetime("captured_at", group.captured_at)
        .opt_str("origin", first.map(|f| f.origin.as_str()))
        .opt_str("original_name", first.and_then(|f| f.original_name.as_deref()))
        .opt_str("source_url", first.and_then(|f| f.source_url.as_deref()))
        .opt_str("adapter", first.and_then(|f| f.adapter.as_deref()))
        .opt_str("run_id", first.and_then(|f| f.run_id.as_deref()))
        .bool("source_deleted", group.source_deleted)
        .raw("items", &list(group.entries.iter().map(entry_out)))
        .finish()
}

/// `GET /api/cases/{case_id}/evidence/groups`.
pub(super) async fn list_groups<O: SignedIn>(
    State(state): State<EvidenceState<O>>,
    Path(case_id): Path<String>,
    uri: Uri,
) -> RouteResult {
    let query = QueryParams::parse(uri.query().unwrap_or("").as_bytes());
    let mut v = Validator::new();
    let limit = v.int(query.param("limit"), IntRule::with_default(30).ge(1).le(100));
    let cursor = v.opt_string(query.param("cursor"), StrRule::any());
    let filter = filter_params(&query, &mut v);
    v.finish()?;
    let before = cursor_param(cursor.as_deref())?;
    in_transaction!(state.db, |conn| {
        if !case_exists(conn, &case_id).await? {
            return Err(Problem::new(404, "case not found").into());
        }
        let limit = usize::try_from(limit).unwrap_or(1);
        let before = before.as_ref().map(|(at, id)| (*at, id.as_str()));
        let page = browse::list_groups(conn, &case_id, &filter, limit, before).await?;
        let next = page.groups.last().filter(|_| page.more).map(|g| cursor_at(g.captured_at, &g.id));
        let body = Obj::new()
            .raw("items", &list(page.groups.iter().map(group_out)))
            .int("total", i64::try_from(page.total).unwrap_or(i64::MAX))
            .opt_str("next_cursor", next.as_deref())
            .finish();
        Ok(json(StatusCode::OK, body))
    })
}

/// `GET /api/evidence/{sha256}/text`.
pub(super) async fn evidence_text<O: SignedIn>(
    State(state): State<EvidenceState<O>>,
    Path(sha256): Path<String>,
    uri: Uri,
) -> RouteResult {
    let query = QueryParams::parse(uri.query().unwrap_or("").as_bytes());
    let mut v = Validator::new();
    let case_id = v.opt_string(query.param("case_id"), StrRule::any()).filter(|c| !c.is_empty());
    let offset = v.int(query.param("offset"), IntRule::with_default(0).ge(0).le(1_000_000_000));
    let limit = v.int(query.param("limit"), IntRule::with_default(20_000).ge(1).le(200_000));
    v.finish()?;
    in_transaction!(state.db, |conn| {
        let conn: &mut PgConnection = conn;
        let (from, most) = (i32::try_from(offset).unwrap_or(i32::MAX - 1), i32::try_from(limit).unwrap_or(1));
        let part = browse::text_part(conn, &sha256, case_id.as_deref(), from, most)
            .await?
            .ok_or_else(|| Problem::new(404, "evidence not found"))?;
        let end = offset + limit;
        let mut body = Obj::new()
            .str("sha256", &sha256)
            .str("case_id", &part.case_id)
            .str("mime", &part.mime)
            .int("length", part.length)
            .int("offset", offset)
            .str("text", &part.text);
        body = if end < part.length { body.int("next_offset", end) } else { body.raw("next_offset", "null") };
        Ok(json(StatusCode::OK, body.finish()))
    })
}

/// `GET /api/evidence/{sha256}/thumbnail`. The browser may keep it but asks each time whether it
/// still stands: the item may have been deleted, and a video can get another keyframe.
pub(super) async fn evidence_thumbnail<O: SignedIn>(
    State(state): State<EvidenceState<O>>,
    Path(sha256): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> RouteResult {
    let case_id = case_id_param(&uri)?;
    let none = || RouteError::from(Problem::new(404, "there is no small picture of this item"));
    // The connection goes back before a picture is decoded.
    let mut tx = state.db.begin().await?;
    let item = live_item(&mut tx, &sha256, case_id.as_deref()).await?;
    let picture = thumbnail::picture_of(&mut tx, &item).await?;
    tx.commit().await?;
    let picture = picture.ok_or_else(none)?;

    let etag = format!("\"{picture}-{THUMBNAIL_VERSION}\"");
    let known = headers.get_all(header::IF_NONE_MATCH).iter().filter_map(|v| v.to_str().ok());
    let unchanged = known.flat_map(|v| v.split(',')).any(|t| t.trim().trim_start_matches("W/") == etag);
    let mut response = if unchanged {
        let mut response = Response::new(Body::empty());
        *response.status_mut() = StatusCode::NOT_MODIFIED;
        response
    } else {
        let made = thumbnail::of_image(&state.store, &picture).await?.ok_or_else(none)?;
        let mut response = Response::new(Body::from(made.data));
        response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(made.media_type));
        response
    };
    let out = response.headers_mut();
    if let Ok(etag) = HeaderValue::from_str(&etag) {
        out.insert(header::ETAG, etag);
    }
    out.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-cache"));
    out.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    out.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; sandbox"));
    Ok(response)
}
