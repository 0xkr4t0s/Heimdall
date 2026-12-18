//! Python's `urllib.parse` as far as the reference code uses it: `urlsplit`, `urlparse`,
//! `parse_qsl`, `urlencode`, `urlunsplit`, and on top of them rigour's `clean_url`. The `url`
//! crate follows the WHATWG standard, which splits, escapes and rejects differently, and the
//! results here are stored values and entity ids, so this follows Python line by line.

use unicode_normalization::UnicodeNormalization;

use crate::pyip::PyIp;
use crate::pystr;

const USES_NETLOC: [&str; 27] = [
    "",
    "ftp",
    "http",
    "gopher",
    "nntp",
    "telnet",
    "imap",
    "wais",
    "file",
    "mms",
    "https",
    "shttp",
    "snews",
    "prospero",
    "rtsp",
    "rtsps",
    "rtspu",
    "rsync",
    "svn",
    "svn+ssh",
    "sftp",
    "nfs",
    "git",
    "git+ssh",
    "ws",
    "wss",
    "itms-services",
];
const USES_PARAMS: [&str; 16] = [
    "", "ftp", "hdl", "prospero", "http", "imap", "https", "shttp", "rtsp", "rtsps", "rtspu", "sip", "sips",
    "mms", "sftp", "tel",
];
/// The schemes rigour's `clean_url` keeps.
const URL_SCHEMES: [&str; 7] = ["http", "https", "ftp", "mailto", "file", "s3", "gs"];

/// `urlsplit` refused the text: unbalanced or invalid brackets in the host, or a host that
/// turns into delimiters under NFKC. Python raises `ValueError` here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a URL Python's urlsplit accepts")]
pub struct UrlSplitError;

/// `urllib.parse.SplitResult`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SplitResult {
    pub scheme: String,
    pub netloc: String,
    pub path: String,
    pub query: String,
    pub fragment: String,
}

/// `urllib.parse.urlsplit(url)`.
pub fn urlsplit(url: &str) -> Result<SplitResult, UrlSplitError> {
    let url = url.trim_start_matches(|c: char| c as u32 <= 0x20);
    let mut url: String = url.chars().filter(|c| !matches!(c, '\t' | '\r' | '\n')).collect();
    let mut out = SplitResult::default();
    if let Some(colon) = url.find(':')
        && colon > 0
        && url.starts_with(|c: char| c.is_ascii_alphabetic())
        && url[..colon].chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    {
        out.scheme = url[..colon].to_ascii_lowercase();
        url = url[colon + 1..].to_owned();
    }
    if url.starts_with("//") {
        let end = url[2..].find(['/', '?', '#']).map_or(url.len(), |i| i + 2);
        out.netloc = url[2..end].to_owned();
        url = url[end..].to_owned();
        let (open, close) = (out.netloc.contains('['), out.netloc.contains(']'));
        if open != close {
            return Err(UrlSplitError);
        }
        if open {
            check_bracketed_netloc(&out.netloc)?;
        }
    }
    if let Some((rest, fragment)) = url.split_once('#') {
        out.fragment = fragment.to_owned();
        url = rest.to_owned();
    }
    if let Some((rest, query)) = url.split_once('?') {
        out.query = query.to_owned();
        url = rest.to_owned();
    }
    check_netloc(&out.netloc)?;
    out.path = url;
    Ok(out)
}

/// Brackets hold an IPv6 (or IPvFuture) address, start the host and are followed by nothing but
/// a port. Brackets elsewhere (in the user name) leave the plain host to fail the address check.
fn check_bracketed_netloc(netloc: &str) -> Result<(), UrlSplitError> {
    let host_and_port = netloc.rsplit_once('@').map_or(netloc, |(_, host)| host);
    let host = match host_and_port.split_once('[') {
        Some((before, bracketed)) => {
            let (host, port) = bracketed.split_once(']').unwrap_or((bracketed, ""));
            if !before.is_empty() || !(port.is_empty() || port.starts_with(':')) {
                return Err(UrlSplitError);
            }
            host
        }
        None => host_and_port.split_once(':').map_or(host_and_port, |(host, _)| host),
    };
    check_bracketed_host(host)
}

fn check_bracketed_host(host: &str) -> Result<(), UrlSplitError> {
    if let Some(rest) = host.strip_prefix('v') {
        // IPvFuture: v<hex>.<anything>
        let hex = rest.bytes().take_while(u8::is_ascii_hexdigit).count();
        let tail = &rest[hex..];
        if hex == 0 || !tail.starts_with('.') || tail.len() < 2 {
            return Err(UrlSplitError);
        }
        return Ok(());
    }
    match PyIp::parse(host) {
        Some(PyIp::V6 { .. }) => Ok(()),
        _ => Err(UrlSplitError),
    }
}

