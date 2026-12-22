//! Rules (CORE-016, ADR-0058): an alert of a chosen kind starts a recipe or the geolocation agent, with
//! values taken from the alert.
//!
//! What keeps a rule in bounds, and where:
//!
//! - It is off until the operator turns it on, and what was raised before that starts nothing ([`store`]).
//! - It starts at most once per alert: `rule_start` holds each pair once ([`engine`]).
//! - What each start may spend on AI, the starts of a day and the amount of a day ([`engine`]).
//! - An alert raised by work a rule started starts nothing. [`crate::alerts::raise`] recognises it.
//! - Only the values of a closed list are taken from an alert ([`values`]), and a recipe checks them as it
//!   checks an operator's. The agent gets the hash of a picture and nothing the alert says.
//!
//! This crate can start neither a recipe nor the agent, which live beside it: `heimdall-worker` fills
//! [`Starter`], and `heimdall-api` the check of a rule's input ([`CheckRecipe`]).

pub mod engine;
pub mod store;
pub mod values;

use async_trait::async_trait;
use heimdall_http::FieldError;
use heimdall_jobs::service::StagedJob;
use serde_json::{Map, Value};
use sqlx::PgConnection;

use crate::Result;
use crate::alerts::AlertKind;

pub use engine::Rules;
pub use store::{NewRule, Rule, RulePatch, RuleStart};

/// The alerts a rule can listen to: those that say what is new, changed or gone in `payload.changes`.
/// Never [`AlertKind::Rule`], so that a rule can't set off another.
pub const LISTENS_TO: [AlertKind; 1] = [AlertKind::Changes];
/// The agent's one field: the picture or video to look at.
pub const SUBJECT: &str = "subject_sha256";
/// Millionths of a US dollar in one.
const MICROS: f64 = 1_000_000.0;

/// What a rule starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// The recipe of that name.
    Recipe(String),
    /// The geolocation agent, on an investigation of its own.
    Agent,
}

/// One start: what [`Starter::stage`] carries out.
#[derive(Debug, Clone, PartialEq)]
pub struct Work {
    pub case_id: String,
    /// The rule's name, the operator's own words.
    pub name: String,
    pub action: Action,
    pub input: Map<String, Value>,
    pub max_usd: f64,
}

/// Work written in the caller's transaction, to launch once that has committed.
#[derive(Debug)]
pub struct Begun {
    pub staged: StagedJob,
    /// The agent's.
    pub investigation_id: Option<String>,
}

/// Starts recipes and the agent. The one real implementation is in `heimdall-worker`.
#[async_trait]
pub trait Starter: Send + Sync {
    /// Writes the work and its first runs in the caller's transaction, as started by `system`. A refusal
    /// ([`crate::Error::Refused`]) may leave rows behind: the caller rolls back. A recipe's spending is
    /// held by the job, which the engine limits; the agent's by its investigation, which this has to.
    async fn stage(&self, conn: &mut PgConnection, work: &Work) -> Result<Begun>;
}

/// What is wrong with a recipe's input, given its fixed fields and the names of those taken from the alert.
/// `None` when there is no such recipe.
pub type CheckRecipe = fn(&str, &Map<String, Value>, &[&str]) -> Option<Vec<FieldError>>;

#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
mod money {
    use super::MICROS;

    pub fn micros(usd: f64) -> i64 {
        (usd * MICROS).round_ties_even() as i64
    }

    pub fn usd(micros: i64) -> f64 {
        micros as f64 / MICROS
    }
}
pub use money::{micros, usd};
