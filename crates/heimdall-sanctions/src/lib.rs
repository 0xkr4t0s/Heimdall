//! Layer 3 of the Heimdall backend (docs/02 §5.1, cards W2.11 and Q6): sanctions and PEP screening
//! (INV-006), and the reference shelf (INV-011).
//!
//! The OpenSanctions collections `sanctions` and `peps` are downloaded whole and kept in Postgres;
//! a case's people and companies are compared with them here, so no name ever leaves the host.
//!
//! - [`source`]: what OpenSanctions publishes, fetched through the egress route.
//! - [`load`]: [`refresh`] brings the loaded collections up to date (`heimdall datasets refresh
//!   opensanctions`, and the default worker every night).
//! - [`names`]: names in the form they are compared in, and the keys candidates are found by (pure).
//! - [`score`]: how well a listed entity fits, and why (pure).
//! - [`screen`]: the people and companies of a case against the loaded collections.
//! - [`routes`]: `/entities/{entity_id}/sanctions` and `/cases/{case_id}/sanctions`.
//! - [`reference`]: any other dataset published as FollowTheMoney lines, kept whole, matched the same way,
//!   and copied into a case one record at a time.
//!
//! Matches are computed on each call and never written to the graph: a match is a question for the
//! operator, not a finding.

pub mod load;
pub mod names;
pub mod reference;
pub mod routes;
pub mod score;
pub mod screen;
pub mod source;

pub use load::{Outcome, Refreshed, Which, refresh};
pub use routes::router;
pub use screen::{Match, Screening, datasets, screen_case, screen_entity};

/// Why a refresh or a screening failed.
#[derive(Debug, thiserror::Error)]
pub enum SanctionsError {
    /// The configuration, the egress route or OpenSanctions' server.
    #[error("{0}")]
    Source(#[from] heimdall_core::AdapterError),
    /// The published file isn't what was announced or can't be read.
    #[error("{0}")]
    Data(String),
    #[error("another refresh of these datasets is running")]
    Busy,
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Graph(#[from] heimdall_graph::GraphError),
    #[error(transparent)]
    Evidence(#[from] heimdall_evidence::EvidenceError),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

pub type Result<T> = std::result::Result<T, SanctionsError>;