/// Characters that become `/?#@:` under NFKC (`℀` is `a/c`) would move the host's boundaries.
fn check_netloc(netloc: &str) -> Result<(), UrlSplitError> {
    if netloc.is_ascii() {
        return Ok(());
    }
    let plain: String = netloc.chars().filter(|c| !"@:#?".contains(*c)).collect();
    let normalized: String = plain.nfkc().collect();
    if plain != normalized && normalized.contains(['/', '?', '#', '@', ':']) {
        return Err(UrlSplitError);
    }
    Ok(())
}

/// The port didn't read as a number from 0 to 65535 (`SplitResult.port` raises).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadPort;

impl SplitResult {
    fn userinfo(&self) -> (Option<&str>, Option<&str>) {
        match self.netloc.rsplit_once('@') {
            None => (None, None),
            Some((userinfo, _)) => match userinfo.split_once(':') {
                Some((user, password)) => (Some(user), Some(password)),
                None => (Some(userinfo), None),
            },
        }
    }

    fn hostinfo(&self) -> (&str, Option<&str>) {
        let hostinfo = self.netloc.rsplit_once('@').map_or(self.netloc.as_str(), |(_, host)| host);
        let (host, port) = match hostinfo.split_once('[') {
            Some((_, bracketed)) => {
                let (host, rest) = bracketed.split_once(']').unwrap_or((bracketed, ""));
                (host, rest.split_once(':').map(|(_, port)| port))
            }
            None => match hostinfo.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (hostinfo, None),
            },
        };
        (host, port.filter(|port| !port.is_empty()))
    }

    pub fn username(&self) -> Option<&str> {
        self.userinfo().0
    }

    pub fn password(&self) -> Option<&str> {
        self.userinfo().1
    }

    /// The host in lower case (a `%zone` keeps its case), `None` when empty.
    pub fn hostname(&self) -> Option<String> {
        let host = self.hostinfo().0;
        if host.is_empty() {
            return None;
        }
        Some(match host.split_once('%') {
            Some((name, zone)) => format!("{}%{zone}", pystr::lower(name)),
            None => pystr::lower(host),
        })
    }

    pub fn port(&self) -> Result<Option<u32>, BadPort> {
        let Some(port) = self.hostinfo().1 else { return Ok(None) };
        if !port.bytes().all(|b| b.is_ascii_digit()) {
            return Err(BadPort);
        }
        // Leading zeros are fine; anything past 65535 is out of range however long.
        let digits = port.trim_start_matches('0');
        if digits.len() > 5 {
            return Err(BadPort);
        }
        let value: u32 = if digits.is_empty() { 0 } else { digits.parse().map_err(|_| BadPort)? };
        if value > 65535 { Err(BadPort) } else { Ok(Some(value)) }
    }
}

/// `urllib.parse.urlunsplit`.
pub fn urlunsplit(scheme: &str, netloc: &str, path: &str, query: &str, fragment: &str) -> String {
    let mut url = path.to_owned();
    if !netloc.is_empty() || (!scheme.is_empty() && USES_NETLOC.contains(&scheme) && !url.starts_with("//")) {
        if !url.is_empty() && !url.starts_with('/') {
            url.insert(0, '/');
        }
        url = format!("//{netloc}{url}");
    }
    if !scheme.is_empty() {
        url = format!("{scheme}:{url}");
    }
    if !query.is_empty() {
        url = format!("{url}?{query}");
    }
    if !fragment.is_empty() {
        url = format!("{url}#{fragment}");
    }
    url
}

fn hex_value(byte: u8) -> Option<u8> {
    (byte as char).to_digit(16).map(|d| d as u8)
}

/// `urllib.parse.unquote`: `%XX` in the ASCII stretches becomes bytes, read as UTF-8 with
/// U+FFFD for what isn't.
fn unquote(text: &str) -> String {
    if !text.contains('%') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut run: Vec<u8> = Vec::new();
    let bytes = text.as_bytes();
    let flush = |run: &mut Vec<u8>, out: &mut String| {
        out.push_str(&String::from_utf8_lossy(run));
        run.clear();
    };
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if !c.is_ascii() {
            flush(&mut run, &mut out);
            out.push(c);
            continue;
        }
        if c == '%'
            && let (Some(hi), Some(lo)) = (
                bytes.get(at + 1).copied().and_then(hex_value),
                bytes.get(at + 2).copied().and_then(hex_value),
            )
        {
            run.push(hi * 16 + lo);
            chars.next();
            chars.next();
            continue;
        }
        run.push(c as u8);
    }
    flush(&mut run, &mut out);
    out
}

/// `urllib.parse.parse_qsl(query, keep_blank_values=True)`.
pub fn parse_qsl(query: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        out.push((unquote(&name.replace('+', " ")), unquote(&value.replace('+', " "))));
    }
    out
}

