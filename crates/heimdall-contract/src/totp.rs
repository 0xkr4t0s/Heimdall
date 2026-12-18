//! The operator's authenticator code (RFC 6238: HMAC-SHA1, 30-second steps, six digits), so a
//! replay can sign in. The server accepts a step once, and accepts one step either side of now.

use std::time::Duration;

use hmac::{Hmac, KeyInit as _, Mac as _};
use sha1::Sha1;

const STEP_SECONDS: u64 = 30;
const DIGITS: u32 = 6;

/// A TOTP secret that isn't base32.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the TOTP secret is not base32")]
pub struct BadSecret;

/// Makes codes from the secret an authenticator app would hold, never the same step twice.
#[derive(Clone)]
pub struct Totp {
    key: Vec<u8>,
    last_step: u64,
}

/// A code, and how long to wait before the server will take it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Code {
    pub digits: String,
    pub usable_in: Duration,
}

impl Totp {
    /// `secret` is the base32 text `heimdall create-operator` prints (spaces and case are ignored).
    pub fn new(secret: &str) -> Result<Self, BadSecret> {
        Ok(Self { key: base32(secret)?, last_step: 0 })
    }

    /// The code of one 30-second step.
    pub fn at_step(&self, step: u64) -> String {
        // HMAC takes a key of any length, so this never fails; an empty MAC would give "000000".
        let mut mac = match Hmac::<Sha1>::new_from_slice(&self.key) {
            Ok(mac) => mac,
            Err(_) => return "0".repeat(DIGITS as usize),
        };
        mac.update(&step.to_be_bytes());
        let digest = mac.finalize().into_bytes();
        let offset = usize::from(digest[digest.len() - 1] & 0x0f);
        let word =
            u32::from_be_bytes([digest[offset], digest[offset + 1], digest[offset + 2], digest[offset + 3]]);
        format!("{:0width$}", (word & 0x7fff_ffff) % 10u32.pow(DIGITS), width = DIGITS as usize)
    }

    /// The next code the server has not seen from this harness: the current step, or the one after
    /// when the current one is used. A third sign-in inside one step has to wait for the clock.
    pub fn next(&mut self, unix_seconds: u64) -> Code {
        let now = unix_seconds / STEP_SECONDS;
        let step = now.max(self.last_step + 1);
        self.last_step = step;
        // The server takes steps now-1..=now+1, so `step` is usable once the clock reaches step-1.
        let usable_at = step.saturating_sub(1) * STEP_SECONDS;
        Code {
            digits: self.at_step(step),
            usable_in: Duration::from_secs(usable_at.saturating_sub(unix_seconds)),
        }
    }
}

impl std::fmt::Debug for Totp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Totp([redacted])")
    }
}

fn base32(text: &str) -> Result<Vec<u8>, BadSecret> {
    let mut out = Vec::new();
    let (mut buffer, mut bits) = (0u32, 0u32);
    for c in text.chars().filter(|c| !c.is_whitespace() && *c != '=') {
        let value = match c.to_ascii_uppercase() {
            c @ 'A'..='Z' => c as u32 - 'A' as u32,
            c @ '2'..='7' => c as u32 - '2' as u32 + 26,
            _ => return Err(BadSecret),
        };
        buffer = (buffer << 5) | value;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    if out.is_empty() { Err(BadSecret) } else { Ok(out) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 6238 appendix B, SHA-1 rows: the secret is ASCII "12345678901234567890"; the RFC prints
    /// eight digits, of which six-digit codes are the last six.
    #[test]
    fn codes_match_the_rfc_6238_test_vectors() {
        let totp = Totp::new("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ").unwrap();
        for (seconds, code) in [
            (59u64, "287082"),
            (1_111_111_109, "081804"),
            (1_111_111_111, "050471"),
            (1_234_567_890, "005924"),
            (2_000_000_000, "279037"),
            (20_000_000_000, "353130"),
        ] {
            assert_eq!(totp.at_step(seconds / 30), code, "at {seconds}");
        }
    }

    #[test]
    fn a_step_is_never_used_twice_and_a_third_code_waits_for_the_clock() {
        let mut totp = Totp::new("gezd gnbv gy3t qojq").unwrap();
        let now = 1_000_000_010; // step 33_333_333, 20 s into it
        let first = totp.next(now);
        let second = totp.next(now);
        let third = totp.next(now);
        assert_eq!(first, Code { digits: totp.at_step(33_333_333), usable_in: Duration::ZERO });
        assert_eq!(second, Code { digits: totp.at_step(33_333_334), usable_in: Duration::ZERO });
        // Step …335 is accepted once the clock is in step …334, 10 s from now.
        assert_eq!(third, Code { digits: totp.at_step(33_333_335), usable_in: Duration::from_secs(10) });
        assert_eq!(totp.next(now + 600).usable_in, Duration::ZERO);
    }

    #[test]
    fn nfr008_a_secret_is_not_printed_and_a_bad_one_is_refused_without_repeating_it() {
        assert_eq!(format!("{:?}", Totp::new("GEZDGNBVGY3TQOJQ").unwrap()), "Totp([redacted])");
        assert_eq!(Totp::new("not-base32!").unwrap_err().to_string(), "the TOTP secret is not base32");
        assert!(Totp::new("").is_err());
    }
}
