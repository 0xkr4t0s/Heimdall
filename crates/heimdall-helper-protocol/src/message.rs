//! The messages inside the encrypted channel, as JSON.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Heimdall to the helper.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToHelper {
    /// The answer to [`FromHelper::Pair`]: the id this helper connects with from now on.
    Paired { helper_id: String },
    /// Do `action` with `input`. `id` is unique on this connection.
    Request { id: u64, action: String, input: Value },
    /// More for a request under way, for an action that takes it
    /// ([`crate::action::Interactive`]).
    Message { id: u64, message: Value },
    /// Stop that request; it still ends with `done` or `failed`.
    Cancel { id: u64 },
    /// The operator disconnected this helper in Settings: it forgets its key.
    Forget,
}

/// The helper to Heimdall.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FromHelper {
    /// The first message of a pairing.
    Pair(HelperInfo),
    /// The first message of every later connection. Until it has arrived the helper isn't trusted:
    /// only this message shows that the handshake wasn't a recording.
    Hello(HelperInfo),
    /// A part of an answer.
    Event { id: u64, event: Value },
    /// The end of an answer.
    Done { id: u64, output: Value },
    /// The end of a request that didn't work.
    Failed { id: u64, failure: Failure },
    /// The operator disconnected on the helper's side: Heimdall forgets this helper.
    Leave,
}

/// What a helper says about itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelperInfo {
    /// The computer's name.
    pub name: String,
    /// E.g. `macos aarch64`.
    pub platform: String,
    pub version: String,
    /// The actions it does: those it knows and its own settings allow.
    pub actions: Vec<String>,
}

/// Why a request didn't work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
pub struct Failure {
    pub code: FailureCode,
    /// For the operator.
    pub message: String,
}

impl Failure {
    pub fn new(code: FailureCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureCode {
    /// No helper is paired.
    NotPaired,
    /// The paired helper isn't connected.
    NotConnected,
    /// The connection ended before the answer did.
    ConnectionLost,
    /// The helper doesn't know this action.
    UnknownAction,
    /// The helper can't read this action's input.
    BadInput,
    /// The helper's own settings rule it out.
    NotAllowed,
    /// As many containers as the helper's settings allow are running.
    Busy,
    Cancelled,
    TimedOut,
    /// Docker isn't there, isn't running or is too old.
    DockerUnavailable,
    /// An image couldn't be built, or a container couldn't be started or ended with an error.
    ContainerFailed,
    /// The repository of the source couldn't be reached, or didn't take a change.
    RepositoryFailed,
    /// The provider's program has no sign-in, or it has expired.
    NotSignedIn,
    /// The operator's subscription is used up for now.
    PlanLimit,
    /// Anything else, and any code this side doesn't know.
    #[serde(other)]
    Internal,
}

impl FailureCode {
    /// The name on the wire and in the audit log.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotPaired => "not_paired",
            Self::NotConnected => "not_connected",
            Self::ConnectionLost => "connection_lost",
            Self::UnknownAction => "unknown_action",
            Self::BadInput => "bad_input",
            Self::NotAllowed => "not_allowed",
            Self::Busy => "busy",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed_out",
            Self::DockerUnavailable => "docker_unavailable",
            Self::ContainerFailed => "container_failed",
            Self::RepositoryFailed => "repository_failed",
            Self::NotSignedIn => "not_signed_in",
            Self::PlanLimit => "plan_limit",
            Self::Internal => "internal",
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn messages_have_one_shape_on_the_wire() {
        let request = ToHelper::Request { id: 7, action: "status".into(), input: json!({}) };
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            json!({"type": "request", "id": 7, "action": "status", "input": {}})
        );
        assert_eq!(serde_json::to_value(ToHelper::Forget).unwrap(), json!({"type": "forget"}));
        let failed = FromHelper::Failed { id: 7, failure: Failure::new(FailureCode::Busy, "wait") };
        let wire = json!({"type": "failed", "id": 7, "failure": {"code": "busy", "message": "wait"}});
        assert_eq!(serde_json::to_value(&failed).unwrap(), wire);
        assert_eq!(serde_json::from_value::<FromHelper>(wire).unwrap(), failed);
    }

    #[test]
    fn a_failure_code_of_a_newer_helper_is_internal() {
        let failure: Failure =
            serde_json::from_value(json!({"code": "out_of_paper", "message": "used up"})).unwrap();
        assert_eq!(failure, Failure::new(FailureCode::Internal, "used up"));
    }

    #[test]
    fn a_code_is_named_as_it_is_written() {
        use FailureCode::*;
        for code in [
            NotPaired,
            NotConnected,
            ConnectionLost,
            UnknownAction,
            BadInput,
            NotAllowed,
            Busy,
            Cancelled,
            TimedOut,
            DockerUnavailable,
            ContainerFailed,
            RepositoryFailed,
            NotSignedIn,
            PlanLimit,
            Internal,
        ] {
            assert_eq!(serde_json::to_value(code).unwrap(), json!(code.as_str()));
        }
    }
}
