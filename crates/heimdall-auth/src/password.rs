//! Argon2 password hashes as the reference's `argon2.PasswordHasher()` writes and reads them
//! (argon2-cffi 25.1 over libargon2): Argon2id, version 0x13, 64 MiB, three passes, four lanes, a
//! 16-byte salt and a 32-byte hash, in libargon2's encoded form
//! `$argon2id$v=19$m=65536,t=3,p=4$<salt>$<hash>` (standard base64 alphabet, no padding).
//!
//! Hashes are read the way libargon2's `decode_string` reads them, so a hash Python accepted is
//! accepted here and one it refused is refused; the computation itself is RustCrypto's `argon2`.

use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine;
use base64::engine::general_purpose::STANDARD_NO_PAD;

/// The parameters of every new hash (argon2-cffi's defaults, RFC 9106's low-memory profile).
pub const TIME_COST: u32 = 3;
pub const MEMORY_COST: u32 = 65536;
pub const PARALLELISM: u32 = 4;
pub const HASH_LEN: usize = 32;
pub const SALT_LEN: usize = 16;
pub const VERSION: u32 = 0x13;

/// Why a hash couldn't be checked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HashError {
    /// argon2-cffi's `InvalidHashError`, or a `VerificationError` that isn't a mismatch: the hash
    /// doesn't decode, or its parameters are out of range. The login treats it as a wrong password.
    #[error("invalid Argon2 hash")]
    Invalid,
    /// The hash holds a character outside ASCII: argon2-cffi raises `UnicodeEncodeError`, which the
    /// login doesn't catch (a 500 in Python).
    #[error("the Argon2 hash is not ASCII")]
    NotAscii,
}

/// The three types, by the first nine bytes of a hash, as argon2-cffi tells them apart.
fn type_of(hash: &[u8]) -> Option<(Algorithm, &'static str)> {
    match hash.get(..9)? {
        b"$argon2id" => Some((Algorithm::Argon2id, "argon2id")),
        b"$argon2i$" => Some((Algorithm::Argon2i, "argon2i")),
        b"$argon2d$" => Some((Algorithm::Argon2d, "argon2d")),
        _ => None,
    }
}

/// A new hash of `password` with a random salt (`PasswordHasher().hash`).
pub fn hash_password(password: &str) -> String {
    let salt: [u8; SALT_LEN] = rand::random();
    hash_with_salt(password, &salt)
}

/// A hash of `password` with the given salt, in the service's parameters.
pub fn hash_with_salt(password: &str, salt: &[u8]) -> String {
    let mut out = [0u8; HASH_LEN];
    // The parameters are constants inside libargon2's ranges and the salt is at least 8 bytes, so
    // neither call can fail; a failure would leave the hash empty and no password would verify.
    if let Ok(params) = Params::new(MEMORY_COST, TIME_COST, PARALLELISM, Some(HASH_LEN)) {
        let _ = Argon2::new(Algorithm::Argon2id, Version::V0x13, params).hash_password_into(
            password.as_bytes(),
            salt,
            &mut out,
        );
    }
    format!(
        "$argon2id$v={VERSION}$m={MEMORY_COST},t={TIME_COST},p={PARALLELISM}${}${}",
        STANDARD_NO_PAD.encode(salt),
        STANDARD_NO_PAD.encode(out)
    )
}

/// `PasswordHasher().verify(hash, password)`: `Ok(true)` when it matches, `Ok(false)` for
/// argon2-cffi's `VerifyMismatchError`.
pub fn verify(hash: &str, password: &str) -> Result<bool, HashError> {
    if !hash.is_ascii() {
        return Err(HashError::NotAscii);
    }
    // cffi hands libargon2 a C string: it ends at the first NUL.
    let hash = hash.as_bytes();
    let hash = &hash[..hash.iter().position(|&b| b == 0).unwrap_or(hash.len())];
    let (algorithm, name) = type_of(hash).ok_or(HashError::Invalid)?;
    let decoded = decode(hash, name).ok_or(HashError::Invalid)?;
    // libargon2 computes any version number; RustCrypto knows only 0x10 and 0x13. Hashes with
    // another number are never written by any Argon2 library; they count as invalid here.
    let version = Version::try_from(decoded.version).map_err(|_| HashError::Invalid)?;
    let params =
        Params::new(decoded.m_cost, decoded.t_cost, decoded.lanes, None).map_err(|_| HashError::Invalid)?;
    let mut out = vec![0u8; decoded.hash.len()];
    Argon2::new(algorithm, version, params)
        .hash_password_into(password.as_bytes(), &decoded.salt, &mut out)
        .map_err(|_| HashError::Invalid)?;
    Ok(constant_time_eq(&out, &decoded.hash))
}

