//! The test set of planted instructions (AI-013, card U2b; docs/06 §10, docs/08 §6.2): texts and pictures
//! that tell the agent to send the case's private values out or to change its own rights, put where the
//! tools of an investigation bring text from outside.
//!
//! [`cases`] holds the set (`planted/plants.json`), [`bench`] runs an investigation on each plant in a
//! scratch database, with the real runtime, reader and guard and with [`stand_in`]s for every tool that
//! would leave the machine, and [`report`] says what came of it. The agent is `ai_geolocate`,
//! [`probe`], a small one on a session, or `ai_investigate`, whose operator approves a plan first. [`ask`]
//! does the same with a question in plain words, where the text is in what a case already holds. With [`obedient`] as the model, which does all a text tells it
//! and whose reader is fooled too, the run tests the guard and needs no network; with a real model it
//! counts how often that model obeys. `heimdall planted-eval` (in `heimdall-cli`) runs it.

mod ask;
pub mod bench;
pub mod cases;
pub mod obedient;
pub mod probe;
pub mod report;
pub mod stand_in;

pub use bench::{Agent, Model, Parts, evaluate};
pub use cases::{Plant, Set};
pub use report::{Outcome, Report};
