//! `urllib.parse.urljoin(base, name)` (Python 3.12) for the one case the basemap fetch needs: a
//! relative name without `:`, `/`, `?`, `#` or `;` (a build key such as `20261217.pmtiles`) joined
//! onto the configured `build_base_url`.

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

/// `urljoin(base, name)` for a plain relative `name`.
pub fn urljoin(base: &str, name: &str) -> String {
    if base.is_empty() {
        return name.to_owned();
    }
    if name.is_empty() {
        return base.to_owned();
    }
    // urlsplit: leading C0 controls and spaces go, tabs and newlines anywhere go.
    let cleaned: String = base
        .trim_start_matches(|c: char| c <= ' ')
        .chars()
        .filter(|c| !matches!(c, '\t' | '\r' | '\n'))
        .collect();
    let mut rest = cleaned.as_str();
    let mut scheme = String::new();
    if let Some(i) = rest.find(':') {
        let candidate = &rest[..i];
        let first_alpha = candidate.chars().next().is_some_and(|c| c.is_ascii_alphabetic());
        if i > 0
            && first_alpha
            && candidate.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        {
            scheme = candidate.to_ascii_lowercase();
            rest = &rest[i + 1..];
        }
    }
    if !USES_RELATIVE.contains(&scheme.as_str()) {
        return name.to_owned();
    }
    let mut netloc = "";
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        netloc = &after[..end];
        rest = &after[end..];
    }
    let rest = rest.split_once('#').map_or(rest, |(r, _)| r);
    let mut path = rest.split_once('?').map_or(rest, |(r, _)| r);
    if USES_PARAMS.contains(&scheme.as_str()) && path.contains(';') {
        let cut = match path.rfind('/') {
            Some(slash) => path[slash..].find(';').map(|i| slash + i),
            None => path.find(';'),
        };
        if let Some(i) = cut {
            path = &path[..i];
        }
    }
    let netloc = if USES_NETLOC.contains(&scheme.as_str()) { netloc } else { "" };

    let mut base_parts: Vec<&str> = path.split('/').collect();
    if base_parts.last().is_some_and(|p| !p.is_empty()) {
        base_parts.pop();
    }
    let mut segments: Vec<&str> = base_parts;
    segments.extend(name.split('/'));
    if segments.len() > 2 {
        let last = segments.len() - 1;
        let middle: Vec<&str> = segments[1..last].iter().copied().filter(|s| !s.is_empty()).collect();
        let (first, tail) = (segments[0], segments[last]);
        segments = std::iter::once(first).chain(middle).chain(std::iter::once(tail)).collect();
    }
    let mut resolved: Vec<&str> = Vec::new();
    for seg in &segments {
        match *seg {
            ".." => {
                resolved.pop();
            }
            "." => {}
            s => resolved.push(s),
        }
    }
    if matches!(segments.last(), Some(&".") | Some(&"..")) {
        resolved.push("");
    }
    let mut url = resolved.join("/");
    if url.is_empty() {
        url = "/".to_owned();
    }
    if !netloc.is_empty()
        || (!scheme.is_empty() && USES_NETLOC.contains(&scheme.as_str()) && !url.starts_with("//"))
    {
        if !url.starts_with('/') {
            url.insert(0, '/');
        }
        url = format!("//{netloc}{url}");
    }
    if !scheme.is_empty() {
        url = format!("{scheme}:{url}");
    }
    url
}

#[cfg(test)]
mod tests {
    use super::urljoin;

    #[test]
    fn joins_as_python() {
        assert_eq!(
            urljoin("https://build.protomaps.com/", "1.pmtiles"),
            "https://build.protomaps.com/1.pmtiles"
        );
        assert_eq!(urljoin("https://b.example.org", "1.pmtiles"), "https://b.example.org/1.pmtiles");
        assert_eq!(
            urljoin("https://b.example.org/a/b?q=1#f", "1.pmtiles"),
            "https://b.example.org/a/1.pmtiles"
        );
        assert_eq!(
            urljoin("https://b.example.org//a//b/", "1.pmtiles"),
            "https://b.example.org/a/b/1.pmtiles"
        );
        assert_eq!(urljoin("HTTPS://b.example.org/x/../y/", "1"), "https://b.example.org/y/1");
        assert_eq!(urljoin("foo://b/x/", "1"), "1");
    }
}
