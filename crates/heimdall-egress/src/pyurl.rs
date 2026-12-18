//! The part of Python's `urllib.parse.urlsplit` the reference code relies on: scheme, user info,
//! host and port, split the way Python 3.12 splits them. The proxy and URL checks were written
//! against those results, so a different URL parser would accept and refuse different strings.

use std::net::{Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

/// Where Python raises `ValueError` (unbalanced or invalid brackets, a port that is no number).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InvalidUrl;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SplitUrl {
    pub scheme: String,
    netloc: String,
}

pub(crate) fn urlsplit(url: &str) -> Result<SplitUrl, InvalidUrl> {
    // Leading C0 controls and spaces go, then every tab and newline (WHATWG, as Python does).
    let url: String = url
        .trim_start_matches(|c: char| c <= ' ')
        .chars()
        .filter(|c| !matches!(c, '\t' | '\r' | '\n'))
        .collect();
    let mut rest = url.as_str();
    let mut scheme = String::new();
    if let Some(colon) = rest.find(':')
        && colon > 0
        && rest.starts_with(|c: char| c.is_ascii_alphabetic())
        && rest[..colon].chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        scheme = rest[..colon].to_ascii_lowercase();
        rest = &rest[colon + 1..];
    }
    let mut netloc = "";
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        netloc = &after[..end];
        let (open, close) = (netloc.contains('['), netloc.contains(']'));
        if open != close {
            return Err(InvalidUrl);
        }
        if open {
            check_bracketed_netloc(netloc)?;
        }
    }
    Ok(SplitUrl { scheme, netloc: netloc.to_owned() })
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
        // Python's `.+` does not match a newline, which can't be here: urlsplit removed them.
        return if hex && !tail.is_empty() { Ok(()) } else { Err(InvalidUrl) };
    }
    match parse_ipv6(hostname) {
        Some(_) => Ok(()),
        None => Err(InvalidUrl),
    }
}

/// `ipaddress.IPv6Address(text)`: an optional `%zone` that is not empty and holds no second `%`.
pub(crate) fn parse_ipv6(text: &str) -> Option<Ipv6Addr> {
    let address = match text.split_once('%') {
        Some((_, zone)) if zone.is_empty() || zone.contains('%') => return None,
        Some((address, _)) => address,
        None => text,
    };
    Ipv6Addr::from_str(address).ok()
}

/// `ipaddress.IPv4Address(text)`: four decimal octets, no leading zeros.
pub(crate) fn parse_ipv4(text: &str) -> Option<Ipv4Addr> {
    Ipv4Addr::from_str(text).ok()
}

impl SplitUrl {
    fn hostinfo(&self) -> (&str, Option<&str>) {
        let hostinfo = self.netloc.rsplit_once('@').map_or(self.netloc.as_str(), |(_, host)| host);
        let (hostname, port) = match hostinfo.split_once('[') {
            Some((_, bracketed)) => {
                let (hostname, port) = bracketed.split_once(']').unwrap_or((bracketed, ""));
                (hostname, port.split_once(':').map_or("", |(_, port)| port))
            }
            None => hostinfo.split_once(':').unwrap_or((hostinfo, "")),
        };
        (hostname, (!port.is_empty()).then_some(port))
    }

    /// Lowercased, without brackets; a `%zone` keeps its case. `None` when empty.
    pub fn hostname(&self) -> Option<String> {
        let (hostname, _) = self.hostinfo();
        if hostname.is_empty() {
            return None;
        }
        Some(match hostname.split_once('%') {
            Some((host, zone)) => format!("{}%{zone}", host.to_lowercase()),
            None => hostname.to_lowercase(),
        })
    }

    /// Python raises `ValueError` for a port that is not ASCII digits or is above 65535.
    pub fn port(&self) -> Result<Option<u16>, InvalidUrl> {
        match self.hostinfo().1 {
            None => Ok(None),
            Some(port) if port.bytes().all(|b| b.is_ascii_digit()) => {
                // Leading zeros are fine in Python's `int()`; a long run of digits is out of range.
                let digits = port.trim_start_matches('0');
                if digits.is_empty() { Ok(Some(0)) } else { digits.parse().map(Some).map_err(|_| InvalidUrl) }
            }
            Some(_) => Err(InvalidUrl),
        }
    }

    fn userinfo(&self) -> Option<&str> {
        self.netloc.rsplit_once('@').map(|(userinfo, _)| userinfo)
    }

    /// Not percent-decoded, as in Python.
    pub fn username(&self) -> Option<&str> {
        self.userinfo().map(|info| info.split_once(':').map_or(info, |(user, _)| user))
    }

    pub fn password(&self) -> Option<&str> {
        self.userinfo().and_then(|info| info.split_once(':')).map(|(_, password)| password)
    }
}

/// Python's `repr()` of a string, for error messages that quote a name the way the reference does.
pub(crate) fn py_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') { '"' } else { '\'' };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            // Python also escapes non-ASCII characters it calls unprintable; controls are the ones
            // that can matter in a log line.
            c if c.is_control() => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}
