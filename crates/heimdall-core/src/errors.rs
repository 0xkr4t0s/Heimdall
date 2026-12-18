//! Typed adapter errors (04 §3). The job layer maps the class to its retry policy (02 §7) and stores
//! the class name with the run, so the names here are the ones in the database and the API.

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

/// The class of an adapter error. `as_str` is the stored name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorClass {
    InvalidInput,
    RateLimited,
    ChallengeRequired,
    /// Never retried automatically (02 §7).
    Blocked,
    SourceUnavailable,
    ParseError,
    Timeout,
    NotConfigured,
}

impl ErrorClass {
    pub const ALL: [ErrorClass; 8] = [
        ErrorClass::InvalidInput,
        ErrorClass::RateLimited,
        ErrorClass::ChallengeRequired,
        ErrorClass::Blocked,
        ErrorClass::SourceUnavailable,
        ErrorClass::ParseError,
        ErrorClass::Timeout,
        ErrorClass::NotConfigured,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            ErrorClass::InvalidInput => "InvalidInput",
            ErrorClass::RateLimited => "RateLimited",
            ErrorClass::ChallengeRequired => "ChallengeRequired",
            ErrorClass::Blocked => "Blocked",
            ErrorClass::SourceUnavailable => "SourceUnavailable",
            ErrorClass::ParseError => "ParseError",
            ErrorClass::Timeout => "Timeout",
            ErrorClass::NotConfigured => "NotConfigured",
        }
    }

    /// The default retry policy for the class: retried with backoff, or not at all.
    pub const fn retryable(self) -> bool {
        matches!(self, ErrorClass::RateLimited | ErrorClass::SourceUnavailable | ErrorClass::Timeout)
    }
}

impl fmt::Display for ErrorClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A stored class name that is none of [`ErrorClass::ALL`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown adapter error class {0:?}")]
pub struct UnknownErrorClass(pub String);

impl FromStr for ErrorClass {
    type Err = UnknownErrorClass;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        ErrorClass::ALL
            .into_iter()
            .find(|class| class.as_str() == name)
            .ok_or_else(|| UnknownErrorClass(name.to_owned()))
    }
}

/// An error an adapter raises. `message` is shown to the operator, so it never holds a secret.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{message}")]
pub struct AdapterError {
    pub class: ErrorClass,
    pub message: String,
    /// Only for [`ErrorClass::RateLimited`]: how long the source asked us to wait.
    pub retry_after: Option<Duration>,
}

impl AdapterError {
    pub fn new(class: ErrorClass, message: impl Into<String>) -> Self {
        Self { class, message: message.into(), retry_after: None }
    }

    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::new(ErrorClass::InvalidInput, message)
    }

    pub fn rate_limited(message: impl Into<String>, retry_after: Option<Duration>) -> Self {
        Self { retry_after, ..Self::new(ErrorClass::RateLimited, message) }
    }

    pub fn challenge_required(message: impl Into<String>) -> Self {
        Self::new(ErrorClass::ChallengeRequired, message)
    }

    pub fn blocked(message: impl Into<String>) -> Self {
        Self::new(ErrorClass::Blocked, message)
    }

    pub fn source_unavailable(message: impl Into<String>) -> Self {
        Self::new(ErrorClass::SourceUnavailable, message)
    }

    pub fn parse_error(message: impl Into<String>) -> Self {
        Self::new(ErrorClass::ParseError, message)
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(ErrorClass::Timeout, message)
    }

    pub fn not_configured(message: impl Into<String>) -> Self {
        Self::new(ErrorClass::NotConfigured, message)
    }

    /// The stored class name, e.g. `"RateLimited"`.
    pub fn error_class(&self) -> &'static str {
        self.class.as_str()
    }

    pub fn retryable(&self) -> bool {
        self.class.retryable()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_policy_by_error_class() {
        assert!(ErrorClass::RateLimited.retryable());
        assert!(ErrorClass::SourceUnavailable.retryable());
        assert!(ErrorClass::Timeout.retryable());
        assert!(!ErrorClass::Blocked.retryable());
        assert!(!ErrorClass::InvalidInput.retryable());
        assert!(!ErrorClass::ChallengeRequired.retryable());
        assert!(!ErrorClass::ParseError.retryable());
        assert!(!ErrorClass::NotConfigured.retryable());
    }

    #[test]
    fn class_names_are_the_stored_names() {
        let names: Vec<&str> = ErrorClass::ALL.iter().map(|class| class.as_str()).collect();
        assert_eq!(
            names,
            [
                "InvalidInput",
                "RateLimited",
                "ChallengeRequired",
                "Blocked",
                "SourceUnavailable",
                "ParseError",
                "Timeout",
                "NotConfigured"
            ]
        );
        for class in ErrorClass::ALL {
            assert_eq!(class.as_str().parse::<ErrorClass>(), Ok(class));
        }
        assert!("Nope".parse::<ErrorClass>().is_err());
    }

    #[test]
    fn an_error_carries_its_class_and_message() {
        let err = AdapterError::rate_limited("slow down", Some(Duration::from_secs(30)));
        assert_eq!(err.error_class(), "RateLimited");
        assert!(err.retryable());
        assert_eq!(err.retry_after, Some(Duration::from_secs(30)));
        assert_eq!(err.to_string(), "slow down");
        assert!(!AdapterError::blocked("no").retryable());
    }
}
