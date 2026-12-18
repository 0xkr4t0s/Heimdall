use heimdall_http::Problem;

/// What a graph operation refused, with the HTTP status the API answers with (`GraphError` in
/// Python), or a database failure.
#[derive(Debug, thiserror::Error)]
pub enum GraphError {
    #[error("{detail}")]
    Refused { status: u16, detail: String },
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Audit(#[from] heimdall_store::audit::AuditError),
}

pub type Result<T, E = GraphError> = std::result::Result<T, E>;

impl GraphError {
    pub fn new(status: u16, detail: impl Into<String>) -> Self {
        Self::Refused { status, detail: detail.into() }
    }

    /// The status and detail of a refusal; `None` for a database failure.
    pub fn refusal(&self) -> Option<(u16, &str)> {
        match self {
            Self::Refused { status, detail } => Some((*status, detail)),
            _ => None,
        }
    }
}

impl From<GraphError> for Problem {
    fn from(err: GraphError) -> Self {
        match err {
            GraphError::Refused { status, detail } => Problem::new(status, detail),
            // The Python app logs an unhandled exception and answers 500 without its detail.
            other => {
                tracing::error!(error = %other, "graph operation failed");
                Problem::new(500, "Internal Server Error")
            }
        }
    }
}
