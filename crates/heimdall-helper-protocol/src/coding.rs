//! The actions of the coding container (AI-016, ADR-0062, card K2): one session of Claude Code on a
//! copy of Heimdall's source, and what its sessions keep on disk.
//!
//! What is inside, where the source comes from and what it may use are the helper's own affair. The API
//! can name a session the helper made, and nothing else.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::action::{Action, Interactive, Nothing};

/// Bytes, as base64 inside the JSON of a message.
#[derive(Clone, PartialEq, Eq)]
pub struct Bytes(pub Vec<u8>);

impl std::fmt::Debug for Bytes {
    /// Without the content: it may be what the operator typed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Bytes({})", self.0.len())
    }
}

impl Serialize for Bytes {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for Bytes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        STANDARD.decode(text).map(Self).map_err(serde::de::Error::custom)
    }
}

/// The size of a terminal, in characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

impl Size {
    /// This size, within what a terminal can sensibly have.
    pub fn sane(self) -> Self {
        Self { cols: self.cols.clamp(20, 500), rows: self.rows.clamp(5, 300) }
    }
}

/// Runs Claude Code in the coding container until it ends, is stopped or is cancelled. One runs at a
/// time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeSession {
    /// An earlier session to go on with. Without one, a new session gets a fresh copy of the source.
    pub session: Option<String>,
    pub size: Size,
}

impl Action for CodeSession {
    const NAME: &'static str = "code_session";
    type Event = CodeEvent;
    type Output = CodeEnded;
}

impl Interactive for CodeSession {
    type Message = CodeMessage;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CodeEvent {
    /// One line about what is happening before the terminal is there.
    Progress { text: String },
    /// The terminal is there. The first event that names the session.
    Started { session: String },
    /// What the terminal shows, as the program wrote it.
    Output { data: Bytes },
}

/// What the operator does in the terminal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CodeMessage {
    Keys { data: Bytes },
    Size(Size),
    Stop,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeEnded {
    pub session: String,
    pub reason: CodeEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodeEnd {
    /// Claude Code was closed from inside, as with `/exit`.
    Exited,
    Stopped,
    /// It uses more disk than the helper's settings allow.
    DiskFull,
    /// It ran for as long as the helper's settings allow.
    TimeUp,
}

/// What the coding container keeps on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeStorage {}

impl Action for CodeStorage {
    const NAME: &'static str = "code_storage";
    type Event = Nothing;
    type Output = StorageReport;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageReport {
    /// The newest first.
    pub sessions: Vec<KeptSession>,
    /// The volume with Claude's sign-in, when there is one. The helper doesn't look inside, so this
    /// doesn't say whether the operator is signed in.
    pub sign_in_bytes: Option<u64>,
    /// Images of the helper that are in use, and those an update left behind.
    pub image_bytes: u64,
    pub old_image_bytes: u64,
    /// What one session may use before it is stopped.
    pub session_limit_bytes: u64,
    /// The address the source is copied from.
    pub repository: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptSession {
    pub id: String,
    /// RFC 3339.
    pub created_at: String,
    pub bytes: u64,
    pub running: bool,
}

/// Deletes one of the things [`StorageReport`] lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "what", rename_all = "snake_case", deny_unknown_fields)]
pub enum CodeCleanUp {
    /// What building made in a session. Its source and its changes stay.
    BuildFiles { session: String },
    /// A session with its changes.
    Session { session: String },
    /// Claude's sign-in, with its settings and the conversations of every session.
    SignIn,
    /// Images of earlier versions of the helper.
    OldImages,
}

impl Action for CodeCleanUp {
    const NAME: &'static str = "code_clean_up";
    type Event = Nothing;
    type Output = CleanedUp;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanedUp {}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn messages_have_one_shape_on_the_wire() {
        for (message, wire) in [
            (CodeMessage::Keys { data: Bytes(b"\x1b[A".to_vec()) }, json!({"type": "keys", "data": "G1tB"})),
            (CodeMessage::Size(Size { cols: 80, rows: 24 }), json!({"type": "size", "cols": 80, "rows": 24})),
            (CodeMessage::Stop, json!({"type": "stop"})),
        ] {
            assert_eq!(serde_json::to_value(&message).unwrap(), wire);
            assert_eq!(serde_json::from_value::<CodeMessage>(wire).unwrap(), message);
        }
        let clean = CodeCleanUp::BuildFiles { session: "a".into() };
        assert_eq!(serde_json::to_value(clean).unwrap(), json!({"what": "build_files", "session": "a"}));
        assert!(
            serde_json::from_value::<CodeCleanUp>(json!({"what": "build_files", "path": "/etc"})).is_err()
        );
    }

    #[test]
    fn what_was_typed_never_prints() {
        let typed = CodeMessage::Keys { data: Bytes(b"hunter2".to_vec()) };
        assert_eq!(format!("{typed:?}"), "Keys { data: Bytes(7) }");
    }

    #[test]
    fn a_size_is_kept_within_reason() {
        assert_eq!(Size { cols: 0, rows: 0 }.sane(), Size { cols: 20, rows: 5 });
        assert_eq!(Size { cols: 120, rows: 40 }.sane(), Size { cols: 120, rows: 40 });
        assert_eq!(Size { cols: u16::MAX, rows: u16::MAX }.sane(), Size { cols: 500, rows: 300 });
    }
}
