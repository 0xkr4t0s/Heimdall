//! DNS messages in wire format (RFC 1035) read and written as dnspython 2.9.0 reads and writes
//! them, which is what the reference parses with: the same records merged into the same RRsets,
//! the same errors with the same messages, and the same text form (`Message.to_text()`).
//!
//! The record types the reference meets in a DoH answer have their own reader and text: A, AAAA,
//! NS, CNAME, PTR, DNAME, MX, TXT, SPF, SOA, CAA, SRV and HINFO, plus the OPT record with the NSID,
//! COOKIE and EDE options. Any other type is kept as generic data (`\# <len> <hex>`), as dnspython
//! keeps a type it has no class for. For the types dnspython does have a class for and this port
//! doesn't (DNSSEC records, SVCB and the like), [`Read::unported`] is set: their text, and any
//! error dnspython would find in their data, differ.

use crate::tables;

/// A dnspython exception: its `str()` is what the reference puts in its `ParseError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireError(pub String);

impl WireError {
    fn form() -> Self {
        WireError(FORM_ERROR.to_owned())
    }
}

const FORM_ERROR: &str = "DNS message is malformed.";
const SHORT_HEADER: &str = "The DNS packet passed to from_wire() is too short.";
const TRAILING_JUNK: &str = "The DNS packet passed to from_wire() has extra junk at the end of it.";
const BAD_POINTER: &str = "A DNS compression pointer points forward instead of backward.";
const POINTER_CHAIN: &str = "A DNS compression pointer chain was too long.";
const BAD_LABEL_TYPE: &str = "The label type in DNS name wire format is unknown.";
const NAME_TOO_LONG: &str = "A DNS name is > 255 octets long.";
const BAD_EDNS: &str = "An OPT record occurred somewhere other than\n    the additional data section.";
const BAD_TSIG: &str = "A TSIG record occurred somewhere other than the end of\n    the additional data section or the class is not ANY.";
const NO_KEYRING: &str = "got signed message without keyring";

pub const OPT: u16 = 41;
pub const TSIG: u16 = 250;
pub const SOA: u16 = 6;
pub const CNAME: u16 = 5;
pub const ANY: u16 = 255;
pub const NONE: u16 = 254;
pub const IN: u16 = 1;

type Res<T> = Result<T, WireError>;

/// `dns.wirebase.Parser`.
struct Parser<'a> {
    wire: &'a [u8],
    current: usize,
    end: usize,
    furthest: usize,
}

impl<'a> Parser<'a> {
    fn new(wire: &'a [u8]) -> Self {
        Self { wire, current: 0, end: wire.len(), furthest: 0 }
    }

    fn remaining(&self) -> usize {
        self.end - self.current
    }

