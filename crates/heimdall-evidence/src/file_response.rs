//! A file sent as Starlette 1.7's `FileResponse` sends it: the same headers (`accept-ranges`,
//! `content-disposition`, `content-length`, `last-modified`, an `etag` from the file's mtime and
//! size), the same `Range` and `If-Range` handling (one range as 206, several as
//! `multipart/byteranges`, 400 for a header it can't read, 416 for a range past the end), and the
//! same 500 when the file is gone.

use std::path::PathBuf;

use axum::body::Body;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::Response;
use bytes::Bytes;
use futures::stream::{self, StreamExt};
use heimdall_core::canonical::py_float_repr;
use md5::{Digest, Md5};
use time::OffsetDateTime;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use crate::pystr::{strip, url_quote};

/// What Starlette reads from a file at a time.
pub const CHUNK_SIZE: usize = 64 * 1024;
/// More ranges than this in one header and the whole file is sent.
pub const MAX_RANGES: usize = 100;

pub struct FileResponse {
    pub path: PathBuf,
    pub media_type: String,
    pub filename: Option<String>,
    /// `inline` or `attachment`.
    pub disposition: &'static str,
    /// Headers set by the route, before the ones the response adds.
    pub headers: Vec<(&'static str, String)>,
}

/// How a `Range` header reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RangeOutcome {
    /// The ranges to send, merged and sorted when there are several; empty means the whole file.
    Ranges(Vec<(u64, u64)>),
    /// 400 with this text.
    Malformed(&'static str),
    /// 416.
    NotSatisfiable,
}

/// `Content-Disposition` as Starlette writes it: the name in quotes when `quote()` leaves it as it
/// is, otherwise percent-encoded as `filename*=utf-8''…`.
pub fn content_disposition(kind: &str, filename: &str) -> String {
    let quoted = url_quote(filename);
    if quoted == filename {
        format!("{kind}; filename=\"{filename}\"")
    } else {
        format!("{kind}; filename*=utf-8''{quoted}")
    }
}

/// `os.stat(path).st_mtime` as CPython computes it: `sec + nsec * 1e-9` in doubles.
pub fn py_mtime(mtime_ns: i128) -> f64 {
    let sec = mtime_ns.div_euclid(1_000_000_000);
    let nsec = mtime_ns.rem_euclid(1_000_000_000);
    sec as f64 + nsec as f64 * 1e-9
}

/// `email.utils.formatdate(mtime, usegmt=True)`: the time rounded to microseconds, half to even,
/// as `datetime.fromtimestamp` rounds, then printed to the second.
pub fn last_modified(mtime: f64) -> String {
    let mut secs = mtime.floor();
    let micros = ((mtime - secs) * 1e6).round_ties_even();
    if micros >= 1e6 {
        secs += 1.0;
    }
    let at = OffsetDateTime::from_unix_timestamp(secs as i64).unwrap_or(OffsetDateTime::UNIX_EPOCH);
    const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    const MONTHS: [&str; 12] =
        ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    format!(
        "{}, {:02} {} {:04} {:02}:{:02}:{:02} GMT",
        DAYS[at.weekday().number_days_from_monday() as usize],
        at.day(),
        MONTHS[usize::from(u8::from(at.month())) - 1],
        at.year(),
        at.hour(),
        at.minute(),
        at.second()
    )
}

/// The ETag: `"md5(str(st_mtime) + "-" + str(st_size))"`.
pub fn etag(mtime: f64, size: u64) -> String {
    let base = format!("{}-{size}", py_float_repr(mtime));
    format!("\"{}\"", hex::encode(Md5::digest(base.as_bytes())))
}

/// Python's `int()` of header text (latin-1, already stripped by the caller where Starlette strips):
/// surrounding whitespace, one sign, digits with single underscores between them.
fn py_int(text: &str) -> Option<i128> {
    let t = strip(text);
    let (negative, digits) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    if digits.is_empty() || digits.starts_with('_') || digits.ends_with('_') || digits.contains("__") {
        return None;
    }
    let clean: String = digits.chars().filter(|&c| c != '_').collect();
    if !clean.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // Beyond i128 the number is past any file size either way.
    let value = clean.parse::<i128>().unwrap_or(i128::MAX / 2);
    Some(if negative { -value } else { value })
}

/// `FileResponse._parse_range_header`.
pub fn parse_range_header(http_range: &str, file_size: u64) -> RangeOutcome {
    let Some((units, range)) = http_range.split_once('=') else {
        return RangeOutcome::Malformed("Malformed range header.");
    };
    if strip(units).to_lowercase() != "bytes" {
        return RangeOutcome::Malformed("Only support bytes range");
    }
    if range.matches(',').count() + 1 > MAX_RANGES {
        return RangeOutcome::Ranges(Vec::new());
    }
    let size = i128::from(file_size);
    let mut ranges: Vec<(i128, i128)> = Vec::new();
    for part in range.split(',') {
        let part = strip(part);
        if part.is_empty() || part == "-" || !part.contains('-') {
            continue;
        }
        let (start_str, end_str) = part.split_once('-').unwrap_or((part, ""));
        let (start_str, end_str) = (strip(start_str), strip(end_str));
        let start = if start_str.is_empty() {
            match py_int(end_str) {
                Some(n) => (size - n).max(0),
                None => continue,
            }
        } else {
            match py_int(start_str) {
                Some(n) => n,
                None => continue,
            }
        };
        let end = if !start_str.is_empty() && !end_str.is_empty() {
            match py_int(end_str) {
                Some(n) if n < size => n + 1,
                Some(_) => size,
                None => continue,
            }
        } else {
            size
        };
        ranges.push((start, end));
    }
    if ranges.is_empty() {
        return RangeOutcome::Malformed("Range header: range must be requested");
    }
    if ranges.iter().any(|&(start, _)| !(0 <= start && start < size)) {
        return RangeOutcome::NotSatisfiable;
    }
    if ranges.iter().any(|&(start, end)| start >= end) {
        return RangeOutcome::Malformed("Range header: start must be less than end");
    }
    let as_u64 = |(s, e): (i128, i128)| (u64::try_from(s).unwrap_or(0), u64::try_from(e).unwrap_or(0));
    if ranges.len() == 1 {
        return RangeOutcome::Ranges(ranges.into_iter().map(as_u64).collect());
    }
    ranges.sort();
    let mut merged: Vec<(i128, i128)> = vec![ranges[0]];
    for &(start, end) in &ranges[1..] {
        let last = merged.len() - 1;
        if start <= merged[last].1 {
            merged[last].1 = merged[last].1.max(end);
        } else {
            merged.push((start, end));
        }
    }
    RangeOutcome::Ranges(merged.into_iter().map(as_u64).collect())
}

/// The header of one part of a `multipart/byteranges` body.
pub fn part_header(boundary: &str, content_type: &str, start: u64, end: u64, size: u64) -> String {
    format!(
        "--{boundary}\r\nContent-Type: {content_type}\r\nContent-Range: bytes {start}-{}/{size}\r\n\r\n",
        end - 1
    )
}

/// The length of a whole `multipart/byteranges` body.
pub fn multipart_length(ranges: &[(u64, u64)], boundary: &str, content_type: &str, size: u64) -> u64 {
    let parts: u64 = ranges
        .iter()
        .map(|&(s, e)| part_header(boundary, content_type, s, e, size).len() as u64 + (e - s) + 2)
        .sum();
    parts + 4 + boundary.len() as u64
}

/// A header value as Starlette reads it: latin-1.
fn latin1(value: &HeaderValue) -> String {
    value.as_bytes().iter().map(|&b| char::from(b)).collect()
}

/// Starlette's answer to an exception no handler takes.
pub fn internal_error() -> Response {
    plain(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error", &[])
}

fn plain(status: StatusCode, body: &'static str, extra: &[(&str, String)]) -> Response {
    let mut headers = Vec::new();
    for (name, value) in extra {
        headers.push(((*name).to_owned(), value.clone()));
    }
    headers.push(("content-length".to_owned(), body.len().to_string()));
    headers.push(("content-type".to_owned(), "text/plain; charset=utf-8".to_owned()));
    build(status, &headers, Body::from(body))
}

fn build(status: StatusCode, headers: &[(String, String)], body: Body) -> Response {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    let map = response.headers_mut();
    for (name, value) in headers {
        if let (Ok(name), Ok(value)) =
            (HeaderName::try_from(name.as_str()), HeaderValue::from_bytes(&latin1_bytes(value)))
        {
            map.append(name, value);
        }
    }
    response
}

fn latin1_bytes(text: &str) -> Vec<u8> {
    text.chars().map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?')).collect()
}

/// `MutableHeaders.__setitem__`: replace the first header of that name in place, drop the others,
/// or append.
fn set_header(headers: &mut Vec<(String, String)>, name: &str, value: String) {
    let mut found = false;
    headers.retain_mut(|(n, v)| {
        if n != name {
            return true;
        }
        if found {
            return false;
        }
        found = true;
        *v = value.clone();
        true
    });
    if !found {
        headers.push((name.to_owned(), value));
    }
}

impl FileResponse {
    pub async fn send(self, request_headers: &HeaderMap) -> Response {
        let Ok(meta) = tokio::fs::metadata(&self.path).await else {
            return internal_error();
        };
        if !meta.is_file() {
            return internal_error();
        }
        let size = meta.len();
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|t| match t.duration_since(std::time::UNIX_EPOCH) {
                Ok(d) => i128::try_from(d.as_nanos()).ok(),
                Err(e) => i128::try_from(e.duration().as_nanos()).ok().map(|n| -n),
            })
            .unwrap_or(0);
        let mtime = py_mtime(mtime_ns);

        let mut content_type = self.media_type.clone();
        if content_type.starts_with("text/") && !content_type.to_lowercase().contains("charset=") {
            content_type.push_str("; charset=utf-8");
        }
        let mut headers: Vec<(String, String)> =
            self.headers.iter().map(|(n, v)| (n.to_lowercase(), v.clone())).collect();
        headers.push(("content-type".to_owned(), content_type.clone()));
        headers.push(("accept-ranges".to_owned(), "bytes".to_owned()));
        if let Some(name) = &self.filename {
            headers.push(("content-disposition".to_owned(), content_disposition(self.disposition, name)));
        }
        headers.push(("content-length".to_owned(), size.to_string()));
        let modified = last_modified(mtime);
        let tag = etag(mtime, size);
        headers.push(("last-modified".to_owned(), modified.clone()));
        headers.push(("etag".to_owned(), tag.clone()));

        let range = request_headers.get(header::RANGE).map(latin1);
        let if_range = request_headers.get(header::IF_RANGE).map(latin1);
        let use_range = match (&range, &if_range) {
            (None, _) => false,
            (Some(_), None) => true,
            (Some(_), Some(cond)) => *cond == modified || *cond == tag,
        };
        if !use_range {
            return build(StatusCode::OK, &headers, self.stream(0, size));
        }
        let range = range.unwrap_or_default();
        match parse_range_header(&range, size) {
            RangeOutcome::Malformed(text) => plain(StatusCode::BAD_REQUEST, text, &[]),
            RangeOutcome::NotSatisfiable => {
                plain(StatusCode::RANGE_NOT_SATISFIABLE, "", &[("content-range", format!("bytes */{size}"))])
            }
            RangeOutcome::Ranges(ranges) if ranges.is_empty() => {
                build(StatusCode::OK, &headers, self.stream(0, size))
            }
            RangeOutcome::Ranges(ranges) if ranges.len() == 1 => {
                let (start, end) = ranges[0];
                set_header(&mut headers, "content-range", format!("bytes {start}-{}/{size}", end - 1));
                set_header(&mut headers, "content-length", (end - start).to_string());
                build(StatusCode::PARTIAL_CONTENT, &headers, self.stream(start, end))
            }
            RangeOutcome::Ranges(ranges) => {
                let boundary = hex::encode(rand_bytes());
                let length = multipart_length(&ranges, &boundary, &content_type, size);
                set_header(
                    &mut headers,
                    "content-type",
                    format!("multipart/byteranges; boundary={boundary}"),
                );
                set_header(&mut headers, "content-length", length.to_string());
                let body = self.multipart(ranges, boundary, content_type, size);
                build(StatusCode::PARTIAL_CONTENT, &headers, body)
            }
        }
    }

    /// Bytes `start..end` of the file, in chunks.
    fn stream(&self, start: u64, end: u64) -> Body {
        let path = self.path.clone();
        let chunks = stream::once(async move {
            let mut file = tokio::fs::File::open(&path).await?;
            file.seek(std::io::SeekFrom::Start(start)).await?;
            Ok::<_, std::io::Error>(file)
        })
        .flat_map(move |opened| match opened {
            Ok(file) => read_chunks(file, end - start).boxed(),
            Err(e) => stream::once(async move { Err(e) }).boxed(),
        });
        Body::from_stream(chunks)
    }

    fn multipart(&self, ranges: Vec<(u64, u64)>, boundary: String, content_type: String, size: u64) -> Body {
        let path = self.path.clone();
        let closing = Bytes::from(format!("--{boundary}--"));
        let parts = stream::iter(ranges).flat_map(move |(start, end)| {
            let head = Bytes::from(part_header(&boundary, &content_type, start, end, size));
            let path = path.clone();
            let body = stream::once(async move {
                let mut file = tokio::fs::File::open(&path).await?;
                file.seek(std::io::SeekFrom::Start(start)).await?;
                Ok::<_, std::io::Error>(file)
            })
            .flat_map(move |opened| match opened {
                Ok(file) => read_chunks(file, end - start).boxed(),
                Err(e) => stream::once(async move { Err(e) }).boxed(),
            });
            stream::once(async move { Ok(head) })
                .chain(body)
                .chain(stream::once(async { Ok(Bytes::from_static(b"\r\n")) }))
        });
        Body::from_stream(parts.chain(stream::once(async move { Ok::<_, std::io::Error>(closing) })))
    }
}

fn read_chunks(
    file: tokio::fs::File,
    len: u64,
) -> impl futures::Stream<Item = std::io::Result<Bytes>> + Send {
    stream::unfold((file, len), |(mut file, left)| async move {
        if left == 0 {
            return None;
        }
        let want = usize::try_from(left.min(CHUNK_SIZE as u64)).unwrap_or(CHUNK_SIZE);
        let mut buf = vec![0u8; want];
        match file.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                Some((Ok(Bytes::from(buf)), (file, left - n as u64)))
            }
            Err(e) => Some((Err(e), (file, 0))),
        }
    })
}

/// 13 random bytes for the multipart boundary (`secrets.token_hex(13)`).
fn rand_bytes() -> [u8; 13] {
    rand::random()
}
