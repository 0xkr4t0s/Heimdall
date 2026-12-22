//! Evidence reference types (05): what adapters and the API pass around. The blob store and the
//! capture pipeline live in `heimdall-evidence`.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// A SHA-256 digest as 64 lowercase hex digits: the identity of an evidence blob (EVD-001).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Sha256Hex(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not a SHA-256 digest: expected 64 lowercase hex digits")]
pub struct InvalidSha256;

impl Sha256Hex {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for Sha256Hex {
    type Err = InvalidSha256;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let ok = value.len() == 64 && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if ok { Ok(Self(value.to_owned())) } else { Err(InvalidSha256) }
    }
}

impl TryFrom<String> for Sha256Hex {
    type Error = InvalidSha256;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<Sha256Hex> for String {
    fn from(value: Sha256Hex) -> Self {
        value.0
    }
}

impl fmt::Display for Sha256Hex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// What adapters and the API get back from a capture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceRef {
    pub sha256: Sha256Hex,
    pub case_id: String,
    pub size: u64,
    pub mime: String,
    /// Images only: 64-bit perceptual hash, 16 hex digits (03 §4).
    #[serde(default)]
    pub phash: Option<String>,
}

/// An existing evidence item an adapter reads (e.g. an uploaded video). `path` is read-only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceFile {
    #[serde(rename = "ref")]
    pub reference: EvidenceRef,
    pub path: PathBuf,
    pub origin: String,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub original_name: Option<String>,
    /// How it was made (EVD-008): the `transform` recorded at capture, with its `op`.
    #[serde(default)]
    pub transform: Option<Map<String, Value>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGEST: &str = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";

    #[test]
    fn evd001_a_digest_is_64_lowercase_hex_digits() {
        assert!(DIGEST.parse::<Sha256Hex>().is_ok());
        assert!(DIGEST.to_uppercase().parse::<Sha256Hex>().is_err());
        assert!(DIGEST[..63].parse::<Sha256Hex>().is_err());
        assert!(format!("{}g", &DIGEST[..63]).parse::<Sha256Hex>().is_err());
    }

    #[test]
    fn an_evidence_ref_keeps_the_json_shape_of_the_api() {
        let json = serde_json::json!({
            "sha256": DIGEST, "case_id": "01J", "size": 4, "mime": "text/plain", "phash": null
        });
        let reference: EvidenceRef = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(reference.size, 4);
        assert_eq!(serde_json::to_value(&reference).unwrap(), json);

        let bad = serde_json::json!({"sha256": "abc", "case_id": "01J", "size": 4, "mime": "text/plain"});
        assert!(serde_json::from_value::<EvidenceRef>(bad).is_err());
    }

    #[test]
    fn an_evidence_file_names_its_reference_ref() {
        let file = EvidenceFile {
            reference: EvidenceRef {
                sha256: DIGEST.parse().unwrap(),
                case_id: "01J".into(),
                size: 4,
                mime: "video/mp4".into(),
                phash: None,
            },
            path: PathBuf::from("/evidence/sha256/9f/86/x"),
            origin: "upload".into(),
            source_url: None,
            original_name: Some("clip.mp4".into()),
            transform: None,
        };
        let json = serde_json::to_value(&file).unwrap();
        assert_eq!(json["ref"]["mime"], "video/mp4");
        assert_eq!(serde_json::from_value::<EvidenceFile>(json).unwrap(), file);
    }
}
