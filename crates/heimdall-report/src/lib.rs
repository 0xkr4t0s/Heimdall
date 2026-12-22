//! Layer 5 of the Heimdall backend (docs/02 §5.1, card W1.1, ADR-0036): the case export (CORE-011).
//!
//! What the operator chose of a case becomes one HTML report that needs nothing but a browser, and a
//! ZIP that holds the report, the evidence files, the graph, the audit rows and a hash manifest
//! (docs/05 §7). `scripts/verify_export.py` checks the ZIP without Heimdall. The export runs as a job
//! and its two files are evidence of the case like any other.
//!
//! A dossier (card Q9a, ADR-0061, CORE-017) is a document of the case made of text and live blocks. Its
//! export goes the same way, with what its blocks show in place of a choice.
//!
//! - [`input`]: what was chosen.
//! - [`dossier`]: dossiers, what their blocks show today, and what of it goes into an export.
//! - [`gather`]: the selection worked out and read, in one snapshot of the database.
//! - [`casefile`], [`narrative`], [`draft`]: the narrative an AI model drafts from that selection
//!   (AI-003), and the operator's text of it.
//! - [`layout`]: the graph snapshot, drawn here as SVG.
//! - [`html`]: the report (pure).
//! - [`package`]: the ZIP and its manifests.
//! - [`run`]: the job.
//! - [`routes`]: `POST /cases/{case_id}/export` and `GET /cases/{case_id}/exports`, and
//!   `POST` and `GET /cases/{case_id}/export/narrative`. Those of dossiers are in
//!   [`dossier::routes`].

pub mod casefile;
pub mod dossier;
pub mod draft;
pub mod gather;
pub mod html;
pub mod input;
pub mod layout;
pub mod narrative;
pub mod package;
pub mod routes;
pub mod run;

pub use draft::DraftNarrative;
pub use input::{DossierPick, EvidencePick, ExportInput, Pick};
pub use routes::{ReportState, openapi, router};
pub use run::{ADAPTER, CaseExport, ExportCase};
