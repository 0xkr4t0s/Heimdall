//! The fixed list of actions. Heimdall can ask for one of these and nothing else: there is no action
//! that takes a command, an image name, a path or a host.
//!
//! **To add one:** a type here that implements [`Action`], its name in [`ALL`], and an arm in the
//! helper's `actions.rs`. A helper that is older answers `unknown_action`, which tells the operator
//! to update it.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::ask::{Ask, AskModels, AskSignIn, AskSignOut};
use crate::change::{CodeCheck, CodePullRequest, CodeReview};
use crate::coding::{CodeCleanUp, CodeSession, CodeStorage};

/// Something Heimdall may ask the helper for. The value itself is the input.
pub trait Action: Serialize + DeserializeOwned + Send + 'static {
    const NAME: &'static str;
    /// What it streams while it runs.
    type Event: Serialize + DeserializeOwned + Send + 'static;
    /// What it ends with.
    type Output: Serialize + DeserializeOwned + Send + 'static;
}

/// An action that takes messages while it runs. They are only sent once its first event has arrived, so
/// a helper that doesn't know the action never gets one.
pub trait Interactive: Action {
    type Message: Serialize + DeserializeOwned + Send + 'static;
}

/// The names of every action of this version.
pub const ALL: [&str; 12] = [
    Status::NAME,
    TestContainer::NAME,
    CodeSession::NAME,
    CodeStorage::NAME,
    CodeCleanUp::NAME,
    CodeReview::NAME,
    CodeCheck::NAME,
    CodePullRequest::NAME,
    Ask::NAME,
    AskModels::NAME,
    AskSignIn::NAME,
    AskSignOut::NAME,
];

/// What an action that streams nothing streams.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Nothing {}

/// How the helper and its Docker are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Status {}

impl Action for Status {
    const NAME: &'static str = "status";
    type Event = Nothing;
    type Output = StatusReport;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusReport {
    /// The helper's own version.
    pub version: String,
    /// The Docker server's version, when it answers.
    pub docker_version: Option<String>,
    /// Why containers can't be started, in words for the operator.
    pub docker_problem: Option<String>,
    /// Containers the helper has running now.
    pub containers: u32,
    /// The limits of the helper's own settings, which Heimdall can't change.
    pub limits: Limits,
}

/// What a container gets at most.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Limits {
    pub memory_mb: u32,
    pub cpus: f64,
    pub processes: u32,
    /// Everything a container can write, held in memory and gone with it.
    pub scratch_mb: u32,
    pub timeout_s: u32,
    /// How many actions that start a container run at once.
    pub at_once: u32,
}

/// Starts a harmless container the way every container is started, and lets it try what it must not
/// be able to do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestContainer {}

impl Action for TestContainer {
    const NAME: &'static str = "test_container";
    type Event = Progress;
    type Output = TestReport;
}

/// One line about what is happening.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestReport {
    /// Every check held.
    pub sealed: bool,
    pub checks: Vec<Check>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    /// What should hold, e.g. "It can't write to its own system files".
    pub name: String,
    pub held: bool,
}
