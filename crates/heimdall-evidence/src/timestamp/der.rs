//! The little DER that RFC 3161 needs: reading nested elements in place, and writing a query.

use time::{Date, Month, OffsetDateTime, Time};

use super::token::TokenError;

pub const BOOLEAN: u8 = 0x01;
pub const INTEGER: u8 = 0x02;
pub const OCTET_STRING: u8 = 0x04;
pub const OID: u8 = 0x06;
pub const UTF8_STRING: u8 = 0x0c;
pub const GENERALIZED_TIME: u8 = 0x18;
pub const SEQUENCE: u8 = 0x30;
pub const SET: u8 = 0x31;

/// `[n]`, primitive.
pub const fn context(n: u8) -> u8 {
    0x80 | n
}

/// `[n]`, constructed.
pub const fn context_constructed(n: u8) -> u8 {
    0xa0 | n
}

type Result<T> = std::result::Result<T, TokenError>;

fn malformed(what: &'static str) -> TokenError {
    TokenError::Malformed(what)
}

/// One element: its tag, its content, and all of its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Element<'a> {
    pub tag: u8,
    pub body: &'a [u8],
    pub raw: &'a [u8],
}

impl<'a> Element<'a> {
    pub fn reader(&self) -> Reader<'a> {
        Reader(self.body)
    }
}

/// Reads elements one after another.
#[derive(Debug, Clone, Copy)]
pub struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The next element, whatever its tag. Only what DER allows: definite, shortest lengths.
    pub fn any(&mut self) -> Result<Element<'a>> {
        let bytes = self.0;
        let (&[tag, first], rest) = bytes.split_first_chunk::<2>().ok_or(malformed("cut short"))?;
        if tag & 0x1f == 0x1f {
            return Err(malformed("a long tag"));
        }
        let (len, header) = if first < 0x80 {
            (usize::from(first), 2)
        } else {
            let n = usize::from(first & 0x7f);
            let digits = rest.get(..n).filter(|d| (1..=4).contains(&d.len()) && d[0] != 0);
            let digits = digits.ok_or(malformed("a length that isn't DER"))?;
            let len = digits.iter().fold(0usize, |len, d| (len << 8) | usize::from(*d));
            if len < 0x80 {
                return Err(malformed("a length that isn't DER"));
            }
            (len, 2 + n)
        };
        let end = header.checked_add(len).filter(|end| *end <= bytes.len()).ok_or(malformed("cut short"))?;
        self.0 = &bytes[end..];
        Ok(Element { tag, body: &bytes[header..end], raw: &bytes[..end] })
    }

    /// The next element, which must have this tag.
    pub fn expect(&mut self, tag: u8, what: &'static str) -> Result<Element<'a>> {
        self.optional(tag)?.ok_or(malformed(what))
    }

    /// The next element if it has this tag.
    pub fn optional(&mut self, tag: u8) -> Result<Option<Element<'a>>> {
        if self.0.first() == Some(&tag) { self.any().map(Some) } else { Ok(None) }
    }

    /// Nothing may be left.
    pub fn end(&self, what: &'static str) -> Result<()> {
        if self.0.is_empty() { Ok(()) } else { Err(malformed(what)) }
    }
}

/// An unsigned INTEGER's content without its sign byte; negative and empty ones are refused.
pub fn unsigned(body: &[u8]) -> Result<&[u8]> {
    match body {
        [] => Err(malformed("an empty integer")),
        [first, ..] if *first >= 0x80 => Err(malformed("a negative integer")),
        [0, rest @ ..] if !rest.is_empty() => Ok(rest),
        _ => Ok(body),
    }
}

/// An INTEGER (or the content of an implicitly tagged one) that fits 32 bits.
pub fn small(body: &[u8]) -> Result<u32> {
    let digits = unsigned(body)?;
    if digits.len() > 4 {
        return Err(malformed("an integer that is too large"));
    }
    Ok(digits.iter().fold(0, |n, d| (n << 8) | u32::from(*d)))
}

/// An OBJECT IDENTIFIER's content in dotted form.
pub fn dotted(oid: &[u8]) -> Result<String> {
    let mut parts: Vec<u64> = Vec::new();
    let mut value = 0u64;
    for (i, byte) in oid.iter().enumerate() {
        if value > u64::MAX >> 7 {
            return Err(malformed("an object identifier that is too large"));
        }
        value = (value << 7) | u64::from(byte & 0x7f);
        if byte & 0x80 != 0 {
            if i + 1 == oid.len() {
                return Err(malformed("an object identifier cut short"));
            }
            continue;
        }
        if parts.is_empty() {
            let first = (value / 40).min(2);
            parts.extend([first, value - first * 40]);
        } else {
            parts.push(value);
        }
        value = 0;
    }
    if parts.is_empty() {
        return Err(malformed("an empty object identifier"));
    }
    Ok(parts.iter().map(u64::to_string).collect::<Vec<_>>().join("."))
}

