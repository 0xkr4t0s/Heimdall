//! `urllib.parse.urlsplit(value).password`, as the secret guard reads it from settings values and
//! proxy URLs, with the cases where Python raises `ValueError` (unbalanced or invalid brackets, a host
//! that NFKC turns into URL punctuation). The splitting follows the port in `heimdall-egress`, which
//! keeps it private; this crate needs only the password.

use std::net::Ipv6Addr;
use std::str::FromStr;

use unicode_normalization::UnicodeNormalization;

/// Where Python's `urlsplit` raises `ValueError`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidUrl;

/// The password of `url`'s user info: `None` without one (no `@`, or no `:` before it), not
/// percent-decoded, and possibly empty.
pub fn password(url: &str) -> Result<Option<String>, InvalidUrl> {
    let netloc = netloc(url)?;
    let Some((userinfo, _)) = netloc.rsplit_once('@') else { return Ok(None) };
    Ok(userinfo.split_once(':').map(|(_, password)| password.to_owned()))
}

fn netloc(url: &str) -> Result<String, InvalidUrl> {
    // Leading C0 controls and spaces go, then every tab and newline (WHATWG, as Python does).
    let url: String = url
        .trim_start_matches(|c: char| c <= ' ')
        .chars()
        .filter(|c| !matches!(c, '\t' | '\r' | '\n'))
        .collect();
    let mut rest = url.as_str();
    if let Some(colon) = rest.find(':')
        && colon > 0
        && rest.starts_with(|c: char| c.is_ascii_alphabetic())
        && rest[..colon].chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        rest = &rest[colon + 1..];
    }
    let Some(after) = rest.strip_prefix("//") else { return Ok(String::new()) };
    let end = after.find(['/', '?', '#']).unwrap_or(after.len());
    let netloc = &after[..end];
    let (open, close) = (netloc.contains('['), netloc.contains(']'));
    if open != close {
        return Err(InvalidUrl);
    }
    if open {
        check_bracketed_netloc(netloc)?;
    }
    check_nfkc(netloc)?;
    Ok(netloc.to_owned())
}

/// `_checknetloc`: a non-ASCII host that NFKC normalises into `/?#@:` is refused.
fn check_nfkc(netloc: &str) -> Result<(), InvalidUrl> {
    if netloc.is_ascii() {
        return Ok(());
    }
    let n: String = netloc.chars().filter(|c| !matches!(c, '@' | ':' | '#' | '?')).collect();
    let normalised: String = n.nfkc().collect();
    if n == normalised {
        return Ok(());
    }
    if normalised.contains(['/', '?', '#', '@', ':']) { Err(InvalidUrl) } else { Ok(()) }
}

fn check_bracketed_netloc(netloc: &str) -> Result<(), InvalidUrl> {
    let hostinfo = netloc.rsplit_once('@').map_or(netloc, |(_, host)| host);
    let hostname = match hostinfo.split_once('[') {
        Some((before, bracketed)) => {
            if !before.is_empty() {
                return Err(InvalidUrl);
            }
            let (hostname, port) = bracketed.split_once(']').unwrap_or((bracketed, ""));
            if !port.is_empty() && !port.starts_with(':') {
                return Err(InvalidUrl);
            }
            hostname
        }
        None => hostinfo.split_once(':').map_or(hostinfo, |(host, _)| host),
    };
    if hostname.starts_with(['v', 'V']) {
        // IPvFuture: `v<hex>.<anything>`.
        let (version, tail) = hostname[1..].split_once('.').ok_or(InvalidUrl)?;
        let hex = !version.is_empty() && version.chars().all(|c| c.is_ascii_hexdigit());
        return if hex && !tail.is_empty() { Ok(()) } else { Err(InvalidUrl) };
    }
    if parse_ipv6(hostname).is_some() { Ok(()) } else { Err(InvalidUrl) }
}

/// `ipaddress.IPv6Address(text)`: an optional `%zone` that is not empty and holds no second `%`.
fn parse_ipv6(text: &str) -> Option<Ipv6Addr> {
    let address = match text.split_once('%') {
        Some((_, zone)) if zone.is_empty() || zone.contains('%') => return None,
        Some((address, _)) => address,
        None => text,
    };
    Ipv6Addr::from_str(address).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_as_python_reads_them() {
        assert_eq!(password("http://u:p@h"), Ok(Some("p".to_owned())));
        assert_eq!(password("http://u:@h"), Ok(Some(String::new())));
        assert_eq!(password("http://u@h"), Ok(None));
        assert_eq!(password("http:/u:p@h"), Ok(None));
        assert_eq!(password("x y://u:p@h"), Ok(None));
        assert_eq!(password("http://u:p@[::1]:5"), Ok(Some("p".to_owned())));
        assert_eq!(password("http://u:p@[bad"), Err(InvalidUrl));
        assert_eq!(password("http://u:p@ex\u{ff0f}ample"), Err(InvalidUrl));
    }
}
