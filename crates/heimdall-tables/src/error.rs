use heimdall_graph::GraphError;
use heimdall_http::FieldError;
use heimdall_http::problem::LocPart;

/// Why a table can't be read, mapped or loaded.
#[derive(Debug, thiserror::Error)]
pub enum TableError {
    /// The request doesn't fit the file or the model; each error says where.
    #[error("{}", .0.iter().map(|e| e.msg.as_str()).collect::<Vec<_>>().join("; "))]
    Invalid(Vec<FieldError>),
    #[error("{detail}")]
    Refused { status: u16, detail: String },
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Audit(#[from] heimdall_store::audit::AuditError),
}

pub type Result<T, E = TableError> = std::result::Result<T, E>;

impl TableError {
    pub fn refused(status: u16, detail: impl Into<String>) -> Self {
        Self::Refused { status, detail: detail.into() }
    }

    /// One field of the request body is wrong.
    pub fn field(path: &[&str], message: impl Into<String>) -> Self {
        let loc = std::iter::once("body").chain(path.iter().copied()).map(LocPart::from).collect();
        Self::Invalid(vec![FieldError { loc, msg: message.into() }])
    }
}

impl From<GraphError> for TableError {
    fn from(error: GraphError) -> Self {
        match error {
            GraphError::Refused { status, detail } => Self::Refused { status, detail },
            GraphError::Database(error) => Self::Database(error),
            GraphError::Audit(error) => Self::Audit(error),
        }
    }
}
