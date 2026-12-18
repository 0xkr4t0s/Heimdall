//! Python's `idna` codec (`str.encode("idna")`, `bytes.decode("idna")`), which the reference code
//! uses to put host names in one spelling. It is IDNA 2003: nameprep on the Unicode 3.2 tables,
//! then punycode. The `idna` crate implements the later UTS 46 and answers differently for some
//! names (`faß.de`), so this is a port of `encodings/idna.py` and `encodings/punycode.py`.

use unicode_normalization::UnicodeNormalization;

use crate::data::UNICODE;

/// The name can't be encoded or decoded: a label is empty or longer than 63 bytes, holds a
/// character nameprep prohibits, mixes text directions, or isn't valid punycode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a valid IDNA name")]
pub struct IdnaError;

const ACE_PREFIX: &str = "xn--";
const DOTS: [char; 4] = ['.', '\u{3002}', '\u{ff0e}', '\u{ff61}'];

/// `name.encode("idna")`: every label in its ASCII form. ASCII names pass through unchanged
/// (case included) after the label length check.
pub fn encode(name: &str) -> Result<String, IdnaError> {
    if name.is_empty() {
        return Ok(String::new());
    }
    if name.is_ascii() {
        let labels: Vec<&str> = name.split('.').collect();
        let (last, rest) = labels.split_last().ok_or(IdnaError)?;
        if rest.iter().any(|label| label.is_empty() || label.len() >= 64) || last.len() >= 64 {
            return Err(IdnaError);
        }
        return Ok(name.to_owned());
    }
    let mut labels: Vec<&str> = name.split(DOTS).collect();
    let trailing_dot = labels.last().is_some_and(|label| label.is_empty());
    if trailing_dot {
        labels.pop();
    }
    let mut out = String::new();
    for label in labels {
        if !out.is_empty() {
            out.push('.');
        }
        out.push_str(&to_ascii(label)?);
    }
    if trailing_dot {
        out.push('.');
    }
    Ok(out)
}

/// `name.encode("ascii").decode("idna")` for an ASCII name: punycode labels back to Unicode.
pub fn decode(name: &str) -> Result<String, IdnaError> {
    if !name.is_ascii() {
        return Err(IdnaError);
    }
    if !name.contains(ACE_PREFIX) {
        return Ok(name.to_owned());
    }
    let mut labels: Vec<&str> = name.split('.').collect();
    let trailing_dot = labels.last().is_some_and(|label| label.is_empty());
    if trailing_dot {
        labels.pop();
    }
    let decoded: Vec<String> = labels.into_iter().map(to_unicode).collect::<Result<_, _>>()?;
    Ok(decoded.join(".") + if trailing_dot { "." } else { "" })
}

fn sized(label: String) -> Result<String, IdnaError> {
    if label.is_empty() || label.len() >= 64 { Err(IdnaError) } else { Ok(label) }
}

fn to_ascii(label: &str) -> Result<String, IdnaError> {
    if label.is_ascii() {
        return sized(label.to_owned());
    }
    let prepared = nameprep(label)?;
    if prepared.is_ascii() {
        return sized(prepared);
    }
    if prepared.starts_with(ACE_PREFIX) {
        return Err(IdnaError);
    }
    sized(format!("{ACE_PREFIX}{}", punycode_encode(&prepared)))
}

fn to_unicode(label: &str) -> Result<String, IdnaError> {
    if label.len() > 1024 {
        return Err(IdnaError);
    }
    let Some(encoded) = label.strip_prefix(ACE_PREFIX) else {
        return Ok(label.to_owned());
    };
    let decoded = punycode_decode(encoded)?;
    if label.to_ascii_lowercase() != to_ascii(&decoded)? {
        return Err(IdnaError);
    }
    Ok(decoded)
}

/// NFKC as Unicode 3.2 knew it: characters added since are left alone and don't combine with
/// their neighbours, which is how Python's 3.2 database treats code points it has no entry for.
fn nfkc_3_2(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run = String::new();
    for c in text.chars() {
        if UNICODE.idna_unassigned.contains(c) {
            out.extend(run.nfkc());
            run.clear();
            out.push(c);
        } else {
            run.push(c);
        }
    }
    out.extend(run.nfkc());
    out
}

fn nameprep(label: &str) -> Result<String, IdnaError> {
    let mut mapped = String::with_capacity(label.len());
    for c in label.chars() {
        if UNICODE.idna_map_to_nothing.contains(c) {
            continue;
        }
        match UNICODE.idna_casefold.get(&c) {
            Some(folded) => mapped.push_str(folded),
            None => mapped.push(c),
        }
    }
    let label = nfkc_3_2(&mapped);
    if label.chars().any(|c| UNICODE.idna_prohibited.contains(c)) {
        return Err(IdnaError);
    }
    let rand_al: Vec<bool> = label.chars().map(|c| UNICODE.idna_rand_al.contains(c)).collect();
    if rand_al.contains(&true) {
        if label.chars().any(|c| UNICODE.idna_l.contains(c)) {
            return Err(IdnaError);
        }
        if rand_al.first() != Some(&true) || rand_al.last() != Some(&true) {
            return Err(IdnaError);
        }
    }
    Ok(label)
}

// ---------- punycode (RFC 3492) ----------

const BASE: u64 = 36;
const DIGITS: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";

fn threshold(j: u64, bias: u64) -> u64 {
    (BASE * (j + 1)).saturating_sub(bias).clamp(1, 26)
}

