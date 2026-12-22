//! The actions that take a coding session's change out of its container (AI-016, ADR-0062, card K3):
//! show it, run the checks on it, and send it as a pull request.
//!
//! The API names a session and a version it was shown. Which repository and branch that goes to is the
//! helper's own affair, and there is no way to ask for anything but a pull request.

use serde::{Deserialize, Serialize};

use crate::action::{Action, Nothing, Progress};

/// Takes a session's committed change out, applies it to the helper's own copy of the source and says
/// what is in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeReview {
    pub session: String,
}

impl Action for CodeReview {
    const NAME: &'static str = "code_review";
    type Event = Progress;
    type Output = ChangeReport;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeReport {
    pub session: String,
    /// Names exactly what this report shows, for [`CodePullRequest`]. The same change on the same base
    /// has the same version.
    pub version: String,
    /// The commit of the repository the change starts from.
    pub base: String,
    /// The session's last commit, as the container gave it.
    pub head: String,
    /// In the order of their paths. A file that moved is one that went and one that came.
    pub files: Vec<ChangedFile>,
    /// Why this can't become a pull request, for the operator. Empty when it can.
    pub problems: Vec<String>,
    /// Files with changes that aren't committed, and so aren't part of this.
    pub uncommitted: Vec<String>,
    /// The messages of the session's commits, the oldest first: words to start from.
    pub messages: Vec<String>,
    /// Where a pull request goes: its repository, the branch it asks to change, and its own.
    pub repository: String,
    pub target: String,
    pub branch: String,
    pub branch_state: BranchState,
    /// Who its commit says it is from: the name and address Git has on this computer.
    pub author: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchState {
    /// The repository doesn't have it.
    New,
    /// The helper sent it earlier, and another pull request of the session adds to it.
    Sent,
    /// Somebody else changed it since, so nothing can be added from here.
    Changed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    pub path: String,
    pub kind: ChangeKind,
    /// What deserves a closer look, by where the file is.
    pub areas: Vec<Area>,
    /// The change makes it a file that can be run.
    pub executable: bool,
    /// Lines; zero for a file that isn't text.
    pub added: u64,
    pub removed: u64,
    /// The hunks as Git writes them, from the first `@@`. Empty when only the file's rights changed or
    /// there is no line in it.
    pub diff: Option<String>,
    /// Why there is no `diff`.
    pub unshown: Option<Unshown>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unshown {
    Binary,
    TooLarge,
}

/// Parts of the source where a small change can do much.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Area {
    /// What leaves the machine, and how.
    Egress,
    /// The sign-in, the keys and the guard that keeps them out of prompts.
    SignIn,
    Evidence,
    Migrations,
    Dependencies,
    /// What runs when Heimdall is built, tested or started.
    Build,
    /// What coding agents are told.
    AgentInstructions,
    /// The local helper, which reviews this very change.
    Helper,
}

/// Runs the checks of the repository on what a session changed, in the coding container and without
/// Claude's sign-in. The code under test runs there too, so the answer is only as honest as the change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeCheck {
    pub session: String,
}

impl Action for CodeCheck {
    const NAME: &'static str = "code_check";
    /// What runs now.
    type Event = Progress;
    type Output = CheckReport;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckReport {
    /// The commit they ran on.
    pub head: String,
    /// There were changes on top of it that aren't committed, and the checks saw them.
    pub uncommitted: bool,
    /// Empty when nothing that changed has a check.
    pub steps: Vec<CheckStep>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckStep {
    /// The command.
    pub name: String,
    pub passed: bool,
    pub seconds: u64,
    /// The end of what it printed, when it failed.
    pub output: String,
}

/// Sends a version that [`CodeReview`] showed to a branch of its own and opens a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodePullRequest {
    pub session: String,
    pub version: String,
    pub title: String,
    pub text: String,
}

/// The longest title and text, in characters. GitHub takes 256 and 65,536.
pub const TITLE_MAX: usize = 200;
pub const TEXT_MAX: usize = 50_000;

impl CodePullRequest {
    /// Why the title or the text can't be used.
    pub fn problem(&self) -> Option<String> {
        if self.title.trim().is_empty()
            || self.title.chars().count() > TITLE_MAX
            || self.title.chars().any(char::is_control)
        {
            return Some(format!("the title must be one line of 1 to {TITLE_MAX} characters"));
        }
        let unseen = |c: char| c.is_control() && !matches!(c, '\n' | '\r' | '\t');
        if self.text.chars().count() > TEXT_MAX || self.text.chars().any(unseen) {
            return Some(format!(
                "the text can have up to {TEXT_MAX} characters, without control characters"
            ));
        }
        None
    }
}

impl Action for CodePullRequest {
    const NAME: &'static str = "code_pull_request";
    type Event = Nothing;
    type Output = SentChange;
}

/// The branch is in the repository whenever this is the answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentChange {
    pub branch: String,
    pub commit: String,
    /// The pull request's address.
    pub url: Option<String>,
    /// It was open already and has the change now.
    pub updated: bool,
    /// Without one: why, and where the operator opens it themselves.
    pub problem: Option<String>,
    pub open_at: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_is_one_line_and_a_text_is_text() {
        let with = |title: &str, text: &str| {
            let (title, text) = (title.to_owned(), text.to_owned());
            CodePullRequest { session: "a".into(), version: "b".into(), title, text }.problem()
        };
        assert_eq!(with("Fix ti_rdap", "Why:\r\n\t- so\n"), None);
        assert_eq!(with(&"é".repeat(TITLE_MAX), ""), None);
        for title in ["", "  ", "a\nb", "a\x1b[1m", &"x".repeat(TITLE_MAX + 1)] {
            assert!(with(title, "").is_some(), "{title:?}");
        }
        assert!(with("a", "b\x1b[1m").is_some());
        assert!(with("a", &"x".repeat(TEXT_MAX + 1)).is_some());
    }
}
