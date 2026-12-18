//! Python's `ipaddress.ip_address`: what it accepts and how it prints. Rust's parser and printer
//! differ at the edges (a scope id isn't parsed), and the
//! printed form is what the graph stores and pivots on.

/// An address as `ipaddress.ip_address` parsed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PyIp {
    V4(u32),
    V6 { bits: u128, scope: Option<String> },
}

impl PyIp {
    /// `ipaddress.ip_address(text)`; no surrounding whitespace is allowed.
    pub fn parse(text: &str) -> Option<Self> {
        if let Some(v4) = parse_v4(text) {
            return Some(Self::V4(v4));
        }
        parse_v6(text)
    }

    /// The IPv4 address inside an IPv4-mapped IPv6 address (`::ffff:192.0.2.1`).
    pub fn ipv4_mapped(&self) -> Option<Self> {
        match self {
            Self::V6 { bits, .. } if bits >> 32 == 0xffff => Some(Self::V4(*bits as u32)),
            _ => None,
        }
    }

    /// `str(address)`: dotted for IPv4, the compressed form for IPv6, with its scope id.
    pub fn compressed(&self) -> String {
        match self {
            Self::V4(bits) => {
                let [a, b, c, d] = bits.to_be_bytes();
                format!("{a}.{b}.{c}.{d}")
            }
            Self::V6 { bits, scope } => {
                // Python 3.12.13 and later (and 3.13) print an IPv4-mapped address with its last
                // 32 bits dotted; older 3.12 releases printed them as two hex groups.
                let text = if bits >> 32 == 0xffff {
                    let [a, b, c, d] = (*bits as u32).to_be_bytes();
                    format!("::ffff:{a}.{b}.{c}.{d}")
                } else {
                    compress_v6(*bits)
                };
                match scope {
                    Some(scope) => format!("{text}%{scope}"),
                    None => text,
                }
            }
        }
    }
}

fn parse_v4(text: &str) -> Option<u32> {
    let octets: Vec<&str> = text.split('.').collect();
    if octets.len() != 4 {
        return None;
    }
    let mut bits: u32 = 0;
    for octet in octets {
        let valid = !octet.is_empty()
            && octet.len() <= 3
            && octet.bytes().all(|b| b.is_ascii_digit())
            && (octet == "0" || !octet.starts_with('0'));
        if !valid {
            return None;
        }
        let value: u32 = octet.parse().ok()?;
        if value > 255 {
            return None;
        }
        bits = (bits << 8) | value;
    }
    Some(bits)
}

fn parse_hextet(text: &str) -> Option<u128> {
    if text.is_empty() || text.len() > 4 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u128::from_str_radix(text, 16).ok()
}

fn parse_v6(text: &str) -> Option<PyIp> {
    if text.contains('/') {
        return None;
    }
    let (address, scope) = match text.split_once('%') {
        None => (text, None),
        Some((_, scope)) if scope.is_empty() || scope.contains('%') => return None,
        Some((address, scope)) => (address, Some(scope.to_owned())),
    };
    if address.is_empty() {
        return None;
    }
    let mut parts: Vec<String> = address.split(':').map(str::to_owned).collect();
    if parts.len() < 3 {
        return None;
    }
    if parts.last().is_some_and(|last| last.contains('.')) {
        let v4 = parse_v4(&parts.pop()?)?;
        parts.push(format!("{:x}", v4 >> 16));
        parts.push(format!("{:x}", v4 & 0xffff));
    }
    if parts.len() > 9 {
        return None;
    }
    let mut skip_index = None;
    for (i, part) in parts.iter().enumerate().take(parts.len() - 1).skip(1) {
        if part.is_empty() {
            if skip_index.is_some() {
                return None; // at most one '::'
            }
            skip_index = Some(i);
        }
    }
    let (parts_hi, parts_lo, parts_skipped) = match skip_index {
        Some(skip) => {
            let mut hi = skip;
            let mut lo = parts.len() - skip - 1;
            if parts[0].is_empty() {
                hi -= 1;
                if hi > 0 {
                    return None; // a leading ':' only as part of '::'
                }
            }
            if parts[parts.len() - 1].is_empty() {
                lo -= 1;
                if lo > 0 {
                    return None;
                }
            }
            if hi + lo > 7 {
                return None;
            }
            (hi, lo, 8 - (hi + lo))
        }
        None => {
            if parts.len() != 8 || parts[0].is_empty() || parts[7].is_empty() {
                return None;
            }
            (8, 0, 0)
        }
    };
    let mut bits: u128 = 0;
    for part in &parts[..parts_hi] {
        bits = (bits << 16) | parse_hextet(part)?;
    }
    for _ in 0..parts_skipped {
        bits <<= 16;
    }
    for part in &parts[parts.len() - parts_lo..] {
        bits = (bits << 16) | parse_hextet(part)?;
    }
    Some(PyIp::V6 { bits, scope })
}

fn compress_v6(bits: u128) -> String {
    let hextets: Vec<String> = (0..8).rev().map(|i| format!("{:x}", (bits >> (i * 16)) & 0xffff)).collect();
    // The first longest run of zero groups, when longer than one, becomes '::'.
    let (mut best_start, mut best_len, mut start, mut len) = (0, 0, None, 0);
    for (index, hextet) in hextets.iter().enumerate() {
        if hextet == "0" {
            len += 1;
            let run_start = *start.get_or_insert(index);
            if len > best_len {
                best_len = len;
                best_start = run_start;
            }
        } else {
            len = 0;
            start = None;
        }
    }
    if best_len <= 1 {
        return hextets.join(":");
    }
    let head = hextets[..best_start].join(":");
    let tail = hextets[best_start + best_len..].join(":");
    format!("{head}::{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(input: &str) -> Option<String> {
        PyIp::parse(input).map(|ip| ip.compressed())
    }

    #[test]
    fn parses_and_prints_like_python() {
        assert_eq!(text("192.0.2.1").as_deref(), Some("192.0.2.1"));
        assert_eq!(text("192.0.2.01"), None);
        assert_eq!(text("2001:0DB8:0000:0000:0000:0000:0000:0001").as_deref(), Some("2001:db8::1"));
        assert_eq!(text("::ffff:192.0.2.1").as_deref(), Some("::ffff:192.0.2.1"));
        assert_eq!(text("0:0:0:0:0:ffff:c000:201").as_deref(), Some("::ffff:192.0.2.1"));
        assert_eq!(text("::ffff:0:1%eth0").as_deref(), Some("::ffff:0.0.0.1%eth0"));
        assert_eq!(text("::fffe:1.2.3.4").as_deref(), Some("::fffe:102:304"));
        assert_eq!(text("2001:db8:0:0:1:0:0:1").as_deref(), Some("2001:db8::1:0:0:1"));
        assert_eq!(text("fe80::1%eth0").as_deref(), Some("fe80::1%eth0"));
        assert_eq!(text("::").as_deref(), Some("::"));
        assert_eq!(text("1::").as_deref(), Some("1::"));
        assert_eq!(text("1:2:3:4:5:6:7::").as_deref(), Some("1:2:3:4:5:6:7:0"));
        assert_eq!(text("1:2:3:4:5:6:7:8::"), None);
        assert_eq!(text(" 192.0.2.1"), None);
    }
}