fn quote_plus(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for &byte in text.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' => out.push(byte as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// `urllib.parse.urlencode(pairs)`.
pub fn urlencode(pairs: &[(String, String)]) -> String {
    pairs.iter().map(|(k, v)| format!("{}={}", quote_plus(k), quote_plus(v))).collect::<Vec<_>>().join("&")
}

fn is_valid_netloc(parts: &SplitResult) -> bool {
    if parts.netloc.chars().any(pystr::is_space) || parts.port().is_err() {
        return false;
    }
    let Some(host) = parts.hostname() else { return false };
    if PyIp::parse(&host).is_some() {
        return true;
    }
    let labels: Vec<&str> = host.trim_end_matches('.').split('.').collect();
    for label in &labels {
        let fits =
            (1..=63).contains(&pystr::len(label)) && label.chars().all(|c| pystr::is_word(c) || c == '-');
        if !fits || !label.chars().any(pystr::is_alnum) {
            return false;
        }
    }
    let last = labels.last().copied().unwrap_or_default();
    !(labels.len() > 1 && (pystr::len(last) < 2 || last.chars().all(pystr::is_digit)))
}

/// `urlparse` takes `;params` off the last path segment for some schemes; rigour reads the path
/// that is left.
fn split_params(parts: &SplitResult) -> (&str, Option<&str>) {
    if USES_PARAMS.contains(&parts.scheme.as_str()) && parts.path.contains(';') {
        let from = parts.path.rfind('/').unwrap_or(0);
        if let Some(i) = parts.path[from..].find(';') {
            return (&parts.path[..from + i], Some(&parts.path[from + i + 1..]));
        }
    }
    (parts.path.as_str(), None)
}

/// `rigour.urls.clean_url`, which is how FollowTheMoney cleans a `url` value: a scheme (http
/// when none is given) and a plausible host are required, and the rest is kept as written.
pub fn clean_url(text: &str) -> Option<String> {
    let parts = urlsplit(text).ok()?;
    if parts.netloc.is_empty() {
        if URL_SCHEMES.contains(&parts.scheme.as_str()) {
            return None;
        }
        if split_params(&parts).0.contains('.') && !text.starts_with("//") {
            return clean_url(&format!("//{text}"));
        }
        return None;
    }
    if !is_valid_netloc(&parts) {
        return None;
    }
    let scheme = if parts.scheme.is_empty() { "http" } else { parts.scheme.as_str() };
    if !URL_SCHEMES.contains(&scheme) {
        return None;
    }
    // Only the path before the `;params` is stripped.
    let (path, params) = split_params(&parts);
    let path = pystr::strip(path);
    let mut path = if path.is_empty() { "/".to_owned() } else { path.to_owned() };
    if let Some(params) = params.filter(|p| !p.is_empty()) {
        path = format!("{path};{params}");
    }
    Some(urlunsplit(scheme, &parts.netloc, &path, &parts.query, &parts.fragment))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dot_only_in_the_params_does_not_make_a_host_name() {
        // Values from rigour 2.5.0 on Python 3.12.13.
        for text in
            ["1http://examp;e.com", "x/y;z.com", "example/a;b.com", "example;x.com/d.e", "example.com;a/b"]
        {
            assert_eq!(clean_url(text), None, "{text}");
        }
        assert_eq!(clean_url("example.com/c;d.e").as_deref(), Some("http://example.com/c;d.e"));
        assert_eq!(clean_url("example.com/a.b/c;d").as_deref(), Some("http://example.com/a.b/c;d"));
        assert_eq!(clean_url("example.com/ a ;p ").as_deref(), Some("http://example.com/ a;p "));
    }

    #[test]
    fn splits_like_python() {
        let parts = urlsplit("HTTPS://User:Pw@Example.COM:8443/a/b?x=1#f").unwrap();
        assert_eq!(parts.scheme, "https");
        assert_eq!(parts.netloc, "User:Pw@Example.COM:8443");
        assert_eq!((parts.username(), parts.password()), (Some("User"), Some("Pw")));
        assert_eq!(parts.hostname().as_deref(), Some("example.com"));
        assert_eq!(parts.port(), Ok(Some(8443)));
        assert_eq!(
            (parts.path.as_str(), parts.query.as_str(), parts.fragment.as_str()),
            ("/a/b", "x=1", "f")
        );
        assert!(urlsplit("http://[::1").is_err());
        assert!(urlsplit("http://[1.2.3.4]/").is_err());
        assert!(urlsplit("http://[::1]80/").is_err() && urlsplit("http://x[::1]/").is_err());
        assert!(urlsplit("http://[u]@example.com/").is_err());
        assert_eq!(urlsplit("http://[::1]:80/").unwrap().hostname().as_deref(), Some("::1"));
        assert_eq!(urlsplit("example.com/x").unwrap().path, "example.com/x");
    }

    #[test]
    fn query_strings_round_trip_like_python() {
        let pairs = parse_qsl("q=a+b&empty=&c=d%2Fe&e=%C3%A9&bad=%ff&&lone");
        assert_eq!(urlencode(&pairs), "q=a+b&empty=&c=d%2Fe&e=%C3%A9&bad=%EF%BF%BD&lone=");
    }
}
