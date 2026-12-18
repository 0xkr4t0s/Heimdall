//! `urllib.parse.urljoin` of CPython 3.12, for the links of saved result pages: how a relative or
//! protocol-relative `href` resolves against the page, exactly as the reference resolves it (which
//! is not always as a browser would). `urljoin` raises `ValueError` for a netloc with unbalanced or
//! invalid brackets and for one that changes under NFKC; here that is an `Err`.

use std::net::{Ipv4Addr, Ipv6Addr};

use unicode_normalization::UnicodeNormalization;

const USES_RELATIVE: [&str; 20] = [
    "", "ftp", "http", "gopher", "nntp", "imap", "wais", "file", "https", "shttp", "mms", "prospero", "rtsp",
    "rtsps", "rtspu", "sftp", "svn", "svn+ssh", "ws", "wss",
];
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct Parts {
    scheme: String,
    netloc: String,
    path: String,
    params: String,
    query: String,
    fragment: String,
}

fn is_scheme_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')
}

fn split_netloc(url: &str, start: usize) -> (String, String) {
    let delim = url[start..].find(['/', '?', '#']).map_or(url.len(), |i| i + start);
    (url[start..delim].to_owned(), url[delim..].to_owned())
}

fn check_bracketed_host(hostname: &str) -> Result<(), String> {
    if let Some(rest) = hostname.strip_prefix('v') {
        // \Av[a-fA-F0-9]+\..+\Z
        let (hex, tail) = rest.split_once('.').ok_or("IPvFuture address is invalid")?;
        if hex.is_empty()
            || !hex.bytes().all(|b| b.is_ascii_hexdigit())
            || tail.is_empty()
            || tail.contains('\n')
        {
            return Err("IPvFuture address is invalid".to_owned());
        }
        return Ok(());
    }
    if hostname.parse::<Ipv4Addr>().is_ok() {
        return Err("An IPv4 address cannot be in brackets".to_owned());
    }
    let address =
        hostname.split_once('%').map_or(hostname, |(a, scope)| if scope.is_empty() { "" } else { a });
    address
        .parse::<Ipv6Addr>()
        .map(|_| ())
        .map_err(|_| format!("{hostname:?} does not appear to be an IPv4 or IPv6 address"))
}

fn check_bracketed_netloc(netloc: &str) -> Result<(), String> {
    let host_port = netloc.rsplit_once('@').map_or(netloc, |(_, h)| h);
    let hostname = match host_port.split_once('[') {
        Some((before, bracketed)) => {
            if !before.is_empty() {
                return Err("Invalid IPv6 URL".to_owned());
            }
            let (hostname, port) = bracketed.split_once(']').unwrap_or((bracketed, ""));
            if !port.is_empty() && !port.starts_with(':') {
                return Err("Invalid IPv6 URL".to_owned());
            }
            hostname
        }
        None => host_port.split_once(':').map_or(host_port, |(h, _)| h),
    };
    check_bracketed_host(hostname)
}

fn check_netloc(netloc: &str) -> Result<(), String> {
    if netloc.is_empty() || netloc.is_ascii() {
        return Ok(());
    }
    let n: String = netloc.chars().filter(|c| !matches!(c, '@' | ':' | '#' | '?')).collect();
    let normalized: String = n.nfkc().collect();
    if n == normalized {
        return Ok(());
    }
    if normalized.contains(['/', '?', '#', '@', ':']) {
        return Err(format!("netloc '{netloc}' contains invalid characters under NFKC normalization"));
    }
    Ok(())
}

/// `urlsplit(url, scheme)`.
fn urlsplit(url: &str, default_scheme: &str) -> Result<(String, String, String, String, String), String> {
    let c0 = |c: char| c <= ' ';
    let mut url: String =
        url.trim_start_matches(c0).chars().filter(|c| !matches!(c, '\t' | '\r' | '\n')).collect();
    let mut scheme: String =
        default_scheme.trim_matches(c0).chars().filter(|c| !matches!(c, '\t' | '\r' | '\n')).collect();
    let mut netloc = String::new();
    let mut query = String::new();
    let mut fragment = String::new();
    if let Some(i) = url.find(':')
        && i > 0
        && url.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && url[..i].chars().all(is_scheme_char)
    {
        scheme = url[..i].to_lowercase();
        url = url[i + 1..].to_owned();
    }
    if url.starts_with("//") {
        let (n, rest) = split_netloc(&url, 2);
        netloc = n;
        url = rest;
        let (open, close) = (netloc.contains('['), netloc.contains(']'));
        if open != close {
            return Err("Invalid IPv6 URL".to_owned());
        }
        if open && close {
            check_bracketed_netloc(&netloc)?;
        }
    }
    if let Some((u, f)) = url.split_once('#') {
        fragment = f.to_owned();
        url = u.to_owned();
    }
    if let Some((u, q)) = url.split_once('?') {
        query = q.to_owned();
        url = u.to_owned();
    }
    check_netloc(&netloc)?;
    Ok((scheme, netloc, url, query, fragment))
}