    fn get_bytes(&mut self, size: usize) -> Res<&'a [u8]> {
        if size > self.remaining() {
            return Err(WireError::form());
        }
        let out = &self.wire[self.current..self.current + size];
        self.current += size;
        self.furthest = self.furthest.max(self.current);
        Ok(out)
    }

    fn get_u8(&mut self) -> Res<u8> {
        Ok(self.get_bytes(1)?[0])
    }

    fn get_u16(&mut self) -> Res<u16> {
        let b = self.get_bytes(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn get_u32(&mut self) -> Res<u32> {
        let b = self.get_bytes(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn get_counted(&mut self, length_size: usize) -> Res<&'a [u8]> {
        let len = if length_size == 1 { usize::from(self.get_u8()?) } else { usize::from(self.get_u16()?) };
        self.get_bytes(len)
    }

    fn get_remaining(&mut self) -> Res<&'a [u8]> {
        self.get_bytes(self.remaining())
    }

    fn seek(&mut self, to: usize) -> Res<()> {
        if to > self.end {
            return Err(WireError::form());
        }
        self.current = to;
        Ok(())
    }

    /// `restrict_to(size)` around `f`: the region must be there, and `f` must read all of it.
    fn restricted<T>(&mut self, size: usize, f: impl FnOnce(&mut Self) -> Res<T>) -> Res<T> {
        if size > self.remaining() {
            return Err(WireError::form());
        }
        let saved = self.end;
        self.end = self.current + size;
        let out = f(self);
        let complete = self.current == self.end;
        self.end = saved;
        let out = out?;
        if complete { Ok(out) } else { Err(WireError::form()) }
    }

    /// `dns.name.from_wire_parser`.
    fn get_name(&mut self) -> Res<Name> {
        let mut labels: Vec<Vec<u8>> = Vec::new();
        let mut biggest = self.current;
        let mut hops = 0;
        let read = (|| -> Res<()> {
            let mut count = self.get_u8()?;
            while count != 0 {
                if count < 64 {
                    labels.push(self.get_bytes(usize::from(count))?.to_vec());
                } else if count >= 192 {
                    let to = usize::from(count & 0x3F) * 256 + usize::from(self.get_u8()?);
                    if to >= biggest {
                        return Err(WireError(BAD_POINTER.to_owned()));
                    }
                    biggest = to;
                    hops += 1;
                    if hops > 16 {
                        return Err(WireError(POINTER_CHAIN.to_owned()));
                    }
                    self.seek(to)?;
                } else {
                    return Err(WireError(BAD_LABEL_TYPE.to_owned()));
                }
                count = self.get_u8()?;
            }
            Ok(())
        })();
        // `restore_furthest`, whether or not the name was read.
        self.current = self.furthest;
        read?;
        labels.push(Vec::new());
        let total: usize = labels.iter().map(|l| l.len() + 1).sum();
        if total > 255 {
            return Err(WireError(NAME_TOO_LONG.to_owned()));
        }
        Ok(Name { labels })
    }
}

/// `dns.name.Name`, absolute (as every name read from the wire is).
#[derive(Debug, Clone)]
pub struct Name {
    /// The labels, the root's empty one last.
    labels: Vec<Vec<u8>>,
}

impl PartialEq for Name {
    /// Names compare without regard to ASCII case.
    fn eq(&self, other: &Self) -> bool {
        self.labels.len() == other.labels.len()
            && self.labels.iter().zip(&other.labels).all(|(a, b)| a.eq_ignore_ascii_case(b))
    }
}

impl Name {
    pub fn is_root(&self) -> bool {
        self.labels.len() == 1
    }

    /// `Name.to_text(omit_final_dot)`.
    pub fn to_text(&self, omit_final_dot: bool) -> String {
        if self.is_root() {
            return ".".to_owned();
        }
        let labels = if omit_final_dot { &self.labels[..self.labels.len() - 1] } else { &self.labels[..] };
        labels.iter().map(|l| escape_label(l)).collect::<Vec<_>>().join(".")
    }

    /// The canonical (lower-case) wire form, which dnspython compares rdata by.
    fn canonical(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for label in &self.labels {
            out.push(u8::try_from(label.len()).unwrap_or(u8::MAX));
            out.extend(label.iter().map(u8::to_ascii_lowercase));
        }
        out
    }
}

/// `dns.name._escapify` of a label as bytes.
fn escape_label(label: &[u8]) -> String {
    let mut text = String::new();
    for &c in label {
        if b"\"().;\\@$".contains(&c) {
            text.push('\\');
            text.push(char::from(c));
        } else if c > 0x20 && c < 0x7F {
            text.push(char::from(c));
        } else {
            text.push_str(&format!("\\{c:03}"));
        }
    }
    text
}

/// `dns.rdata._escapify` (quoted strings).
fn escape_quoted(data: &[u8]) -> String {
    let mut text = String::new();
    for &c in data {
        if c == b'"' || c == b'\\' {
            text.push('\\');
            text.push(char::from(c));
        } else if (0x20..0x7F).contains(&c) {
            text.push(char::from(c));
        } else {
            text.push_str(&format!("\\{c:03}"));
        }
    }
    text
}

/// `dns.rdata._hexify` with the default chunk size (128) and separator.
fn hexify(data: &[u8], chunk: usize) -> String {
    let hex = hex::encode(data);
    hex.as_bytes()
        .chunks(chunk)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `dns.ipv6.inet_ntoa`.
pub fn ipv6_text(address: &[u8; 16]) -> String {
    let chunks: Vec<String> =
        address.chunks(2).map(|c| format!("{:x}", u16::from_be_bytes([c[0], c[1]]))).collect();
    let (mut best_start, mut best_len) = (0usize, 0usize);
    let mut start = 0usize;
    let mut last_was_zero = false;
    for (i, chunk) in chunks.iter().enumerate() {
        if chunk != "0" {
            if last_was_zero {
                let len = i - start;
                if len > best_len {
                    best_start = start;
                    best_len = len;
                }
                last_was_zero = false;
            }
        } else if !last_was_zero {
            start = i;
            last_was_zero = true;
        }
    }
    if last_was_zero {
        let len = 8 - start;
        if len > best_len {
            best_start = start;
            best_len = len;
        }
    }
    if best_len > 1 {
        if best_start == 0 && (best_len == 6 || best_len == 5 && chunks[5] == "ffff") {
            let prefix = if best_len == 6 { "::" } else { "::ffff:" };
            format!("{prefix}{}.{}.{}.{}", address[12], address[13], address[14], address[15])
        } else {
            format!("{}::{}", chunks[..best_start].join(":"), chunks[best_start + best_len..].join(":"))
        }
    } else {
        chunks.join(":")
    }
}

/// One EDNS option (`dns.edns.Option`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EdnsOption {
    Generic(u16),
    Nsid(Vec<u8>),
    Cookie(Vec<u8>, Vec<u8>),
    Ede(u16, Option<String>),
}

impl EdnsOption {
    fn to_text(&self) -> String {
        match self {
            EdnsOption::Generic(otype) => format!("Generic {otype}"),
            EdnsOption::Nsid(nsid) => {
                let value = if nsid.iter().all(|c| (0x20..=0x7E).contains(c)) {
                    String::from_utf8_lossy(nsid).into_owned()
                } else {
                    hex::encode(nsid)
                };
                format!("NSID {value}")
            }
            EdnsOption::Cookie(client, server) => {
                format!("COOKIE {}{}", hex::encode(client), hex::encode(server))
            }
            EdnsOption::Ede(code, text) => {
                let mut out = format!("EDE {code}");
                // `EDECode.make` gives an unknown code a pseudo-member too, named by its number.
                {
                    let number = code.to_string();
                    let name = tables::ede_name(*code).unwrap_or(&number);
                    let desc = name
                        .split('_')
                        .map(|word| {
                            if ["DNSKEY", "DS", "DNSSEC", "RRSIGs", "NSEC", "NXDOMAIN"].contains(&word) {
                                word.to_owned()
                            } else {
                                py_title(word)
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(" ");
                    out.push_str(&format!(" ({desc})"));
                }
                if let Some(text) = text {
                    out.push_str(&format!(": {text}"));
                }
                out
            }
        }
    }
}

/// `str.title()` for ASCII text.
fn py_title(word: &str) -> String {
    let mut out = String::new();
    let mut prev_cased = false;
    for c in word.chars() {
        if c.is_ascii_alphabetic() {
            out.push(if prev_cased { c.to_ascii_lowercase() } else { c.to_ascii_uppercase() });
            prev_cased = true;
        } else {
            out.push(c);
            prev_cased = false;
        }
    }
    out
}

/// Python's message for `bytes.decode("utf-8")` failing, or None when the bytes are UTF-8.
pub fn py_utf8_error(data: &[u8]) -> Option<String> {
    let err = std::str::from_utf8(data).err()?;
    let start = err.valid_up_to();
    let lead = data[start];
    let (end, reason) = match err.error_len() {
        None => (data.len(), "unexpected end of data"),
        Some(n) if n == 1 && !(0xC2..=0xF4).contains(&lead) => (start + 1, "invalid start byte"),
        Some(n) => (start + n, "invalid continuation byte"),
    };
    Some(if end - start == 1 {
        format!("'utf-8' codec can't decode byte 0x{lead:02x} in position {start}: {reason}")
    } else {
        format!("'utf-8' codec can't decode bytes in position {start}-{}: {reason}", end - 1)
    })
}

/// The data of one record.
#[derive(Debug, Clone)]
pub enum Rdata {
    A([u8; 4]),
    Aaaa([u8; 16]),
    /// NS, CNAME, PTR, DNAME.
    Target(Name),
    Mx(u16, Name),
    /// TXT, SPF.
    Txt(Vec<Vec<u8>>),
    Soa {
        mname: Name,
        rname: Name,
        ints: [u32; 5],
    },
    Caa {
        flags: u8,
        tag: Vec<u8>,
        value: Vec<u8>,
    },
    Srv {
        priority: u16,
        weight: u16,
        port: u16,
        target: Name,
    },
    Hinfo(Vec<u8>, Vec<u8>),
    Opt(Vec<EdnsOption>),
    /// A type dnspython reads as generic data, or one it has a class for that isn't ported.
    Generic(Vec<u8>),
}

impl Rdata {
    /// `to_text()`.
    pub fn to_text(&self) -> String {
        match self {
            Rdata::A(a) => format!("{}.{}.{}.{}", a[0], a[1], a[2], a[3]),
            Rdata::Aaaa(a) => ipv6_text(a),
            Rdata::Target(name) => name.to_text(false),
            Rdata::Mx(pref, name) => format!("{pref} {}", name.to_text(false)),
            Rdata::Txt(strings) => {
                strings.iter().map(|s| format!("\"{}\"", escape_quoted(s))).collect::<Vec<_>>().join(" ")
            }
            Rdata::Soa { mname, rname, ints } => format!(
                "{} {} {} {} {} {} {}",
                mname.to_text(false),
                rname.to_text(false),
                ints[0],
                ints[1],
                ints[2],
                ints[3],
                ints[4]
            ),
            Rdata::Caa { flags, tag, value } => {
                format!("{flags} {} \"{}\"", escape_quoted(tag), escape_quoted(value))
            }
            Rdata::Srv { priority, weight, port, target } => {
                format!("{priority} {weight} {port} {}", target.to_text(false))
            }
            Rdata::Hinfo(cpu, os) => format!("\"{}\" \"{}\"", escape_quoted(cpu), escape_quoted(os)),
            Rdata::Opt(_) => String::new(),
            Rdata::Generic(data) => format!("\\# {} {}", data.len(), hexify(data, 128)),
        }
    }

    /// The canonical form dnspython compares rdata by (`to_digestable`): names lower-cased.
    fn digest(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Rdata::A(a) => out.extend(a),
            Rdata::Aaaa(a) => out.extend(a),
            Rdata::Target(name) => out.extend(name.canonical()),
            Rdata::Mx(pref, name) => {
                out.extend(pref.to_be_bytes());
                out.extend(name.canonical());
            }
            Rdata::Txt(strings) => {
                for s in strings {
                    out.push(u8::try_from(s.len()).unwrap_or(u8::MAX));
                    out.extend(s);
                }
            }
            Rdata::Soa { mname, rname, ints } => {
                out.extend(mname.canonical());
                out.extend(rname.canonical());
                for i in ints {
                    out.extend(i.to_be_bytes());
                }
            }
            Rdata::Caa { flags, tag, value } => {
                out.push(*flags);
                out.push(u8::try_from(tag.len()).unwrap_or(u8::MAX));
                out.extend(tag);
                out.extend(value);
            }
            Rdata::Srv { priority, weight, port, target } => {
                out.extend(priority.to_be_bytes());
                out.extend(weight.to_be_bytes());
                out.extend(port.to_be_bytes());
                out.extend(target.canonical());
            }
            Rdata::Hinfo(cpu, os) => {
                out.push(u8::try_from(cpu.len()).unwrap_or(u8::MAX));
                out.extend(cpu);
                out.push(u8::try_from(os.len()).unwrap_or(u8::MAX));
                out.extend(os);
            }
            Rdata::Opt(_) => {}
            Rdata::Generic(data) => out.extend(data),
        }
        out
    }
}

/// `dns.rdata.from_wire_parser` for one record of `rdclass`/`rdtype`; the parser is restricted to
/// the record's data. Sets `unported` for a type dnspython reads with a class this port lacks.
fn read_rdata(p: &mut Parser<'_>, rdclass: u16, rdtype: u16, unported: &mut bool) -> Res<Rdata> {
    let ported_in = rdclass == IN && matches!(rdtype, 1 | 28 | 33);
    let ported_any = matches!(rdtype, 2 | 5 | 6 | 12 | 13 | 15 | 16 | 39 | 41 | 99 | 257);
    if !(ported_in || ported_any) {
        if tables::dnspython_has_class(rdclass, rdtype) {
            *unported = true;
            if rdtype == TSIG {
                return read_tsig(p);
            }
        }
        return Ok(Rdata::Generic(p.get_remaining()?.to_vec()));
    }
    Ok(match rdtype {
        1 => {
            let data = p.get_remaining()?;
            let a: [u8; 4] = data.try_into().map_err(|_| WireError("Text input is malformed.".to_owned()))?;
            Rdata::A(a)
        }
        28 => {
            let data = p.get_remaining()?;
            let a: [u8; 16] =
                data.try_into().map_err(|_| WireError("IPv6 addresses are 16 bytes long".to_owned()))?;
            Rdata::Aaaa(a)
        }
        2 | 5 | 12 | 39 => Rdata::Target(p.get_name()?),
        15 => {
            let pref = p.get_u16()?;
            Rdata::Mx(pref, p.get_name()?)
        }
        16 | 99 => {
            let mut strings = Vec::new();
            while p.remaining() > 0 {
                strings.push(p.get_counted(1)?.to_vec());
            }
            if strings.is_empty() {
                return Err(WireError("the list of strings must not be empty".to_owned()));
            }
            Rdata::Txt(strings)
        }
        6 => {
            let mname = p.get_name()?;
            let rname = p.get_name()?;
            let mut ints = [0u32; 5];
            // `get_struct("!IIIII")`: all 20 bytes or a FormError.
            let raw = p.get_bytes(20)?;
            for (i, chunk) in raw.chunks(4).enumerate() {
                ints[i] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            }
            Rdata::Soa { mname, rname, ints }
        }
        257 => {
            let flags = p.get_u8()?;
            let tag = p.get_counted(1)?.to_vec();
            let value = p.get_remaining()?.to_vec();
            // `bytes.isalnum()`: ASCII letters and digits, and not empty.
            if tag.is_empty() || !tag.iter().all(u8::is_ascii_alphanumeric) {
                return Err(WireError("tag is not alphanumeric".to_owned()));
            }
            Rdata::Caa { flags, tag, value }
        }
        33 => {
            let raw = p.get_bytes(6)?;
            let priority = u16::from_be_bytes([raw[0], raw[1]]);
            let weight = u16::from_be_bytes([raw[2], raw[3]]);
            let port = u16::from_be_bytes([raw[4], raw[5]]);
            Rdata::Srv { priority, weight, port, target: p.get_name()? }
        }
        13 => {
            let cpu = p.get_counted(1)?.to_vec();
            let os = p.get_counted(1)?.to_vec();
            Rdata::Hinfo(cpu, os)
        }
        OPT => read_opt(p, unported)?,
        _ => Rdata::Generic(p.get_remaining()?.to_vec()),
    })
}

/// `OPT.from_wire_parser`: the options, each read by its class.
fn read_opt(p: &mut Parser<'_>, unported: &mut bool) -> Res<Rdata> {
    let mut options = Vec::new();
    while p.remaining() > 0 {
        let otype = p.get_u16()?;
        let olen = usize::from(p.get_u16()?);
        let option = p.restricted(olen, |p| -> Res<EdnsOption> {
            Ok(match otype {
                3 => EdnsOption::Nsid(p.get_remaining()?.to_vec()),
                10 => {
                    let client = p.get_bytes(8)?.to_vec();
                    let server = p.get_remaining()?.to_vec();
                    if !server.is_empty() && (server.len() < 8 || server.len() > 32) {
                        return Err(WireError(
                            "server cookie must be empty or between 8 and 32 bytes".to_owned(),
                        ));
                    }
                    EdnsOption::Cookie(client, server)
                }
                15 => {
                    let code = p.get_u16()?;
                    let mut text = p.get_remaining()?;
                    let text = if text.is_empty() {
                        None
                    } else {
                        if text.last() == Some(&0) {
                            text = &text[..text.len() - 1];
                        }
                        if let Some(message) = py_utf8_error(text) {
                            return Err(WireError(message));
                        }
                        Some(String::from_utf8_lossy(text).into_owned())
                    };
                    EdnsOption::Ede(code, text)
                }
                8 | 18 | 22 | 23 | 24 | 25 => {
                    *unported = true;
                    p.get_remaining()?;
                    EdnsOption::Generic(otype)
                }
                _ => {
                    p.get_remaining()?;
                    EdnsOption::Generic(otype)
                }
            })
        })?;
        options.push(option);
    }
    Ok(Rdata::Opt(options))
}

/// `TSIG.from_wire_parser`: only read, since a TSIG ends the message with an error either way.
fn read_tsig(p: &mut Parser<'_>) -> Res<Rdata> {
    p.get_name()?;
    p.get_bytes(6)?;
    p.get_u16()?;
    p.get_counted(2)?;
    p.get_bytes(4)?;
    p.get_counted(2)?;
    Ok(Rdata::Generic(Vec::new()))
}

/// `dns.rrset.RRset`.
#[derive(Debug, Clone)]
pub struct RRset {
    pub name: Name,
    pub rdclass: u16,
    pub rdtype: u16,
    /// The class of an update's deletion (ANY or NONE), shown in place of `rdclass`.
    pub deleting: Option<u16>,
    pub ttl: u32,
    pub rdatas: Vec<Rdata>,
}

impl RRset {
    /// `Rdataset.add(rd, ttl)`.
    fn add(&mut self, rd: Rdata, ttl: u32) {
        if self.rdatas.is_empty() || ttl < self.ttl {
            self.ttl = ttl;
        }
        if matches!(self.rdtype, 6 | 30 | 39 | 47 | 5) && !self.rdatas.is_empty() {
            self.rdatas.clear();
        }
        let digest = rd.digest();
        if !self.rdatas.iter().any(|r| r.digest() == digest) {
            self.rdatas.push(rd);
        }
    }

    /// `RRset.to_text()`.
    pub fn to_text(&self) -> String {
        let name = self.name.to_text(false);
        let class = tables::rdclass_text(self.deleting.unwrap_or(self.rdclass));
        let rdtype = tables::rdtype_text(self.rdtype);
        if self.rdatas.is_empty() {
            return format!("{name} {class} {rdtype}");
        }
        self.rdatas
            .iter()
            .map(|rd| format!("{name} {} {class} {rdtype} {}", self.ttl, rd.to_text()))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// RRset equality as `is_response` uses it for questions (names without case, no TTL).
    fn same_question(&self, other: &RRset) -> bool {
        self.name == other.name
            && self.rdclass == other.rdclass
            && self.rdtype == other.rdtype
            && self.rdatas.len() == other.rdatas.len()
            && self.rdatas.iter().all(|r| other.rdatas.iter().any(|o| o.digest() == r.digest()))
    }
}

/// Which message class dnspython builds for the opcode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Query,
    Update,
    Other,
}

/// `dns.message.Message` as read from the wire.
#[derive(Debug, Clone)]
pub struct Message {
    pub id: u16,
    pub flags: u16,
    kind: Kind,
    /// Question (or zone), answer (prerequisites), authority (updates), additional.
    pub sections: [Vec<RRset>; 4],
    /// The OPT record: its TTL (`ednsflags`), its class (`payload`) and options.
    pub opt: Option<(u32, u16, Vec<EdnsOption>)>,
}

impl Message {
    pub fn opcode(&self) -> u16 {
        (self.flags >> 11) & 0xF
    }

    pub fn question(&self) -> &[RRset] {
        &self.sections[0]
    }

    pub fn answer(&self) -> &[RRset] {
        &self.sections[1]
    }

    fn ednsflags(&self) -> u32 {
        self.opt.as_ref().map_or(0, |(ttl, _, _)| *ttl)
    }

    /// `Message.rcode()`, with the extended bits of the OPT record.
    pub fn rcode(&self) -> u16 {
        let extended = u16::try_from((self.ednsflags() >> 20) & 0xFF0).unwrap_or(0);
        (self.flags & 0xF) | extended
    }

    /// `query.is_response(other)`.
    pub fn is_response(&self, other: &Message) -> bool {
        if other.flags & 0x8000 == 0 || self.id != other.id || self.opcode() != other.opcode() {
            return false;
        }
        if matches!(other.rcode(), 1 | 2 | 4 | 5) && other.question().is_empty() {
            return true;
        }
        if self.opcode() == 5 {
            return true;
        }
        self.question().iter().all(|q| other.question().iter().any(|o| o.same_question(q)))
            && other.question().iter().all(|o| self.question().iter().any(|q| q.same_question(o)))
    }

    /// `Message.to_text()`.
    pub fn to_text(&self) -> String {
        let mut s = String::new();
        s.push_str(&format!("id {}\n", self.id));
        s.push_str(&format!("opcode {}\n", tables::opcode_text(self.opcode())));
        s.push_str(&format!("rcode {}\n", tables::rcode_text(self.rcode())));
        s.push_str(&format!("flags {}\n", tables::header_flags_text(self.flags)));
        if let Some((ttl, payload, options)) = &self.opt {
            s.push_str(&format!("edns {}\n", (ttl & 0xFF_0000) >> 16));
            if *ttl != 0 {
                s.push_str(&format!("eflags {}\n", tables::edns_flags_text(*ttl)));
            }
            s.push_str(&format!("payload {payload}\n"));
            for option in options {
                s.push_str(&format!("option {}\n", option.to_text()));
            }
        }
        let names = match self.kind {
            Kind::Update => ["ZONE", "PREREQ", "UPDATE", "ADDITIONAL"],
            _ => ["QUESTION", "ANSWER", "AUTHORITY", "ADDITIONAL"],
        };
        for (name, section) in names.iter().zip(&self.sections) {
            s.push_str(&format!(";{name}\n"));
            for rrset in section {
                s.push_str(&rrset.to_text());
                s.push('\n');
            }
        }
        s.pop();
        s
    }
}

/// What [`from_wire`] read: the message or dnspython's error, and whether a type dnspython reads
/// with a class this port lacks was met on the way (the result may then differ from dnspython's).
#[derive(Debug, Clone)]
pub struct Read {
    pub message: Result<Message, WireError>,
    pub unported: bool,
}

/// `dns.message.from_wire(wire)`.
pub fn from_wire(wire: &[u8]) -> Read {
    let mut unported = false;
    let message = read_message(wire, &mut unported);
    Read { message, unported }
}

fn read_message(wire: &[u8], unported: &mut bool) -> Res<Message> {
    let mut p = Parser::new(wire);
    if p.remaining() < 12 {
        return Err(WireError(SHORT_HEADER.to_owned()));
    }
    let id = p.get_u16()?;
    let flags = p.get_u16()?;
    let counts = [p.get_u16()?, p.get_u16()?, p.get_u16()?, p.get_u16()?];
    let kind = match (flags >> 11) & 0xF {
        0 => Kind::Query,
        5 => Kind::Update,
        _ => Kind::Other,
    };
    let mut m =
        Message { id, flags, kind, sections: [Vec::new(), Vec::new(), Vec::new(), Vec::new()], opt: None };
    for _ in 0..counts[0] {
        let name = p.get_name()?;
        let rdtype = p.get_u16()?;
        let rdclass = p.get_u16()?;
        if m.kind == Kind::Update
            && (rdclass == ANY || rdclass == NONE || rdtype != SOA || !m.sections[0].is_empty())
        {
            return Err(WireError::form());
        }
        m.sections[0].push(RRset { name, rdclass, rdtype, deleting: None, ttl: 0, rdatas: Vec::new() });
    }
    for (section, &count) in counts.iter().enumerate().skip(1) {
        for i in 0..count {
            let name = p.get_name()?;
            let rdtype = p.get_u16()?;
            let mut rdclass = p.get_u16()?;
            let ttl = p.get_u32()?;
            let rdlen = usize::from(p.get_u16()?);
            let mut deleting = None;
            let mut empty = false;
            if rdtype == OPT {
                if section != 3 || m.opt.is_some() || !name.is_root() {
                    return Err(WireError(BAD_EDNS.to_owned()));
                }
            } else if rdtype == TSIG {
                if section != 3 || rdclass != ANY || i != count - 1 {
                    return Err(WireError(BAD_TSIG.to_owned()));
                }
            } else if m.kind == Kind::Update {
                let Some(zone) = m.sections[0].first() else {
                    return Err(WireError::form());
                };
                if rdclass == ANY || rdclass == NONE {
                    deleting = Some(rdclass);
                    empty = rdclass == ANY || section == 1;
                    rdclass = zone.rdclass;
                }
            }
            let rd = if empty {
                if rdlen > 0 {
                    return Err(WireError::form());
                }
                None
            } else {
                Some(p.restricted(rdlen, |p| read_rdata(p, rdclass, rdtype, unported))?)
            };
            if rdtype == OPT {
                let options = match rd {
                    Some(Rdata::Opt(options)) => options,
                    _ => Vec::new(),
                };
                m.opt = Some((ttl, rdclass, options));
                continue;
            }
            if rdtype == TSIG {
                return Err(WireError(NO_KEYRING.to_owned()));
            }
            let sec = &mut m.sections[section];
            let index = match sec.iter().position(|r| {
                r.name == name && r.rdclass == rdclass && r.rdtype == rdtype && r.deleting == deleting
            }) {
                Some(index) => index,
                None => {
                    sec.push(RRset { name, rdclass, rdtype, deleting, ttl: 0, rdatas: Vec::new() });
                    sec.len() - 1
                }
            };
            if let Some(rd) = rd {
                let ttl = if ttl > 0x7FFF_FFFF { 0 } else { ttl };
                sec[index].add(rd, ttl);
            }
        }
    }
    if p.remaining() != 0 {
        return Err(WireError(TRAILING_JUNK.to_owned()));
    }
    Ok(m)
}

/// `dns.message.make_query(domain, rrtype, use_edns=0)` with ID 0, in wire format: one question
/// of class IN, RD set, and an OPT record for a 1232-byte payload.
pub fn make_query(labels: &[&str], rdtype: u16) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend(0u16.to_be_bytes());
    out.extend(0x0100u16.to_be_bytes());
    out.extend([0, 1, 0, 0, 0, 0, 0, 1]);
    for label in labels {
        out.push(u8::try_from(label.len()).unwrap_or(u8::MAX));
        out.extend(label.as_bytes());
    }
    out.push(0);
    out.extend(rdtype.to_be_bytes());
    out.extend(IN.to_be_bytes());
    out.push(0);
    out.extend(OPT.to_be_bytes());
    out.extend(1232u16.to_be_bytes());
    out.extend([0, 0, 0, 0, 0, 0]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipv6_text_matches_dnspython() {
        let mut a = [0u8; 16];
        assert_eq!(ipv6_text(&a), "::");
        a[15] = 1;
        assert_eq!(ipv6_text(&a), "::1");
        a[12] = 1;
        assert_eq!(ipv6_text(&a), "::1.0.0.1");
        a[10] = 0xff;
        a[11] = 0xff;
        assert_eq!(ipv6_text(&a), "::ffff:1.0.0.1");
    }

    #[test]
    fn utf8_errors_read_as_pythons() {
        assert_eq!(
            py_utf8_error(b"\xff").unwrap(),
            "'utf-8' codec can't decode byte 0xff in position 0: invalid start byte"
        );
        assert_eq!(
            py_utf8_error(b"a\xe2\x82").unwrap(),
            "'utf-8' codec can't decode bytes in position 1-2: unexpected end of data"
        );
        assert_eq!(py_utf8_error("é".as_bytes()), None);
    }
}
