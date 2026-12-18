//! What a job operation can fail with.

use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use heimdall_http::{FieldError, Problem};
use heimdall_store::audit::AuditError;

/// The reference's `JobRequestError` (a refusal with a status, a detail and per-field errors), or a
/// failure underneath.
#[derive(Debug, thiserror::Error)]
pub enum JobError {
    #[error("{detail}")]
    Refused { status: u16, detail: String, errors: Vec<FieldError> },
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Audit(#[from] AuditError),
    #[error(transparent)]
    Redis(#[from] redis::RedisError),
    /// What the reference raises past its API (an assertion, bad stored data).
    #[error("{0}")]
    Internal(String),
}

pub type Result<T, E = JobError> = std::result::Result<T, E>;

impl JobError {
    /// A refusal; 422 unless the reference gives another status.
    pub fn refused(status: u16, detail: impl Into<String>) -> Self {
        Self::Refused { status, detail: detail.into(), errors: Vec::new() }
    }

    pub fn with_errors(status: u16, detail: impl Into<String>, errors: Vec<FieldError>) -> Self {
        Self::Refused { status, detail: detail.into(), errors }
    }

    /// The problem the routes answer with, or `None` for a failure (a plain 500).
    pub fn problem(&self) -> Option<Problem> {
        match self {
            Self::Refused { status, detail, errors } => {
                Some(Problem::new(*status, detail.clone()).with_errors(errors.clone()))
            }
            _ => None,
        }
    }
}

/// The plain-text 500 Starlette answers an unhandled exception with.
pub fn internal_error() -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        "Internal Server Error",
    )
        .into_response()
}

impl IntoResponse for JobError {
    fn into_response(self) -> Response {
        match self.problem() {
            Some(p) => p.into_response(),
            None => {
                tracing::error!(module = "jobs", error = %self, "jobs.route_failed");
                internal_error()
            }
        }
    }
}
