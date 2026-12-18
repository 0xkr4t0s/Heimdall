//! Keys the operator enters in Settings, encrypted at rest in `core.setting` (ADR-0028, NFR-008).
//!
//! Each value is sealed with AES-256-GCM under `HEIMDALL_SECRETS_KEY`, which lives in the
//! environment, never in the database: a dump or backup of the database alone doesn't reveal a
//! stored key. The secret's name is the associated data, so a sealed value can't be moved to another
//! name. The format is the Python backend's, so values it sealed open here and the other way round.
//!
//! This module is the sealing and the shape of the stored row. Reading and writing the row belongs
//! to the crates that own the database; nothing here returns a value to the API, and callers
//! outside the provider layer only see [`StoredInfo`].

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use base64::alphabet;
use base64::engine::general_purpose::STANDARD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use zeroize::Zeroizing;

use crate::secret::Secret;
use crate::timeutil::{parse_py_isoformat, py_isoformat};

/// The name the Anthropic API key is stored under.
pub const ANTHROPIC_API_KEY: &str = "anthropic_api_key";

const NONCE: usize = 12;
/// Trailing characters shown in Settings.
const HINT: usize = 4;

const PADDING_OPTIONAL: GeneralPurposeConfig =
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent);
const URL_SAFE_ANY_PADDING: GeneralPurpose = GeneralPurpose::new(&alphabet::URL_SAFE, PADDING_OPTIONAL);
const STANDARD_ANY_PADDING: GeneralPurpose = GeneralPurpose::new(&alphabet::STANDARD, PADDING_OPTIONAL);

/// No usable `HEIMDALL_SECRETS_KEY`, or a stored value it can't open. The message names no value.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VaultError {
    #[error("HEIMDALL_SECRETS_KEY is not set; run `heimdall secrets-key` to make one")]
    NoKey,
    #[error("HEIMDALL_SECRETS_KEY must be 32 bytes, base64 (`heimdall secrets-key`)")]
    BadKey,
    #[error("the stored {name} can't be decrypted with this HEIMDALL_SECRETS_KEY; enter it again")]
    CannotOpen { name: String },
    #[error("the stored {name} is damaged; enter it again")]
    Damaged { name: String },
    #[error("the {name} can't be encrypted")]
    CannotSeal { name: String },
}

/// What Settings may show about a stored key: never the value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredInfo {
    /// The last few characters, for recognising the key.
    pub hint: String,
    pub updated_at: Option<OffsetDateTime>,
    /// False when it was sealed under a different `HEIMDALL_SECRETS_KEY`.
    pub readable: bool,
}

/// The JSON value of a `core.setting` row that holds a sealed secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSecret {
    pub sealed: String,
    /// Which master key sealed it.
    pub key_id: String,
    pub hint: String,
    pub updated_at: String,
}

/// A new master key for `HEIMDALL_SECRETS_KEY`: 32 random bytes, URL-safe base64.
pub fn new_master_key() -> Secret {
    let bytes = Zeroizing::new(rand::random::<[u8; 32]>());
    Secret::new(base64::engine::general_purpose::URL_SAFE.encode(bytes.as_slice()))
}

/// The key of the `core.setting` row that holds the secret `name`.
pub fn setting_key(name: &str) -> String {
    format!("secret:{name}")
}

/// The end of a value, shown so the operator can tell which key is stored. Short values show
/// nothing.
pub fn hint(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    if chars.len() > 2 * HINT { chars[chars.len() - HINT..].iter().collect() } else { String::new() }
}

pub struct Vault {
    cipher: Aes256Gcm,
    /// Tells which master key sealed a value without revealing it.
    pub key_id: String,
}

impl std::fmt::Debug for Vault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Vault").field("key_id", &self.key_id).finish_non_exhaustive()
    }
}

