//! Asking in plain words (AI-015, ADR-0059): the operator asks, the model searches the cases with tools
//! that only read, and answers with the entities and files it rests on.
//!
//! - [`tools`]: what the model can search with. Each call is a step whose input is a query of the API.
//! - [`run`]: the worker's side, [`Desk`]: takes the questions that wait and holds the conversations.
//! - [`answer`]: what an answer is, and the check that everything it cites was shown.
//! - [`store`]: questions, steps and messages (`core.question*`), and how a changed step or a further
//!   question makes a new question out of an old one.
//! - [`routes`]: the API's side, which contacts no model.
//!
//! A question may use the cases whose AI policy is `hosted`; the others are left out and named to the
//! operator, never to the model.

pub mod answer;
pub mod reader;
pub mod routes;
pub mod run;
pub mod shape;
pub mod store;
pub mod tools;

pub use routes::router;
pub use run::{Desk, Pace};

/// The one policy that lets a case's content leave for a model Heimdall doesn't run.
pub(crate) const HOSTED: &str = "hosted";
