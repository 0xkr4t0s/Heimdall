//! Layer 2 of the Heimdall backend (docs/02 §5.1, card R9): the entity graph, ported from
//! `heimdall/graph/` (everything but the FollowTheMoney parts `heimdall-ftm` holds) and the graph,
//! resolution and proposal routes of `heimdall/api/routes/`.
//!
//! - [`service`]: the one write path for statements (`write_entity`, which `ctx.emit_entity` and the
//!   operator's API both use), retraction, the case's graph lock, merge roots and clusters, and the
//!   caption and edges of an entity, rebuilt in the same transaction as every write (ADR-0020).
//! - [`edges`]: the edges an entity's entity-typed values make. Pure.
//! - [`resolution`]: strong-identifier auto-merge, merge suggestions, and the operator's merge,
//!   undo and split (GRAPH-003/004).
//! - [`imports`]: a file's entities loaded in one go as a batch that is listed and can be undone
//!   (GRAPH-010, ADR-0055).
//! - [`proposals`]: the AI proposals queue (AI-001, AI-002).
//! - [`decisions`]: what the operator decided about proposals, one or many at once, and taking it back
//!   (UI-014, ADR-0071).
//! - [`crosscase`]: entities of one case that are the same thing as an entity of another (GRAPH-006).
//! - [`queries`]: entity lists, an entity's statements, value pivots, neighbourhoods and the graph
//!   view's filters (GRAPH-002, GRAPH-005).
//! - [`stream`]: a case written as a FollowTheMoney entity stream, and a stream imported as the
//!   operator's statements (GRAPH-008).
//! - [`routes`]: the HTTP routes (docs/07 §2): [`routes::router`], and [`routes::stream_router`] for the streams.
//!
//! Every function that touches the database takes the caller's `&mut PgConnection`, so the caller
//! decides where the transaction begins and ends, as a Python `AsyncSession` did. Functions that
//! change the graph must run inside a transaction: they audit (05 §3), and the audit log refuses a
//! row outside one.

pub mod crosscase;
pub mod decisions;
pub mod edges;
mod error;
pub mod imports;
mod matching;
pub mod models;
pub mod proposals;
mod pytext;
pub mod queries;
pub mod resolution;
pub mod routes;
pub mod service;
pub mod stream;

pub use error::{GraphError, Result};
pub use models::{Edge, Entity, MergeLog, MergeSuggestion, Statement};
pub use service::{Origin, Source, WriteResult, write_entity};