impl Vault {
    /// The vault for `HEIMDALL_SECRETS_KEY` (`settings.secrets_key`).
    pub fn new(master: Option<&Secret>) -> Result<Self, VaultError> {
        let raw = master.map(|secret| secret.expose().trim()).unwrap_or_default();
        if raw.is_empty() {
            return Err(VaultError::NoKey);
        }
        let key = URL_SAFE_ANY_PADDING
            .decode(raw)
            .or_else(|_| STANDARD_ANY_PADDING.decode(raw))
            .map(Zeroizing::new)
            .map_err(|_| VaultError::BadKey)?;
        let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| VaultError::BadKey)?;
        let mut hasher = Sha256::new();
        hasher.update(b"heimdall-vault\0");
        hasher.update(key.as_slice());
        let key_id = hex::encode(hasher.finalize())[..16].to_owned();
        Ok(Self { cipher, key_id })
    }

    /// `base64(nonce ‖ ciphertext ‖ tag)`, with a fresh random nonce.
    pub fn seal(&self, name: &str, value: &str) -> Result<String, VaultError> {
        self.seal_with_nonce(name, value, rand::random::<[u8; NONCE]>())
    }

    fn seal_with_nonce(&self, name: &str, value: &str, nonce: [u8; NONCE]) -> Result<String, VaultError> {
        let payload = Payload { msg: value.as_bytes(), aad: name.as_bytes() };
        let sealed = self
            .cipher
            .encrypt(&Nonce::from(nonce), payload)
            .map_err(|_| VaultError::CannotSeal { name: name.to_owned() })?;
        let mut blob = nonce.to_vec();
        blob.extend_from_slice(&sealed);
        Ok(STANDARD.encode(blob))
    }

    pub fn open(&self, name: &str, sealed: &str) -> Result<Secret, VaultError> {
        let cannot_open = || VaultError::CannotOpen { name: name.to_owned() };
        let blob = STANDARD_ANY_PADDING.decode(sealed.trim()).map_err(|_| cannot_open())?;
        if blob.len() < NONCE {
            return Err(cannot_open());
        }
        let (nonce, ciphertext) = blob.split_at(NONCE);
        let nonce: [u8; NONCE] = nonce.try_into().map_err(|_| cannot_open())?;
        let payload = Payload { msg: ciphertext, aad: name.as_bytes() };
        let plain = self.cipher.decrypt(&Nonce::from(nonce), payload).map_err(|_| cannot_open())?;
        let plain = Zeroizing::new(plain);
        std::str::from_utf8(&plain).map(Secret::new).map_err(|_| cannot_open())
    }

    /// The row value to store for `name`.
    pub fn store(&self, name: &str, value: &str, now: OffsetDateTime) -> Result<StoredSecret, VaultError> {
        Ok(StoredSecret {
            sealed: self.seal(name, value)?,
            key_id: self.key_id.clone(),
            hint: hint(value),
            updated_at: py_isoformat(now),
        })
    }
}

/// The value in a stored row, for the provider layer only.
pub fn open_row(master: Option<&Secret>, name: &str, row: &Value) -> Result<Secret, VaultError> {
    let sealed = row
        .get("sealed")
        .and_then(Value::as_str)
        .ok_or_else(|| VaultError::Damaged { name: name.to_owned() })?;
    Vault::new(master)?.open(name, sealed)
}

/// What Settings may show about a stored row. Readable means it decrypts now.
pub fn info(master: Option<&Secret>, name: &str, row: &Value) -> StoredInfo {
    StoredInfo {
        hint: row.get("hint").and_then(Value::as_str).unwrap_or_default().to_owned(),
        updated_at: row.get("updated_at").and_then(Value::as_str).and_then(parse_py_isoformat),
        readable: open_row(master, name, row).is_ok(),
    }
}

#[cfg(test)]
mod tests {
    use time::macros::datetime;

    use super::*;

    fn vault() -> (Secret, Vault) {
        let master = new_master_key();
        let vault = Vault::new(Some(&master)).unwrap();
        (master, vault)
    }

    #[test]
    fn a_sealed_value_opens_under_the_same_key_and_name() {
        let (_, vault) = vault();
        let sealed = vault.seal(ANTHROPIC_API_KEY, "hunter2").unwrap();
        assert!(!sealed.contains("hunter2"));
        assert_eq!(vault.open(ANTHROPIC_API_KEY, &sealed).unwrap().expose(), "hunter2");
        // A fresh nonce every time: the same value never seals to the same text.
        assert_ne!(sealed, vault.seal(ANTHROPIC_API_KEY, "hunter2").unwrap());
    }

    #[test]
    fn a_sealed_value_cannot_be_moved_to_another_name_or_key() {
        let (_, vault) = vault();
        let sealed = vault.seal(ANTHROPIC_API_KEY, "hunter2").unwrap();
        let err = vault.open("mapillary_token", &sealed).unwrap_err();
        assert_eq!(err, VaultError::CannotOpen { name: "mapillary_token".to_owned() });
        assert!(!err.to_string().contains("hunter2"));

        let (_, other) = super::tests::vault();
        assert!(other.open(ANTHROPIC_API_KEY, &sealed).is_err());
        assert_ne!(other.key_id, vault.key_id);
    }

