//! `domain_of` and the part of Python's `urllib.parse.urlsplit` it uses (`.hostname`), as Python
//! 3.12 computes them.

use std::net::Ipv6Addr;

use heimdall_ftm::normalize::registrable_domain;

/// `urlsplit` raised `ValueError` (brackets that don't pair, or a bracketed host that isn't an
/// IPv6 address).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Invalid IPv6 URL")]
pub struct InvalidUrl;

/// The page's registrable domain, or its host when it has none or can't be normalised; `None`
/// without a host. Python's `domain_of`.
pub fn domain_of(url: &str) -> Result<Option<String>, InvalidUrl> {
    let Some(host) = hostname(url)? else { return Ok(None) };
    Ok(Some(match registrable_domain(&host) {
        Ok(Some(domain)) if !domain.is_empty() => domain,
        _ => host,
    }))
}

/// `urlsplit(url).hostname`.
pub fn hostname(url: &str) -> Result<Option<String>, InvalidUrl> {
    let Some(netloc) = netloc(url)? else { return Ok(None) };
    let hostinfo = netloc.rsplit_once('@').map_or(netloc.as_str(), |(_, h)| h);
    let host = match hostinfo.split_once('[') {
        Some((_, bracketed)) => bracketed.split_once(']').map_or(bracketed, |(h, _)| h),
        None => hostinfo.split_once(':').map_or(hostinfo, |(h, _)| h),
    };
    if host.is_empty() {
        return Ok(None);
    }
    Ok(Some(match host.split_once('%') {
        Some((name, zone)) => format!("{}%{zone}", name.to_lowercase()),
        None => host.to_lowercase(),
    }))
}

const SCHEME_CHARS: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789+-.";

/// The netloc `urlsplit` finds, checked as it checks it; `None` when the URL has no `//`.
fn netloc(url: &str) -> Result<Option<String>, InvalidUrl> {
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
    let Some(after) = rest.strip_prefix("//") else { return Ok(None) };
    let end = after.find(['/', '?', '#']).unwrap_or(after.len());
    let netloc = &after[..end];
    let (open, close) = (netloc.contains('['), netloc.contains(']'));
    if open != close {
        return Err(InvalidUrl);
    }
    if open {
        check_bracketed(netloc)?;
    }
    Ok(Some(netloc.to_owned()))
}

/// `_check_bracketed_netloc` (Python 3.12.3): the host, bracketed or not, must then pass
/// `_check_bracketed_host`.
fn check_bracketed(netloc: &str) -> Result<(), InvalidUrl> {
    let host_and_port = netloc.rsplit_once('@').map_or(netloc, |(_, h)| h);
    let host = match host_and_port.split_once('[') {
        Some((before, bracketed)) => {
            if !before.is_empty() {
                return Err(InvalidUrl);
            }
            let (host, port) = bracketed.split_once(']').unwrap_or((bracketed, ""));
            if !port.is_empty() && !port.starts_with(':') {
                return Err(InvalidUrl);
            }
            host
        }
        None => host_and_port.split_once(':').map_or(host_and_port, |(h, _)| h),
    };
    check_bracketed_host(host)
}

/// `_check_bracketed_host`: an IPvFuture (`v<hex>+.<anything but a newline>+`) or an IPv6 address
/// (`ipaddress.ip_address`, which also takes a `%scope`); an IPv4 address or anything else raises.
fn check_bracketed_host(host: &str) -> Result<(), InvalidUrl> {
    if let Some(future) = host.strip_prefix('v') {
        let ok = future.split_once('.').is_some_and(|(version, rest)| {
            !version.is_empty()
                && version.bytes().all(|b| b.is_ascii_hexdigit())
                && !rest.is_empty()
                && !rest.contains('\n')
        });
        return if ok { Ok(()) } else { Err(InvalidUrl) };
    }
    let (address, scope) = match host.split_once('%') {
        Some((a, s)) => (a, Some(s)),
        None => (host, None),
    };
    if scope.is_some_and(|s| s.is_empty() || s.contains('%') || s.contains('/')) {
        return Err(InvalidUrl);
    }
    address.parse::<Ipv6Addr>().map(|_| ()).map_err(|_| InvalidUrl)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostnames() {
        assert_eq!(hostname("https://User:pw@Ex.COM:8080/p").unwrap().as_deref(), Some("ex.com"));
        assert_eq!(hostname("http://[::1]:80/").unwrap().as_deref(), Some("::1"));
        assert_eq!(hostname("http://[::1"), Err(InvalidUrl));
        assert_eq!(hostname("not a url").unwrap(), None);
        assert_eq!(hostname("https:///x").unwrap(), None);
    }
}