fn adapt(delta: u64, first: bool, numchars: u64) -> u64 {
    let mut delta = if first { delta / 700 } else { delta / 2 };
    delta += delta / numchars;
    let mut divisions = 0;
    while delta > 455 {
        delta /= 35;
        divisions += 36;
    }
    divisions + (36 * delta / (delta + 38))
}

fn punycode_encode(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let base: String = chars.iter().filter(|c| c.is_ascii()).collect();
    let mut extended: Vec<char> = chars.iter().copied().filter(|c| !c.is_ascii()).collect();
    extended.sort_unstable();
    extended.dedup();

    // 3.2 insertion unsort coding
    let mut deltas: Vec<u64> = Vec::new();
    let mut old_char: i64 = 0x80;
    let mut old_index: i64 = -1;
    for &c in &extended {
        let code = i64::from(c as u32);
        let shorter = chars.iter().filter(|&&other| other < c).count() as i64;
        let mut delta = (shorter + 1) * (code - old_char);
        let mut index: i64 = -1;
        for &other in &chars {
            if other == c {
                index += 1;
                delta += index - old_index;
                deltas.push(u64::try_from(delta - 1).unwrap_or(0));
                old_index = index;
                delta = 0;
            } else if other < c {
                index += 1;
            }
        }
        old_char = code;
    }

    // 3.3 and 3.4: variable-length integers with bias adaptation
    let mut out = String::new();
    let mut bias = 72;
    for (points, &delta) in deltas.iter().enumerate() {
        let mut n = delta;
        let mut j = 0;
        loop {
            let t = threshold(j, bias);
            if n < t {
                out.push(DIGITS[n as usize] as char);
                break;
            }
            out.push(DIGITS[(t + (n - t) % (BASE - t)) as usize] as char);
            n = (n - t) / (BASE - t);
            j += 1;
        }
        bias = adapt(delta, points == 0, base.len() as u64 + points as u64 + 1);
    }
    if base.is_empty() { out } else { format!("{base}-{out}") }
}

fn punycode_decode(text: &str) -> Result<String, IdnaError> {
    let (base, extended) = match text.rfind('-') {
        Some(pos) => (&text[..pos], &text[pos + 1..]),
        None => ("", text),
    };
    let mut out: Vec<char> = base.chars().collect();
    let extended = extended.to_ascii_uppercase().into_bytes();
    let mut code: u64 = 0x80;
    let mut pos: u64 = 0; // Python starts at -1 and adds delta + 1
    let mut first_pos = true;
    let mut bias = 72;
    let mut at = 0;
    while at < extended.len() {
        let start = at;
        let (mut result, mut weight, mut j): (u64, u64, u64) = (0, 1, 0);
        loop {
            let byte = *extended.get(at).ok_or(IdnaError)?;
            at += 1;
            let digit = match byte {
                b'A'..=b'Z' => u64::from(byte - b'A'),
                b'0'..=b'9' => u64::from(byte - b'0') + 26,
                _ => return Err(IdnaError),
            };
            let t = threshold(j, bias);
            // A number too large for 64 bits names a code point far past U+10FFFF.
            result = digit.checked_mul(weight).and_then(|v| result.checked_add(v)).ok_or(IdnaError)?;
            if digit < t {
                break;
            }
            weight = weight.checked_mul(BASE - t).ok_or(IdnaError)?;
            j += 1;
        }
        pos = if first_pos { result } else { pos.checked_add(result + 1).ok_or(IdnaError)? };
        first_pos = false;
        let slots = out.len() as u64 + 1;
        code = code.checked_add(pos / slots).ok_or(IdnaError)?;
        if code > 0x10_FFFF {
            return Err(IdnaError);
        }
        pos %= slots;
        // Python can hold a lone surrogate here and nameprep then refuses it.
        let c = u32::try_from(code).ok().and_then(char::from_u32).ok_or(IdnaError)?;
        out.insert(pos as usize, c);
        bias = adapt(result, start == 0, out.len() as u64);
    }
    Ok(out.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_like_pythons_codec() {
        assert_eq!(encode("bücher.example").unwrap(), "xn--bcher-kva.example");
        assert_eq!(encode("BÜCHER.Example").unwrap(), "xn--bcher-kva.Example");
        assert_eq!(encode("пример.рф").unwrap(), "xn--e1afmkfd.xn--p1ai");
        assert_eq!(encode("faß.de").unwrap(), "fass.de"); // IDNA 2003 folds ß, UTS 46 keeps it
        assert_eq!(encode("Example.COM.").unwrap(), "Example.COM.");
        assert_eq!(encode("example。com").unwrap(), "example.com");
        assert_eq!(encode("").unwrap(), "");
        assert!(encode("a..b").is_err());
        assert!(encode(&format!("{}.com", "a".repeat(64))).is_err());
        assert_eq!(encode("exa mplé.com").unwrap(), "xn--exa mpl-hya.com"); // a space isn't prohibited
        assert!(encode("a\u{6dd}é.com").is_err() && encode("\u{5d0}a.com").is_err()); // format marks and mixed direction are
        assert_eq!(encode("exa mple.é").unwrap(), "exa mple.xn--9ca"); // but ASCII labels aren't checked
    }

    #[test]
    fn decodes_like_pythons_codec() {
        assert_eq!(decode("xn--bcher-kva.example").unwrap(), "bücher.example");
        assert_eq!(decode("example.com.").unwrap(), "example.com.");
        assert_eq!(decode("xn--e1afmkfd.xn--p1ai").unwrap(), "пример.рф");
        assert!(decode("xn--.com").is_err());
        assert!(decode("xn--a.com").is_err());
    }
}
