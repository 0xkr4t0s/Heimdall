//! Layer 2 of the Heimdall backend (docs/02 §5.1, ADR-0043): evidence, ported from
//! `heimdall/evidence/` and `heimdall/api/routes/evidence.py`.
//!
//! - [`blobstore`]: the content-addressed blob store; bytes are hashed before the atomic rename
//!   (EVD-001).
//! - [`service`]: capture with provenance and an audit record in the caller's transaction (EVD-002,
//!   EVD-008), archive records (EVD-004), integrity checks (EVD-005), the tombstone delete
//!   (EVD-007), paging and search-text backfill (CORE-007).
//! - [`browse`]: a case's evidence by search text, kind and origin, as a list or grouped by where it
//!   came from (UI-010). New here, not ported.
//! - [`thumbnail`]: small pictures of images and videos, made when first asked for and kept outside
//!   the evidence (UI-010, ADR-0072). New here, not ported.
//! - [`neardup`]: near-duplicate images across cases, by pHash distance in Postgres (MV-014).
//! - [`timestamp`]: RFC 3161 tokens for evidence hashes from a configured authority, checked and
//!   stored as derived evidence (EVD-006). New here, not ported.
//! - [`mime`]: file types from content through libmagic, as python-magic answers.
//! - [`text`]: the search text of text, WebVTT and HTML evidence, with [`html`] reading pages as
//!   Python's `html.parser` does.
//! - [`routes`]: the evidence routes and their part of the OpenAPI document; [`file_response`]
//!   sends a stored file as Starlette's `FileResponse` does.
//!
//! The reference types adapters pass around (`EvidenceRef`, `EvidenceFile`, `Sha256Hex`) live in
//! `heimdall_core::evidence`. Parity with the Python code is tested against fixtures it wrote
//! (`scripts/rust_parity/evidence_fixtures.py`).

pub mod blobstore;
pub mod browse;
pub mod file_response;
pub mod html;
pub mod mime;
pub mod neardup;
pub mod pydantic;
mod pyiso;
mod pystr;
pub mod routes;
pub mod service;
pub mod text;
pub mod thumbnail;
pub mod timestamp;

pub use blobstore::{FilesystemBlobStore, StoredBlob};
pub use routes::{EvidenceState, OnDamage, UploadLimits, router};
pub use service::{EvidenceError, EvidenceItem, Provenance};
