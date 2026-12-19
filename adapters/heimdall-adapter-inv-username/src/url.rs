//! The URL helpers `_emit` uses: `canonical_url` (from `heimdall-ftm`), `domain_of` (the
//! reference's `heimdall.fusion.fuse.domain_of`, ported as `heimdall_fusion::url` ports it) and
//! whether Python's `urlsplit` raises `ValueError` on the link, which both functions call and the
//! reference doesn't catch.

use heimdall_adapter_sdk::pyurl::urljoin;
use heimdall_ftm::normalize::registrable_domain;

/// `urlsplit(url)` raises `ValueError` (brackets that don't pair, a bracketed host that isn't an
/// IPv6 address, a netloc that changes under NFKC): `urljoin(url, url)` splits `url` and nothing
/// else can fail.
pub fn urlsplit_error(url: &str) -> Option<String> {
    urljoin(url, url).err()
}

/// The page's registrable domain, or its host when it has none or can't be normalised; `None`
/// without a host. Call it on a URL [`urlsplit_error`] passed.
pub fn domain_of(url: &str) -> Option<String> {
    let host = hostname(url)?;
    Some(match registrable_domain(&host) {
        Ok(Some(domain)) if !domain.is_empty() => domain,
        _ => host,
    })
}

const SCHEME_CHARS: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789+-.";

/// `urlsplit(url).hostname`.
pub fn hostname(url: &str) -> Option<String> {
    let url: String = url
        .trim_start_matches(|c: char| c <= ' ')
        .chars()
        .filter(|c| !matches!(c, '\t' | '\r' | '\n'))
        .collect();
    let mut rest = url.as_str();
    if let Some(i) = rest.find(':')
        && i > 0
        && rest.as_bytes()[0].is_ascii_alphabetic()
        && rest[..i].chars().all(|c| SCHEME_CHARS.contains(c))
    {
        rest = &rest[i + 1..];
    }
    let after = rest.strip_prefix("//")?;
    let end = after.find(['/', '?', '#']).unwrap_or(after.len());
    let netloc = &after[..end];
    let hostinfo = netloc.rsplit_once('@').map_or(netloc, |(_, h)| h);
    let host = match hostinfo.split_once('[') {
        Some((_, bracketed)) => bracketed.split_once(']').map_or(bracketed, |(h, _)| h),
        None => hostinfo.split_once(':').map_or(hostinfo, |(h, _)| h),
    };
    if host.is_empty() {
        return None;
    }
    Some(match host.split_once('%') {
        Some((name, zone)) => format!("{}%{zone}", name.to_lowercase()),
        None => host.to_lowercase(),
    })
}