fn split_params(url: &str) -> (String, String) {
    let i = if url.contains('/') {
        let after = url.rfind('/').unwrap_or(0);
        match url[after..].find(';') {
            Some(j) => after + j,
            None => return (url.to_owned(), String::new()),
        }
    } else {
        match url.find(';') {
            Some(j) => j,
            None => return (url.to_owned(), String::new()),
        }
    };
    (url[..i].to_owned(), url[i + 1..].to_owned())
}

fn urlparse(url: &str, scheme: &str) -> Result<Parts, String> {
    let (scheme, netloc, path, query, fragment) = urlsplit(url, scheme)?;
    let (path, params) = if USES_PARAMS.contains(&scheme.as_str()) && path.contains(';') {
        split_params(&path)
    } else {
        (path, String::new())
    };
    Ok(Parts { scheme, netloc, path, params, query, fragment })
}

fn urlunsplit(scheme: &str, netloc: &str, path: &str, query: &str, fragment: &str) -> String {
    let mut url = path.to_owned();
    if !netloc.is_empty() {
        if !url.is_empty() && !url.starts_with('/') {
            url = format!("/{url}");
        }
        url = format!("//{netloc}{url}");
    } else if url.starts_with("//")
        || (!scheme.is_empty() && USES_NETLOC.contains(&scheme) && (url.is_empty() || url.starts_with('/')))
    {
        url = format!("//{url}");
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

fn urlunparse(p: &Parts) -> String {
    let path = if p.params.is_empty() { p.path.clone() } else { format!("{};{}", p.path, p.params) };
    urlunsplit(&p.scheme, &p.netloc, &path, &p.query, &p.fragment)
}

/// `urljoin(base, url)`.
pub fn urljoin(base: &str, url: &str) -> Result<String, String> {
    if base.is_empty() {
        return Ok(url.to_owned());
    }
    if url.is_empty() {
        return Ok(base.to_owned());
    }
    let b = urlparse(base, "")?;
    let mut u = urlparse(url, &b.scheme)?;
    if u.scheme != b.scheme || !USES_RELATIVE.contains(&u.scheme.as_str()) {
        return Ok(url.to_owned());
    }
    if USES_NETLOC.contains(&u.scheme.as_str()) {
        if !u.netloc.is_empty() {
            return Ok(urlunparse(&u));
        }
        u.netloc = b.netloc.clone();
    }
    if u.path.is_empty() && u.params.is_empty() {
        u.path = b.path.clone();
        u.params = b.params.clone();
        if u.query.is_empty() {
            u.query = b.query.clone();
        }
        return Ok(urlunparse(&u));
    }
    let mut base_parts: Vec<&str> = b.path.split('/').collect();
    if base_parts.last().is_some_and(|last| !last.is_empty()) {
        base_parts.pop();
    }
    let segments: Vec<&str> = if u.path.starts_with('/') {
        u.path.split('/').collect()
    } else {
        let mut segments: Vec<&str> = base_parts;
        segments.extend(u.path.split('/'));
        // Empty segments between the first and the last would double slashes.
        if segments.len() > 2 {
            let last = segments.len() - 1;
            let middle: Vec<&str> = segments[1..last].iter().copied().filter(|s| !s.is_empty()).collect();
            let (first, end) = (segments[0], segments[last]);
            segments = std::iter::once(first).chain(middle).chain(std::iter::once(end)).collect();
        }
        segments
    };
    let mut resolved: Vec<&str> = Vec::new();
    for seg in &segments {
        match *seg {
            ".." => {
                resolved.pop();
            }
            "." => {}
            other => resolved.push(other),
        }
    }
    if segments.last().is_some_and(|last| *last == "." || *last == "..") {
        resolved.push("");
    }
    let joined = resolved.join("/");
    u.path = if joined.is_empty() { "/".to_owned() } else { joined };
    u.params = u.params.clone();
    Ok(urlunparse(&u))
}

#[cfg(test)]
mod tests {
    use super::urljoin;

    #[test]
    fn joins_as_python_joins() {
        let base = "https://example.org/a/b/c?q=1";
        for (url, want) in [
            ("d", "https://example.org/a/b/d"),
            ("../d", "https://example.org/a/d"),
            ("//cdn.example/x.png", "https://cdn.example/x.png"),
            ("/root", "https://example.org/root"),
            ("?z=2", "https://example.org/a/b/c?z=2"),
            ("#f", "https://example.org/a/b/c?q=1#f"),
            ("../../../../x", "https://example.org/x"),
            ("mailto:a@b", "mailto:a@b"),
            ("", base),
            (" http://other/", " http://other/"),
        ] {
            assert_eq!(urljoin(base, url).unwrap(), want, "{url}");
        }
        assert!(urljoin(base, "//[::1/x").is_err());
    }
}
