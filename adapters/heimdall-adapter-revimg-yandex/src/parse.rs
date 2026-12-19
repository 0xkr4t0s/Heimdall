//! Pure parsing (04 §3 rule 2): saved Yandex pages → [`RevImgHit`] results. Port of
//! `revimg_yandex/parse.py`, with the parts of `urllib.parse` that `sites_url` uses, as CPython 3.12
//! computes them.

use heimdall_adapter_sdk::AdapterError;
use heimdall_adapter_sdk::browser_kit::{Selectors, extract_items};
use heimdall_adapter_sdk::revimg_kit::{HitFields, MakeHitError, RevImgHit, parse_size};
use serde_json::{Map, Value};

/// The `engine` of every hit.
pub const ENGINE: &str = "yandex";

/// `sites_url`: the "Sites" page (pages that contain the image) for a search-by-image results URL;
/// `None` without a `cbir_id`. `Err` where Python's `urlsplit` raises `ValueError` (brackets in the
/// host that don't pair or don't hold an IPv6 address).
pub fn sites_url(results_url: &str) -> Result<Option<String>, String> {
    let parts = urlsplit(results_url)?;
    let mut query: Vec<(String, String)> = Vec::new();
    for (k, v) in parse_qsl(&parts.query) {
        match query.iter_mut().find(|(key, _)| *key == k) {
            Some(entry) => entry.1 = v,
            None => query.push((k, v)),
        }
    }
    if query.iter().find(|(k, _)| k == "cbir_id").is_none_or(|(_, v)| v.is_empty()) {
        return Ok(None);
    }
    match query.iter_mut().find(|(k, _)| k == "cbir_page") {
        Some(entry) => "sites".clone_into(&mut entry.1),
        None => query.push(("cbir_page".to_owned(), "sites".to_owned())),
    }
    Ok(Some(urlunsplit(&parts.scheme, &parts.netloc, &parts.path, &urlencode(&query))))
}

/// `_http`: the URL when it starts with `http://` or `https://`.
fn http(url: Option<&str>) -> Option<String> {
    url.filter(|u| u.starts_with("http://") || u.starts_with("https://")).map(str::to_owned)
}

/// `parse_sites`: hits in page order, ranked from 1, at most `max_results`. Rows without a usable
/// page URL, and rows the hit model refuses, are skipped. Where Python raises `ValueError` (a link
/// `urljoin` or `canonical_url` can't split) this is `ParseError`.
pub fn parse_sites(
    html: &str,
    sel: &Selectors,
    frame_sha256: &str,
    base_url: &str,
    evidence_sha256: Option<&str>,
    max_results: usize,
) -> Result<Vec<RevImgHit>, AdapterError> {
    let rows = extract_items(html, sel.at_str("results.item")?, sel.at("results.fields")?, base_url)?;
    let mut hits = Vec::new();
    for row in rows {
        let Some(page_url) = http(row.get("page_url")) else { continue };
        let (width, height) = parse_size(row.get("size"));
        let mut extra = Map::new();
        if let Some(description) = row.get("description").filter(|d| !d.is_empty()) {
            extra.insert("description".to_owned(), Value::String(description.to_owned()));
        }
        if let Some(sha) = evidence_sha256.filter(|s| !s.is_empty()) {
            extra.insert("evidence_sha256".to_owned(), Value::String(sha.to_owned()));
        }
        let made = RevImgHit::make(HitFields {
            engine: ENGINE.to_owned(),
            frame_sha256: frame_sha256.to_owned(),
            rank: i64::try_from(hits.len()).unwrap_or(i64::MAX - 1) + 1,
            page_url,
            page_title: row.get("page_title").map(str::to_owned),
            site_name: row.get("site_name").map(str::to_owned),
            image_url: http(row.get("image_url")),
            thumb_url: http(row.get("thumb_url")),
            // "Sites" lists pages with this or a closely similar image.
            match_type: Some("unknown".to_owned()),
            width,
            height,
            extra,
            ..HitFields::default()
        });
        let hit = match made {
            Ok(hit) => hit,
            Err(MakeHitError::Validation(_)) => continue,
            // `canonical_url`'s `ValueError` isn't caught by the reference: the run fails.
            Err(e @ MakeHitError::ValueError(_)) => return Err(AdapterError::parse_error(e.to_string())),
        };
        hits.push(hit);
        if hits.len() >= max_results {
            break;
        }
    }
    Ok(hits)
}

// ---------- urllib.parse (CPython 3.12) ----------

/// The parts of `urlsplit(url)` that `sites_url` keeps (the fragment is dropped).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Split {
    pub scheme: String,
    pub netloc: String,
    pub path: String,
    pub query: String,
}

const SCHEME_CHARS: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789+-.";

/// `urlsplit(url)`: leading C0 controls and spaces stripped, tabs and newlines removed, then the
/// scheme (lower-cased), the netloc after `//` (checked for brackets), the fragment and the query.
pub fn urlsplit(url: &str) -> Result<Split, String> {
    let url: String = url
        .trim_start_matches(|c: char| c <= ' ')
        .chars()
        .filter(|c| !matches!(c, '\t' | '\r' | '\n'))
        .collect();
    let mut rest = url.as_str();
    let mut scheme = String::new();
    if let Some(i) = rest.find(':')
        && i > 0
        && rest.as_bytes()[0].is_ascii_alphabetic()
        && rest[..i].chars().all(|c| SCHEME_CHARS.contains(c))
    {
        scheme = rest[..i].to_ascii_lowercase();
        rest = &rest[i + 1..];
    }
    let mut netloc = String::new();
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        netloc = after[..end].to_owned();
        rest = &after[end..];
        let (open, close) = (netloc.contains('['), netloc.contains(']'));
        if open != close {
            return Err("Invalid IPv6 URL".to_owned());
        }
        if open {
            check_bracketed_netloc(&netloc)?;
        }
    }
    let rest = rest.split_once('#').map_or(rest, |(before, _)| before);
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    Ok(Split { scheme, netloc, path: path.to_owned(), query: query.to_owned() })
}

