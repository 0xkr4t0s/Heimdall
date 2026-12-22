use heimdall_graph::GraphError;
use heimdall_http::FieldError;

/// Why a question has no answer.
#[derive(Debug, thiserror::Error)]
pub enum ExploreError {
    /// The query doesn't fit the model; each error says where and what would.
    #[error("{}", .0.iter().map(|e| e.msg.as_str()).collect::<Vec<_>>().join("; "))]
    Invalid(Vec<FieldError>),
    #[error("{detail}")]
    Refused { status: u16, detail: String },
    /// Postgres was stopped at [`crate::run::TIME_LIMIT`].
    #[error("the search took too long; narrow it, by case or by type for example")]
    TooSlow,
    #[error(transparent)]
    Database(sqlx::Error),
    #[error(transparent)]
    Audit(#[from] heimdall_store::audit::AuditError),
}

pub type Result<T, E = ExploreError> = std::result::Result<T, E>;

impl ExploreError {
    pub fn refused(status: u16, detail: impl Into<String>) -> Self {
        Self::Refused { status, detail: detail.into() }
    }
}

impl From<sqlx::Error> for ExploreError {
    fn from(error: sqlx::Error) -> Self {
        // query_canceled: the statement timeout.
        if error.as_database_error().and_then(|e| e.code()).is_some_and(|code| code == "57014") {
            return Self::TooSlow;
        }
        Self::Database(error)
    }
}

impl From<GraphError> for ExploreError {
    fn from(error: GraphError) -> Self {
        match error {
            GraphError::Refused { status, detail } => Self::Refused { status, detail },
            GraphError::Database(error) => error.into(),
            GraphError::Audit(error) => error.into(),
        }
    }
}
