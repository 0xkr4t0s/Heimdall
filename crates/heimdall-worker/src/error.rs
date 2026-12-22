//! What can stop a worker from starting or keep a task from finishing.

use crate::queues::UnknownQueue;

#[derive(Debug, thiserror::Error)]
pub enum WorkerError {
    #[error(transparent)]
    Queue(#[from] UnknownQueue),
    #[error("database: {0}")]
    Db(#[from] sqlx::Error),
    #[error("redis: {0}")]
    Redis(#[from] redis::RedisError),
    #[error(transparent)]
    Jobs(#[from] heimdall_jobs::JobError),
    #[error("evidence: {0}")]
    Evidence(#[from] heimdall_evidence::EvidenceError),
    #[error("trusted timestamp: {0}")]
    Timestamp(#[from] heimdall_evidence::timestamp::TimestampError),
    #[error("audit: {0}")]
    Audit(#[from] heimdall_store::audit::AuditError),
    #[error("blob store: {0}")]
    Store(#[from] std::io::Error),
    #[error("{0}")]
    Setup(String),
}

pub type Result<T, E = WorkerError> = std::result::Result<T, E>;