/// `_check_bracketed_netloc` (3.12.3): no text before a bracket or between it and the port, and
/// the host, bracketed or not, must pass `_check_bracketed_host` (an IPvFuture or an IPv6 address,
/// which may carry a `%scope`).
fn check_bracketed_netloc(netloc: &str) -> Result<(), String> {
    let invalid = || "Invalid IPv6 URL".to_owned();
    let host_and_port = netloc.rsplit_once('@').map_or(netloc, |(_, h)| h);
    let host = match host_and_port.split_once('[') {
        Some((before, bracketed)) => {
            let (host, port) = bracketed.split_once(']').unwrap_or((bracketed, ""));
            if !before.is_empty() || (!port.is_empty() && !port.starts_with(':')) {
                return Err(invalid());
            }
            host
        }
        None => host_and_port.split_once(':').map_or(host_and_port, |(h, _)| h),
    };
    if let Some(future) = host.strip_prefix('v') {
        let ok = future.split_once('.').is_some_and(|(version, rest)| {
            !version.is_empty()
                && version.bytes().all(|b| b.is_ascii_hexdigit())
                && !rest.is_empty()
                && !rest.contains('\n')
        });
        return if ok { Ok(()) } else { Err(invalid()) };
    }
    let (address, scope) = match host.split_once('%') {
        Some((a, s)) => (a, Some(s)),
        None => (host, None),
    };
    let valid = scope.is_none_or(|s| !s.is_empty() && !s.contains('%') && !s.contains('/'))
        && address.parse::<std::net::Ipv6Addr>().is_ok();
    if valid { Ok(()) } else { Err(invalid()) }
}

/// `parse_qsl(qs, keep_blank_values=True)`: `&`-separated pairs, empty pieces skipped, a piece
/// without `=` has an empty value, `+` is a space and `%XX` is decoded as UTF-8 with replacement.
pub fn parse_qsl(qs: &str) -> Vec<(String, String)> {
    qs.split('&')
        .filter(|piece| !piece.is_empty())
        .map(|piece| {
            let (name, value) = piece.split_once('=').unwrap_or((piece, ""));
            (unquote(&name.replace('+', " ")), unquote(&value.replace('+', " ")))
        })
        .collect()
}

/// `unquote(text, errors="replace")`: each run of ASCII characters has its `%XX` escapes turned
/// into bytes and is decoded as UTF-8, invalid sequences as U+FFFD; other characters stay.
pub fn unquote(text: &str) -> String {
    if !text.contains('%') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut bytes: Vec<u8> = Vec::new();
    let mut chars = text.char_indices().peekable();
    let raw = text.as_bytes();
    while let Some((i, c)) = chars.next() {
        if !c.is_ascii() {
            out.push_str(&String::from_utf8_lossy(&bytes));
            bytes.clear();
            out.push(c);
            continue;
        }
        if c == '%'
            && let (Some(h), Some(l)) = (raw.get(i + 1), raw.get(i + 2))
            && let (Some(h), Some(l)) = ((*h as char).to_digit(16), (*l as char).to_digit(16))
        {
            #[allow(clippy::cast_possible_truncation)] // two hex digits
            bytes.push((h * 16 + l) as u8);
            chars.next();
            chars.next();
            continue;
        }
        bytes.push(c as u8);
    }
    out.push_str(&String::from_utf8_lossy(&bytes));
    out
}

/// `quote_plus(text, safe="")`: UTF-8, everything but `A-Za-z0-9_.-~` percent-encoded, spaces as `+`.
pub fn quote_plus(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// `urlencode(pairs)`.
pub fn urlencode(pairs: &[(String, String)]) -> String {
    pairs.iter().map(|(k, v)| format!("{}={}", quote_plus(k), quote_plus(v))).collect::<Vec<_>>().join("&")
}

/// `urlunsplit((scheme, netloc, path, query, ""))` (3.12.3).
pub fn urlunsplit(scheme: &str, netloc: &str, path: &str, query: &str) -> String {
    const USES_NETLOC: [&str; 23] = [
        "", "ftp", "http", "gopher", "nntp", "telnet", "imap", "wais", "file", "mms", "https", "shttp",
        "snews", "prospero", "rtsp", "rtsps", "rtspu", "rsync", "svn", "svn+ssh", "sftp", "nfs", "git",
    ];
    let mut url = path.to_owned();
    if !netloc.is_empty() || (!scheme.is_empty() && USES_NETLOC.contains(&scheme) && !url.starts_with("//")) {
        if !url.is_empty() && !url.starts_with('/') {
            url = format!("/{url}");
        }
        url = format!("//{netloc}{url}");
    }
    if !scheme.is_empty() {
        url = format!("{scheme}:{url}");
    }
    if !query.is_empty() {
        url = format!("{url}?{query}");
    }
    url
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_strings_read_and_write_as_python_does() {
        assert_eq!(
            parse_qsl("a=1&&b&c=%E2%82%AC+x&d=%ZZ"),
            [
                ("a".to_owned(), "1".to_owned()),
                ("b".to_owned(), String::new()),
                ("c".to_owned(), "€ x".to_owned()),
                ("d".to_owned(), "%ZZ".to_owned()),
            ]
        );
        assert_eq!(unquote("%ff%41é"), "\u{fffd}Aé");
        assert_eq!(quote_plus("a b/€~"), "a+b%2F%E2%82%AC~");
    }
}
