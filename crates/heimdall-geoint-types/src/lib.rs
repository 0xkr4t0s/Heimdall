//! Geolocation workbench vocabulary and the shapes that cross the run context (docs/13 §3–§7,
//! GEO-010). Ported from the Python reference `heimdall/geoint/types.py` and `vocab.py` (card R6,
//! ADR-0043).
//!
//! The clue types (13 §5.3) and constraint kinds (13 §5.4) are closed lists: the solver and the
//! skills lint understand exactly these, and adding one is a PR that updates doc 13 too. Nothing
//! here touches the database, so adapters may use it.
//!
//! Every type reads JSON the way pydantic's lax mode reads the decoded body (see [`lax`] and
//! [`PyDateTime`]) and writes it the way the reference's `model_dump(mode="json")` does;
//! `tests/parity.rs` holds the crate to fixtures the Python code wrote.

pub mod agent;
pub mod constraint;
pub mod datetime;
pub mod geojson;
pub mod lax;
pub mod solver;
pub mod views;
pub mod vocab;
pub mod writes;

pub use agent::{
    AgentState, CallState, MAX_CALLS_PER_ROUND, OutsideTools, Phase, Plan, PlanStep, PrivateKind,
    PrivateValue, ReleasedValue, ToolApproval, ToolBox, ToolCall, ToolEvidence, ToolOffer, ToolRequest,
    ToolResult, ToolStatus, Wait, WaitReason, tool_results,
};
pub use constraint::{
    Biomes, Constraint, CountryCodes, FeatureFilter, LatBand, NearFeatureValue, Side, SunValue,
    TimeRangeValue, ViewpointValue,
};
pub use datetime::PyDateTime;
pub use geojson::{Area, Geometry, Position, Ring};
pub use solver::{
    Challenge, ConflictWhat, ConstraintRole, Contradiction, FeatureHits, SolverConflict, SolverConstraint,
    SolverElimination, SolverFacts, SolverRanked, SolverSpace, SolverSummary, SolverTime,
};
pub use views::{CandidateView, ClueView, GeointState, InvestigationView, StepView};
pub use vocab::{
    CLUE_TYPES, CONSTRAINT_KINDS, CandidateOrigin, CandidateStatus, ClueOrigin, ClueStatus, ClueType,
    InvestigationStatus, Mode, StepKind, SubjectKind,
};
pub use writes::{Budget, CandidateIn, CandidateScore, ClueIn, Usage};
