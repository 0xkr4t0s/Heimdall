//! Refuses URLs that point inside the platform's own network, before any request (06 §8).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use heimdall_core::AdapterError;

use crate::pyurl::{parse_ipv4, parse_ipv6, py_repr, urlsplit};
use crate::route::ResolvedRoute;

/// Whether the URL's host is an onion service's (`….onion`).
pub fn is_onion_url(url: &str) -> bool {
    let host = urlsplit(url).ok().and_then(|parts| parts.hostname()).unwrap_or_default();
    host.trim_matches('.').to_lowercase().ends_with(".onion")
}

/// [`check_public_url`] for a request on `route`: an onion address passes on the Tor route only.
pub fn check_url_on(route: &ResolvedRoute, url: &str) -> Result<(), AdapterError> {
    if route.is_tor() && is_onion_url(url) { Ok(()) } else { check_public_url(url) }
}

/// Internal services have dot-less Docker names (redis, postgres, api) or private addresses.
///
/// Ported as written: a host that is neither an IPv4 nor an IPv6 address counts as a name, and a
/// name with a dot that doesn't end in `.local`, `.internal` or `.localhost` is public. "Public
/// address" is `ipaddress.ip_address(host).is_global` of Python 3.12.13 and later.
///
/// Unlike the reference it also refuses onion addresses (W2.16): asked for on another route, one
/// would only tell that route's DNS which service the operator looks at. What runs over Tor uses
/// [`check_url_on`].
pub fn check_public_url(url: &str) -> Result<(), AdapterError> {
    // Python raises ValueError on such a URL; here it is refused like a URL without a host.
    let no_host = || AdapterError::invalid_input("URL has no host");
    let parts = urlsplit(url).map_err(|_| no_host())?;
    let host = parts.hostname().unwrap_or_default();
    let host = host.trim_matches('.').to_lowercase();
    if host.is_empty() {
        return Err(no_host());
    }
    let ip = parse_ipv4(&host).map(IpAddr::V4).or_else(|| parse_ipv6(&host).map(IpAddr::V6));
    match ip {
        None if host.ends_with(".onion") => Err(AdapterError::invalid_input(format!(
            "refusing onion address {}: it is reached over Tor only",
            py_repr(&host)
        ))),
        None => {
            let internal = !host.contains('.')
                || [".local", ".internal", ".localhost"].iter().any(|suffix| host.ends_with(suffix));
            if internal {
                return Err(AdapterError::invalid_input(format!(
                    "refusing internal host {}",
                    py_repr(&host)
                )));
            }
            Ok(())
        }
        Some(ip) if is_global(ip) => Ok(()),
        Some(_) => Err(AdapterError::invalid_input(format!("refusing non-public address {host}"))),
    }
}

/// `ipaddress.ip_address(x).is_global` of Python 3.12.13 and later (the IANA special-purpose
/// registries).
pub(crate) fn is_global(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => !in_v4(ip, [100, 64, 0, 0], 10) && !is_private_v4(ip),
        // An IPv4-mapped address (`::ffff:a.b.c.d`) answers for the address it holds, as current
        // Python 3.12 and 3.13 releases do (3.12.13 checked; the image runs 3.12.15).
        IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
            Some(embedded) => is_global(IpAddr::V4(embedded)),
            None => !is_private_v6(ip),
        },
    }
}

fn in_v4(ip: Ipv4Addr, network: [u8; 4], prefix: u32) -> bool {
    let mask = if prefix == 0 { 0 } else { u32::MAX << (32 - prefix) };
    u32::from(ip) & mask == u32::from(Ipv4Addr::from(network))
}

fn in_v6(ip: Ipv6Addr, network: [u16; 8], prefix: u32) -> bool {
    let mask = if prefix == 0 { 0 } else { u128::MAX << (128 - prefix) };
    u128::from(ip) & mask == u128::from(Ipv6Addr::from(network))
}

fn is_private_v4(ip: Ipv4Addr) -> bool {
    const PRIVATE: [([u8; 4], u32); 14] = [
        ([0, 0, 0, 0], 8),
        ([10, 0, 0, 0], 8),
        ([127, 0, 0, 0], 8),
        ([169, 254, 0, 0], 16),
        ([172, 16, 0, 0], 12),
        ([192, 0, 0, 0], 24),
        ([192, 0, 0, 170], 31),
        ([192, 0, 2, 0], 24),
        ([192, 168, 0, 0], 16),
        ([198, 18, 0, 0], 15),
        ([198, 51, 100, 0], 24),
        ([203, 0, 113, 0], 24),
        ([240, 0, 0, 0], 4),
        ([255, 255, 255, 255], 32),
    ];
    const EXCEPTIONS: [([u8; 4], u32); 2] = [([192, 0, 0, 9], 32), ([192, 0, 0, 10], 32)];
    PRIVATE.iter().any(|(net, prefix)| in_v4(ip, *net, *prefix))
        && !EXCEPTIONS.iter().any(|(net, prefix)| in_v4(ip, *net, *prefix))
}

fn is_private_v6(ip: Ipv6Addr) -> bool {
    const PRIVATE: [([u16; 8], u32); 11] = [
        ([0, 0, 0, 0, 0, 0, 0, 1], 128),
        ([0, 0, 0, 0, 0, 0, 0, 0], 128),
        ([0, 0, 0, 0, 0, 0xffff, 0, 0], 96),
        ([0x64, 0xff9b, 1, 0, 0, 0, 0, 0], 48),
        ([0x100, 0, 0, 0, 0, 0, 0, 0], 64),
        ([0x2001, 0, 0, 0, 0, 0, 0, 0], 23),
        ([0x2001, 0xdb8, 0, 0, 0, 0, 0, 0], 32),
        ([0x2002, 0, 0, 0, 0, 0, 0, 0], 16),
        ([0x3fff, 0, 0, 0, 0, 0, 0, 0], 20),
        ([0xfc00, 0, 0, 0, 0, 0, 0, 0], 7),
        ([0xfe80, 0, 0, 0, 0, 0, 0, 0], 10),
    ];
    const EXCEPTIONS: [([u16; 8], u32); 6] = [
        ([0x2001, 1, 0, 0, 0, 0, 0, 1], 128),
        ([0x2001, 1, 0, 0, 0, 0, 0, 2], 128),
        ([0x2001, 3, 0, 0, 0, 0, 0, 0], 32),
        ([0x2001, 4, 0x112, 0, 0, 0, 0, 0], 48),
        ([0x2001, 0x20, 0, 0, 0, 0, 0, 0], 28),
        ([0x2001, 0x30, 0, 0, 0, 0, 0, 0], 28),
    ];
    // `::ffff:0:0/96` is in Python's list, but `is_global` never reaches it: mapped addresses are
    // answered for above.
    PRIVATE.iter().any(|(net, prefix)| in_v6(ip, *net, *prefix))
        && !EXCEPTIONS.iter().any(|(net, prefix)| in_v6(ip, *net, *prefix))
}
