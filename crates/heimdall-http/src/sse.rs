//! Server-sent events (docs/07 §4), written as `GET /api/jobs/{job_id}/events` writes them in
//! `heimdall/api/routes/jobs.py`.

use std::fmt::Display;
use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::{IntoResponse, Response};
use futures::{Stream, StreamExt};
use serde::Serialize;

use crate::params::{IntRule, QueryParams, Validator, header_param};
use crate::pyjson::{self, Separators};

pub const CONTENT_TYPE: &str = "text/event-stream; charset=utf-8";

/// The comment line sent when nothing happened for [`KEEP_ALIVE_AFTER`].
pub const KEEP_ALIVE: &str = ": keep-alive\n\n";
pub const KEEP_ALIVE_AFTER: Duration = Duration::from_secs(15);

/// One event: `id`, `event` and the data as compact ASCII JSON (`json.dumps(data,
/// separators=(",", ":"))`), ended by a blank line.
pub fn event<T: Serialize + ?Sized>(id: impl Display, event: &str, data: &T) -> String {
    let data = pyjson::dumps(data, Separators::Compact).unwrap_or_default();
    format!("id: {id}\nevent: {event}\ndata: {data}\n\n")
}

/// A streaming response of already formatted events, with the headers the Python route sends.
pub fn response<S>(events: S) -> Response
where
    S: Stream<Item = String> + Send + 'static,
{
    let body = Body::from_stream(events.map(Ok::<_, std::convert::Infallible>));
    let mut response = body.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(CONTENT_TYPE));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    response
}

/// Where a stream resumes: `?after=` if given, else the `Last-Event-ID` header, else 0. Both are
/// integers; a bad one is an error at `["query", "after"]` or `["header", "Last-Event-ID"]`.
pub fn resume_after(v: &mut Validator, query: &QueryParams, headers: &HeaderMap) -> i64 {
    let after = v.opt_int(query.param("after"), IntRule::required());
    let mut buf = None;
    let last_event_id = v.int(header_param(headers, "Last-Event-ID", &mut buf), IntRule::with_default(0));
    after.unwrap_or(last_event_id)
}
