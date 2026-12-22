//! The pairing code: shown once in Settings, typed or pasted into the helper.
//!
//! It is the shared secret of the pairing handshake, so it never travels: a program that listens in,
//! or that answers in Heimdall's place, learns nothing it could use. 100 random bits also leave
//! nothing to guess from a recorded handshake.

use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

/// Crockford's base 32: no I, L, O or U.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const LENGTH: usize = 20;
const GROUP: usize = 5;

/// A pairing code. It prints as `[redacted]`; [`PairingCode::show`] gives the text.
#[derive(Clone, PartialEq, Eq)]
pub struct PairingCode(Zeroizing<String>);

impl PairingCode {
    pub fn random() -> Self {
        let bytes = Zeroizing::new(rand::random::<[u8; LENGTH]>());
        let text = bytes.iter().map(|b| char::from(ALPHABET[usize::from(b & 31)])).collect();
        Self(Zeroizing::new(text))
    }

    /// Reads a code as a person types it: any case, with or without hyphens and spaces, and with the
    /// letters that look like digits taken for them. `None` when it can't be a code.
    pub fn parse(text: &str) -> Option<Self> {
        let mut code = Zeroizing::new(String::with_capacity(LENGTH));
        for c in text.chars().filter(|c| !c.is_whitespace() && *c != '-') {
            let c = match c.to_ascii_uppercase() {
                'O' => '0',
                'I' | 'L' => '1',
                c => c,
            };
            if !c.is_ascii() || !ALPHABET.contains(&(c as u8)) || code.len() == LENGTH {
                return None;
            }
            code.push(c);
        }
        (code.len() == LENGTH).then_some(Self(code))
    }

    /// The code in groups of five, to show to the operator.
    pub fn show(&self) -> String {
        let groups: Vec<&str> = (0..LENGTH).step_by(GROUP).map(|i| &self.0[i..i + GROUP]).collect();
        groups.join("-")
    }

    /// The handshake's shared secret.
    pub(crate) fn secret(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(b"heimdall helper pairing 1\0");
        hasher.update(self.0.as_bytes());
        hasher.finalize().into()
    }
}

impl std::fmt::Debug for PairingCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PairingCode([redacted])")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_read_as_people_type_it() {
        let code = PairingCode::random();
        let shown = code.show();
        assert_eq!(shown.len(), 23, "{shown}");
        assert_eq!(PairingCode::parse(&shown).as_ref(), Some(&code));
        assert_eq!(
            PairingCode::parse(&format!(" {}\n", shown.replace('-', " ").to_lowercase())),
            Some(code.clone())
        );
        assert_eq!(
            PairingCode::parse("oOiIl-LabcD-00000-ZZZZZ").map(|c| c.show()),
            Some("00111-1ABCD-00000-ZZZZZ".to_owned())
        );
        assert_ne!(PairingCode::random(), code);
    }

    #[test]
    fn anything_else_is_no_code() {
        for text in
            ["", "ABCDE", "ABCDE-ABCDE-ABCDE-ABCDU", "ABCDE-ABCDE-ABCDE-ABCDE-A", "ABCDE-ABCDE-ABCDE-ABCDé"]
        {
            assert_eq!(PairingCode::parse(text), None, "{text}");
        }
    }

    #[test]
    fn nfr008_a_code_never_prints() {
        let code = PairingCode::random();
        assert_eq!(format!("{code:?}"), "PairingCode([redacted])");
    }
}
