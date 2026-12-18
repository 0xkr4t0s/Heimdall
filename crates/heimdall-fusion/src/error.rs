//! Why a fusion call failed.

use heimdall_graph::GraphError;

use crate::fuse::FuseError;
use crate::url::InvalidUrl;

#[derive(Debug, thiserror::Error)]
pub enum FusionError {
    /// The graph refused a write (a problem with its status and text), or failed.
    #[error(transparent)]
    Graph(#[from] GraphError),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    /// Where Python's `fuse` raises.
    #[error(transparent)]
    Fuse(#[from] FuseError),
    /// `urlsplit` refused a page URL (Python: `ValueError`).
    #[error(transparent)]
    Url(#[from] InvalidUrl),
    /// A web result's id couldn't be computed from its URL.
    #[error(transparent)]
    Identity(#[from] heimdall_ftm::IdentityError),
}
