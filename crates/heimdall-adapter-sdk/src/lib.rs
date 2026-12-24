//! The adapter SDK (card R13, ADR-0043): the contract every adapter crate implements and the kits
//! it uses. Port of `heimdall.adapters.{base,registry,testing,*_kit}` and the event names of
//! `heimdall.jobs.events`.
//!
//! - [`Adapter`] (and its object form [`DynAdapter`]), [`AdapterInput`], [`AdapterMeta`] from
//!   `adapter.toml` (04 §3, §4).
//! - [`RunContext`] and its sessions ([`context`]): what an adapter may touch while it runs. The job
//!   runner implements them; [`testing::FakeContext`] implements them for tests.
//! - [`session`]: the adapter's part of a continuous investigation (AI-012).
//! - [`Registry`]: adapters with their effective config and its hash (CORE-012, NFR-012).
//! - [`events`]: the run event names and wire shape.
//! - Kits: [`tool_kit`] (the one place a process is started), [`osm_kit`], [`revimg_kit`],
//!   [`case_kit`], [`browser_kit`].
//!
//! An adapter crate depends on this crate, `heimdall-core`, `heimdall-imaging`, `heimdall-ftm` and
//! `heimdall-geoint-types` only (02 §5.1); what it needs of `heimdall-egress` is re-exported here.

pub mod adapter;
pub mod browser_kit;
pub mod cancel;
pub mod case_kit;
pub mod context;
pub mod css;
pub mod events;
pub mod html;
pub mod http;
pub mod meta;
pub mod osm_kit;
pub mod pyfloat;
pub mod pyjson;
pub mod pystr;
pub mod pyurl;
pub mod pyyaml;
pub mod registry;
pub mod revimg_kit;
pub mod session;
pub mod testing;
pub mod tool_kit;

pub use adapter::{Adapter, AdapterInput, DynAdapter, InputError, LocPart, ValidInput, from_serde};
pub use cancel::Cancelled;
pub use context::{
    BoundLog, BrowserSession, CaptureData, CaptureOptions, CaseFindings, Citation, EmitOptions, Emitted,
    GeointSession, Health, LlmImage, LlmReply, LlmSession, LlmSound, MapTile, RateGate, ReadCase, RunContext,
    RunSummary, SkillSession, StructuredOutput, emit_result, result_kind, structured, structured_with_sound,
    structured_with_thinking,
};
pub use heimdall_core::sound::Hearing;
pub use heimdall_core::{AdapterError, ErrorClass};
/// What adapters use of `heimdall-egress`: the run's route, the tool environment, the internal-URL
/// check (06 §8).
pub use heimdall_egress::{
    ResolvedRoute, check_public_url, check_url_on, is_onion_url, require_tor, tool_env,
};
pub use http::{Http, HttpError};
pub use meta::{AdapterKind, AdapterMeta};
pub use registry::{RegisteredAdapter, Registry};
/// The HTTP types `ctx.http` speaks, so adapters use the same version.
pub use reqwest;
pub use session::{SessionAgent, SessionAnswer, SessionEnd, SessionPrompt, SessionTool, picture_label};

/// The message of [`cancelled`].
pub const CANCELLED: &str = "run cancelled";

/// What an adapter (or a kit) returns when it stops because the run was cancelled (the reference
/// raises `asyncio.CancelledError`). The runner sees `ctx.cancelled()` set and records the run as
/// cancelled whatever the error says; the class is `Timeout` so that nothing reads it as the
/// source's fault, and [`is_cancelled`] tells it apart.
pub fn cancelled() -> AdapterError {
    AdapterError::timeout(CANCELLED)
}

/// True for the error [`cancelled`] makes.
pub fn is_cancelled(error: &AdapterError) -> bool {
    error.class == ErrorClass::Timeout && error.message == CANCELLED
}