    #[test]
    fn damaged_values_are_refused() {
        let (_, vault) = vault();
        let sealed = vault.seal("k", "value").unwrap();
        let mut bytes = STANDARD.decode(&sealed).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        assert!(vault.open("k", &STANDARD.encode(&bytes)).is_err());
        assert!(vault.open("k", "not base64 !").is_err());
        assert!(vault.open("k", "AAAA").is_err());
        assert!(vault.open("k", "").is_err());
    }

    #[test]
    fn the_master_key_must_be_32_bytes_of_base64() {
        assert_eq!(Vault::new(None).unwrap_err(), VaultError::NoKey);
        assert_eq!(Vault::new(Some(&Secret::new("  "))).unwrap_err(), VaultError::NoKey);
        assert_eq!(Vault::new(Some(&Secret::new("c2hvcnQ="))).unwrap_err(), VaultError::BadKey);
        assert_eq!(Vault::new(Some(&Secret::new("not base64 !"))).unwrap_err(), VaultError::BadKey);
        let (master, vault) = vault();
        assert_eq!(master.expose().len(), 44);
        assert_eq!(vault.key_id.len(), 16);
        // Surrounding spaces and a missing `=` (easy to lose in an env file) are accepted.
        let loose = Secret::new(format!(" {} ", master.expose().trim_end_matches('=')));
        assert_eq!(Vault::new(Some(&loose)).unwrap().key_id, vault.key_id);
    }

    #[test]
    fn nfr008_the_vault_never_prints_its_key() {
        let (master, vault) = vault();
        assert!(!format!("{vault:?}").contains(master.expose()));
    }

    #[test]
    fn the_stored_row_shows_a_hint_and_never_the_value() {
        let (master, vault) = vault();
        let now = datetime!(2026-10-03 12:00:00 UTC);
        let stored = vault.store(ANTHROPIC_API_KEY, "made-up-value-0001", now).unwrap();
        assert_eq!(stored.hint, "0001");
        assert_eq!(stored.key_id, vault.key_id);
        assert_eq!(stored.updated_at, "2026-10-03T12:00:00+00:00");
        let row = serde_json::to_value(&stored).unwrap();
        assert!(!row.to_string().contains("made-up-value"));

        let shown = info(Some(&master), ANTHROPIC_API_KEY, &row);
        assert_eq!(shown, StoredInfo { hint: "0001".to_owned(), updated_at: Some(now), readable: true });
        assert_eq!(open_row(Some(&master), ANTHROPIC_API_KEY, &row).unwrap().expose(), "made-up-value-0001");

        let other = new_master_key();
        assert!(!info(Some(&other), ANTHROPIC_API_KEY, &row).readable);
        assert!(!info(None, ANTHROPIC_API_KEY, &row).readable);
        let damaged = serde_json::json!({"hint": "0001"});
        assert_eq!(
            open_row(Some(&master), ANTHROPIC_API_KEY, &damaged).unwrap_err(),
            VaultError::Damaged { name: ANTHROPIC_API_KEY.to_owned() }
        );
        assert_eq!(info(Some(&master), ANTHROPIC_API_KEY, &damaged).updated_at, None);
    }

    /// With the nonce Python used, this crate seals to the very text Python wrote, so Python opens
    /// what this crate seals. The fixture is written by `scripts/rust_parity/core_fixtures.py`.
    #[test]
    fn sealing_matches_python_byte_for_byte() {
        let fixture: Value = serde_json::from_str(include_str!("../tests/fixtures/vault.json")).unwrap();
        let phrase = fixture["phrase"].as_str().unwrap();
        let master =
            Secret::new(base64::engine::general_purpose::URL_SAFE.encode(Sha256::digest(phrase.as_bytes())));
        let vault = Vault::new(Some(&master)).unwrap();
        for case in fixture["sealed"].as_array().unwrap() {
            let sealed = case["sealed"].as_str().unwrap();
            let nonce: [u8; NONCE] = STANDARD.decode(sealed).unwrap()[..NONCE].try_into().unwrap();
            let (name, value) = (case["name"].as_str().unwrap(), case["value"].as_str().unwrap());
            assert_eq!(vault.seal_with_nonce(name, value, nonce).unwrap(), sealed);
        }
    }

    #[test]
    fn hints_show_the_end_of_long_values_only() {
        assert_eq!(hint(""), "");
        assert_eq!(hint("12345678"), "");
        assert_eq!(hint("123456789"), "6789");
        assert_eq!(setting_key(ANTHROPIC_API_KEY), "secret:anthropic_api_key");
    }
}