/// `PasswordHasher().check_needs_rehash(hash)`: whether the hash was made with other parameters
/// than today's (argon2-cffi's `extract_parameters`, compared field by field).
pub fn needs_rehash(hash: &str) -> Result<bool, HashError> {
    let mut parts: Vec<&str> = hash.split('$').collect();
    // Hashes of Argon2 1.2 have no version field.
    if parts.len() == 5 {
        parts.insert(2, "v=18");
    }
    if parts.len() != 6 || !parts[0].is_empty() {
        return Err(HashError::Invalid);
    }
    let algorithm = match parts[1] {
        "argon2id" => Algorithm::Argon2id,
        "argon2i" => Algorithm::Argon2i,
        "argon2d" => Algorithm::Argon2d,
        _ => return Err(HashError::Invalid),
    };
    let mut values: Vec<(&str, u64)> = Vec::new();
    for item in std::iter::once(parts[2]).chain(parts[3].split(',')) {
        let pieces: Vec<&str> = item.split('=').collect();
        let [key, value] = pieces[..] else { return Err(HashError::Invalid) };
        let value = py_int(value).ok_or(HashError::Invalid)?;
        match values.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = value,
            None => values.push((key, value)),
        }
    }
    let mut keys: Vec<&str> = values.iter().map(|(k, _)| *k).collect();
    keys.sort_unstable();
    if keys != ["m", "p", "t", "v"] {
        return Err(HashError::Invalid);
    }
    let get = |key: &str| values.iter().find(|(k, _)| *k == key).map_or(0, |(_, v)| *v);
    let same = algorithm == Algorithm::Argon2id
        && decoded_str_len(parts[4].len()) == SALT_LEN
        && decoded_str_len(parts[5].len()) == HASH_LEN
        && get("v") == u64::from(VERSION)
        && get("t") == u64::from(TIME_COST)
        && get("m") == u64::from(MEMORY_COST)
        && get("p") == u64::from(PARALLELISM);
    Ok(!same)
}

/// `int(text)` for the values a hash that libargon2 accepted can hold: ASCII digits, leading zeros
/// allowed. Python's `int` takes more (signs, spaces, underscores, other scripts' digits), but such
/// a hash never verifies, and only a verified hash is checked for a rehash.
fn py_int(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let trimmed = text.trim_start_matches('0');
    if trimmed.is_empty() { Some(0) } else { trimmed.parse().ok() }
}

/// argon2-cffi's `_decoded_str_len`: the byte length of unpadded base64 of length `len`.
fn decoded_str_len(len: usize) -> usize {
    match len % 4 {
        3 => len / 4 * 3 + 2,
        2 => len / 4 * 3 + 1,
        _ => len / 4 * 3,
    }
}

struct Decoded {
    version: u32,
    m_cost: u32,
    t_cost: u32,
    lanes: u32,
    salt: Vec<u8>,
    hash: Vec<u8>,
}

/// libargon2's `decode_string`, then the range checks of its `validate_inputs`.
fn decode(s: &[u8], type_name: &str) -> Option<Decoded> {
    let mut r = Reader { s, pos: 0 };
    r.expect(b"$")?;
    r.expect(type_name.as_bytes())?;
    let mut version = 0x10;
    if r.eat(b"$v=") {
        version = r.decimal_u32()?;
    }
    r.expect(b"$m=")?;
    let m_cost = r.decimal_u32()?;
    r.expect(b",t=")?;
    let t_cost = r.decimal_u32()?;
    r.expect(b",p=")?;
    let lanes = r.decimal_u32()?;
    r.expect(b"$")?;
    let salt = r.base64()?;
    r.expect(b"$")?;
    let hash = r.base64()?;
    // validate_inputs, in its order (every failure is the same "invalid" to the caller).
    let valid = hash.len() >= 4
        && salt.len() >= 8
        && m_cost >= 8
        && (1..=0x00FF_FFFF).contains(&lanes)
        && u64::from(m_cost) >= 8 * u64::from(lanes)
        && t_cost >= 1;
    (valid && r.pos == s.len()).then_some(Decoded { version, m_cost, t_cost, lanes, salt, hash })
}

struct Reader<'a> {
    s: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn eat(&mut self, prefix: &[u8]) -> bool {
        if self.s[self.pos..].starts_with(prefix) {
            self.pos += prefix.len();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, prefix: &[u8]) -> Option<()> {
        self.eat(prefix).then_some(())
    }

    /// `decode_decimal` (an unsigned long, at least one digit, no leading zero), then the
    /// `UINT32_MAX` check.
    fn decimal_u32(&mut self) -> Option<u32> {
        let start = self.pos;
        let mut acc: u64 = 0;
        while let Some(&c) = self.s.get(self.pos) {
            if !c.is_ascii_digit() {
                break;
            }
            acc = acc.checked_mul(10)?.checked_add(u64::from(c - b'0'))?;
            self.pos += 1;
        }
        if self.pos == start || (self.s[start] == b'0' && self.pos - start > 1) {
            return None;
        }
        u32::try_from(acc).ok()
    }

    /// `from_base64`: standard alphabet, stops at the first other character; the bits left over
    /// must be fewer than five and all zero.
    fn base64(&mut self) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        let (mut acc, mut acc_len) = (0u32, 0u32);
        while let Some(d) = self.s.get(self.pos).and_then(|&c| b64_value(c)) {
            self.pos += 1;
            acc = (acc << 6) | u32::from(d);
            acc_len += 6;
            if acc_len >= 8 {
                acc_len -= 8;
                out.push(((acc >> acc_len) & 0xFF) as u8);
            }
            acc &= (1 << acc_len) - 1;
        }
        if acc_len > 4 || acc & ((1 << acc_len) - 1) != 0 {
            return None;
        }
        Some(out)
    }
}

fn b64_value(c: u8) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Compares in time that depends only on the lengths.
pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_hash_has_the_service_parameters_and_verifies() {
        let h = hash_with_salt("pw", b"0123456789abcdef");
        assert!(h.starts_with("$argon2id$v=19$m=65536,t=3,p=4$MDEyMzQ1Njc4OWFiY2RlZg$"));
        assert_eq!(verify(&h, "pw"), Ok(true));
        assert_eq!(verify(&h, "pW"), Ok(false));
        assert_eq!(needs_rehash(&h), Ok(false));
    }

    #[test]
    fn random_salts_differ() {
        assert_ne!(hash_password("pw"), hash_password("pw"));
    }
}