/// A GeneralizedTime as RFC 3161 writes it: `YYYYMMDDhhmmss[.f…]Z`.
pub fn generalized_time(body: &[u8]) -> Result<OffsetDateTime> {
    let bad = || malformed("a time that isn't YYYYMMDDhhmmss[.s]Z");
    let text = std::str::from_utf8(body).map_err(|_| bad())?.strip_suffix('Z').ok_or_else(bad)?;
    let (whole, fraction) = match text.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (text, None),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if whole.len() != 14 || !digits(whole) || !fraction.is_none_or(digits) {
        return Err(bad());
    }
    let field = |from: usize, to: usize| whole[from..to].parse::<u8>().map_err(|_| bad());
    let year = whole[..4].parse::<i32>().map_err(|_| bad())?;
    let month = Month::try_from(field(4, 6)?).map_err(|_| bad())?;
    let date = Date::from_calendar_date(year, month, field(6, 8)?).map_err(|_| bad())?;
    let nanos = format!("{:0<9.9}", fraction.unwrap_or("0")).parse::<u32>().map_err(|_| bad())?;
    let time =
        Time::from_hms_nano(field(8, 10)?, field(10, 12)?, field(12, 14)?, nanos).map_err(|_| bad())?;
    Ok(date.with_time(time).assume_utc())
}

/// One element, written.
pub fn write(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let len: usize = parts.iter().map(|p| p.len()).sum();
    let mut out = vec![tag];
    match u8::try_from(len) {
        Ok(short) if short < 0x80 => out.push(short),
        _ => {
            let bytes = len.to_be_bytes();
            let digits = &bytes[bytes.iter().take_while(|b| **b == 0).count()..];
            // At most eight digits.
            out.push(0x80 | digits.len() as u8);
            out.extend(digits);
        }
    }
    parts.iter().for_each(|p| out.extend(*p));
    out
}

/// An INTEGER of an unsigned number.
pub fn write_integer(value: u64) -> Vec<u8> {
    let bytes = value.to_be_bytes();
    let digits = &bytes[bytes.iter().take_while(|b| **b == 0).count().min(7)..];
    let sign: &[u8] = if digits[0] >= 0x80 { &[0] } else { &[] };
    write(INTEGER, &[sign, digits])
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use time::macros::datetime;

    use super::*;

    #[test]
    fn times_with_and_without_fractions() {
        assert_eq!(generalized_time(b"20261222022252Z").unwrap(), datetime!(2026-12-22 02:22:52 UTC));
        assert_eq!(generalized_time(b"20261222022252.475Z").unwrap(), datetime!(2026-12-22 02:22:52.475 UTC));
        assert_eq!(
            generalized_time(b"20261222022252.1234567891Z").unwrap(),
            datetime!(2026-12-22 02:22:52.123456789 UTC)
        );
        for bad in
            ["20261222022252", "20261322022252Z", "20261222022252.Z", "202612220222Z", "2026122202225éZ"]
        {
            assert!(generalized_time(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn integers_and_lengths_round_trip() {
        for value in [0, 1, 0x7f, 0x80, 0xff, 0x100, u64::from(u32::MAX)] {
            let written = write_integer(value);
            let read = Reader::new(&written).expect(INTEGER, "integer").unwrap();
            assert_eq!(u64::from(small(read.body).unwrap()), value);
        }
        assert_eq!(write_integer(u64::MAX).len(), 11);
        for len in [0, 127, 128, 255, 256, 70_000] {
            let written = write(OCTET_STRING, &[&vec![7; len]]);
            let mut reader = Reader::new(&written);
            assert_eq!(reader.any().unwrap().body.len(), len);
            assert!(reader.is_empty());
        }
    }

    #[test]
    fn only_der_is_read() {
        // Indefinite, longer than needed, past the end, a long tag, nothing.
        for bad in [
            &[0x30, 0x80, 0, 0][..],
            &[4, 0x81, 1, 0],
            &[4, 0x82, 0, 0x80],
            &[4, 2, 0],
            &[0x1f, 0x81, 1],
            &[],
        ] {
            assert!(Reader::new(bad).any().is_err(), "{bad:?}");
        }
        assert!(small(&[0x80]).is_err() && small(&[]).is_err() && small(&[1, 0, 0, 0, 0]).is_err());
    }

    #[test]
    fn object_identifiers_in_dotted_form() {
        assert_eq!(dotted(&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 7, 2]).unwrap(), "1.2.840.113549.1.7.2");
        assert_eq!(dotted(&[0x88, 0x37, 3]).unwrap(), "2.999.3");
        assert!(dotted(&[]).is_err() && dotted(&[0x2a, 0x86]).is_err() && dotted(&[0xff; 12]).is_err());
    }
}
