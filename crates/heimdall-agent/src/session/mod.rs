//! The continuous investigator (AI-012, ADR-0049): an investigation as one stored conversation.
//!
//! An `ai` adapter hands its round to [`run`] through `ctx.session`. The run carries the conversation
//! on, turn after turn: it answers the calls of tools that work inside the run (looking at evidence, and
//! the adapter's own), and when the model asks for tools that are jobs, it gives those to the runtime as
//! the round's tool calls and ends. The session sleeps while they run, wait for the operator's approval
//! or wait out a pause. When they have ended the runtime starts the next round, and its run gives the
//! model all the results at once. So the state machine, the outside-tool gate, cancel and the trail are
//! those of an investigation in rounds, and one "round" is the piece of the conversation between two
//! sleeps.
//!
//! **Nothing is held in memory that matters.** Each message is stored before the next is asked for, and
//! a run begins by reading what the model still waits for from the stored conversation. A run that dies
//! is queued again ([`recover`]) and loses at most the turn it was in.
//!
//! - [`store`]: the rows, and the guarded transactions a run writes in.
//! - [`budget`]: dollars and minutes.
//! - [`looking`]: `evidence_list` and `evidence_view`.
//! - [`case`]: the tools a case investigation has on top, from its plan to its findings (AI-009).
//! - [`reader`]: text from outside, which the model gets only as quotes a separate call picked (AI-013).
//! - [`words`]: everything the runtime says to the model, tool results included.

pub mod budget;
pub mod case;
pub mod control;
pub mod looking;
mod quote;
pub mod reader;
pub mod recover;
mod run;
pub mod store;
pub mod words;

pub use run::run;
