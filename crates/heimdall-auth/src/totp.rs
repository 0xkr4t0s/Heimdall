//! TOTP codes as pyotp 2.10 makes them (RFC 6238 defaults: HMAC-SHA1, six digits, 30-second
//! steps), and the reference's `_totp_counter`: a code is accepted for the step before, the current
//! one or the one after, and only for a step later than the last one accepted.

use hmac::{Hmac, KeyInit, Mac};
use sha1::Sha1;

use crate::password::constant_time_eq;
use crate::pydigit::NON_ASCII_DIGITS;

pub const DIGITS: usize = 6;
pub const INTERVAL: u64 = 30;
pub const ISSUER: &str = "Heimdall";
const B32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// Why a code couldn't be computed or compared. Python raises in these cases, which the login
/// doesn't catch (a 500).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TotpError {
    /// The stored secret isn't base32 (`binascii.Error`), or not ASCII (`ValueError`).
    #[error("the TOTP secret is not valid base32")]
    BadSecret,
    /// A code of digits outside ASCII was compared: `secrets.compare_digest` refuses non-ASCII
    /// strings (`TypeError`).
    #[error("a TOTP code with non-ASCII digits was compared")]
    NonAsciiCode,
    /// The step's time is past the year 9999: pyotp goes through `datetime.fromtimestamp`, which
    /// raises `ValueError`.
    #[error("the TOTP time step is out of range")]
    OutOfRange,
}

/// The last second `datetime.fromtimestamp` takes in UTC (9999-12-31 23:59:59).
const LAST_TIMESTAMP: u64 = 253_402_300_799;

/// A new secret: 32 characters of the base32 alphabet (`pyotp.random_base32()`).
pub fn random_base32() -> String {
    (0..32).map(|_| char::from(B32[usize::from(rand::random::<u8>() & 31)])).collect()
}

/// The code for time step `counter` (`pyotp.TOTP(secret).at(counter * 30)` with the clock in UTC).
pub fn code_at(secret: &str, counter: u64) -> Result<String, TotpError> {
    if counter.checked_mul(INTERVAL).is_none_or(|t| t > LAST_TIMESTAMP) {
        return Err(TotpError::OutOfRange);
    }
    let key = byte_secret(secret)?;
    let mut mac = <Hmac<Sha1> as KeyInit>::new_from_slice(&key).map_err(|_| TotpError::BadSecret)?;
    mac.update(&counter.to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = usize::from(digest[digest.len() - 1] & 0xF);
    let code = (u32::from(digest[offset]) & 0x7F) << 24
        | u32::from(digest[offset + 1]) << 16
        | u32::from(digest[offset + 2]) << 8
        | u32::from(digest[offset + 3]);
    Ok(format!("{:06}", code % 1_000_000))
}

/// `_totp_counter(secret, code, now, last_counter)`: the step `code` belongs to (one step of clock
/// drift either way), or `None`. Steps at or before `last_counter` are refused, so a code can't be
/// used twice.
pub fn matching_counter(
    secret: &str,
    code: &str,
    now: f64,
    last_counter: i64,
) -> Result<Option<i64>, TotpError> {
    if !(code.chars().count() == DIGITS && code.chars().all(py_isdigit)) {
        return Ok(None);
    }
    let current = py_floordiv(now, INTERVAL as f64) as i64;
    for counter in [current - 1, current, current + 1] {
        if counter <= last_counter {
            continue;
        }
        let Ok(step) = u64::try_from(counter) else { continue };
        let expected = code_at(secret, step)?;
        if !code.is_ascii() {
            return Err(TotpError::NonAsciiCode);
        }
        if constant_time_eq(expected.as_bytes(), code.as_bytes()) {
            return Ok(Some(counter));
        }
    }
    Ok(None)
}

/// Python's `float // float` (CPython's `float_divmod`), which can differ from `floor(a / b)` in the
/// last bit.
fn py_floordiv(vx: f64, wx: f64) -> f64 {
    let m = vx % wx;
    let mut div = (vx - m) / wx;
    if m != 0.0 && (wx < 0.0) != (m < 0.0) {
        div -= 1.0;
    }
    if div != 0.0 {
        let floordiv = div.floor();
        if div - floordiv > 0.5 { floordiv + 1.0 } else { floordiv }
    } else {
        0.0_f64.copysign(vx / wx)
    }
}

/// `TOTP(secret).provisioning_uri(name=username, issuer_name="Heimdall")`.
pub fn provisioning_uri(secret: &str, username: &str) -> String {
    format!("otpauth://totp/{}:{}?secret={}&issuer={}", quote(ISSUER), quote(username), secret, ISSUER)
}

/// `urllib.parse.quote(text)`: UTF-8, everything but letters, digits, `_.-~` and `/` escaped.
fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"_.-~/".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `str.isdigit()`.
pub(crate) fn py_isdigit(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_digit();
    }
    let cp = u32::from(c);
    NON_ASCII_DIGITS
        .binary_search_by(|&(lo, hi)| {
            if hi < cp {
                std::cmp::Ordering::Less
            } else if lo > cp {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// pyotp's `byte_secret`: padded with `=` to a multiple of eight, then
/// `base64.b32decode(secret, casefold=True)` as Python 3.12 decodes it.
fn byte_secret(secret: &str) -> Result<Vec<u8>, TotpError> {
    if !secret.is_ascii() {
        return Err(TotpError::BadSecret);
    }
    let mut s = secret.to_ascii_uppercase().into_bytes();
    let missing = s.len() % 8;
    if missing != 0 {
        s.extend(std::iter::repeat_n(b'=', 8 - missing));
    }
    let total = s.len();
    while s.last() == Some(&b'=') {
        s.pop();
    }
    let padchars = total - s.len();
    let mut decoded = Vec::new();
    let mut acc: u64 = 0;
    for quanta in s.chunks(8) {
        acc = 0;
        for &c in quanta {
            let v = B32.iter().position(|&x| x == c).ok_or(TotpError::BadSecret)?;
            acc = (acc << 5) + v as u64;
        }
        decoded.extend_from_slice(&acc.to_be_bytes()[3..]);
    }
    if ![0, 1, 3, 4, 6].contains(&padchars) {
        return Err(TotpError::BadSecret);
    }
    if padchars > 0 && !decoded.is_empty() {
        let acc = acc << (5 * padchars);
        let last = &acc.to_be_bytes()[3..];
        let leftover = (43 - 5 * padchars) / 8;
        let start = decoded.len() - 5;
        decoded.truncate(start);
        decoded.extend_from_slice(&last[..leftover]);
    }
    Ok(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6238_sha1_vector() {
        // RFC 6238 appendix B, T = 59 s, secret "12345678901234567890" (base32 below), 8 digits
        // there; the last six are the six-digit code.
        assert_eq!(code_at("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", 1).unwrap(), "287082");
    }

    #[test]
    fn random_secrets_are_base32() {
        let s = random_base32();
        assert_eq!(s.len(), 32);
        assert!(s.bytes().all(|b| B32.contains(&b)));
    }
}
