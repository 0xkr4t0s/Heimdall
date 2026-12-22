//! What the helper does for Heimdall: the fixed list of `heimdall_helper_protocol::action`. Each is
//! checked here, on this side, against that list and the helper's own settings.

use std::path::Path;

use heimdall_helper_protocol::action::{ALL, Check, Progress, StatusReport, TestReport};
use heimdall_helper_protocol::ask::{Ask, AskModels, AskSignIn, AskSignOut};
use heimdall_helper_protocol::change::{CodeCheck, CodePullRequest, CodeReview};
use heimdall_helper_protocol::coding::{CodeCleanUp, CodeSession, CodeStorage};
use heimdall_helper_protocol::{Action, Failure, FailureCode, HelperInfo, Status, TestContainer};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::ask::Plans;
use crate::coding::Coding;
use crate::docker::Docker;
use crate::images::TEST;
use crate::sandbox::{Job, Said, Sandbox};
use crate::settings::Settings;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug)]
pub struct Actions {
    allowed: Vec<&'static str>,
    sandbox: Sandbox,
    coding: Coding,
    plans: Plans,
}

/// Where an action's parts go while it runs.
pub type Events = mpsc::Sender<Value>;

/// What Heimdall sends to an action while it runs.
pub type Messages = mpsc::Receiver<Value>;

fn input<A: Action>(input: Value) -> Result<A, Failure> {
    serde_json::from_value(input)
        .map_err(|e| Failure::new(FailureCode::BadInput, format!("the helper can't read that request: {e}")))
}

pub(crate) fn value(part: impl Serialize) -> Result<Value, Failure> {
    serde_json::to_value(part).map_err(|e| Failure::new(FailureCode::Internal, e.to_string()))
}

impl Actions {
    /// `folder` is the helper's own; `purpose` is which of its commands this is for.
    pub fn new(settings: &Settings, folder: &Path, purpose: &str) -> Self {
        let docker = Docker::find(settings.docker.as_deref());
        let sandbox = Sandbox::new(docker, (&settings.limits).into(), folder, purpose);
        Self {
            allowed: settings.allowed(),
            coding: Coding::new(&settings.code, &sandbox, folder),
            plans: Plans::new(&sandbox),
            sandbox,
        }
    }

    /// Removes what a helper that was killed left behind. Without Docker there is nothing to do yet.
    pub async fn tidy(&self) {
        let _ = self.sandbox.tidy().await;
    }

    /// What the helper tells Heimdall about itself.
    pub fn info(&self) -> HelperInfo {
        HelperInfo {
            name: rustix::system::uname().nodename().to_string_lossy().chars().take(100).collect(),
            platform: format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
            version: VERSION.to_owned(),
            actions: self.allowed.iter().map(|&name| name.to_owned()).collect(),
        }
    }

    /// Does `name` with `given`. It must be stopped with `cancel` and not by dropping it, so that no
    /// container is left.
    pub async fn run(
        &self,
        name: &str,
        given: Value,
        messages: Messages,
        cancel: &CancellationToken,
        events: &Events,
    ) -> Result<Value, Failure> {
        if ALL.contains(&name) && !self.allowed.contains(&name) {
            return Err(Failure::new(FailureCode::NotAllowed, "the helper's own settings don't allow this"));
        }
        match name {
            Status::NAME => {
                let Status {} = input(given)?;
                value(self.status().await)
            }
            TestContainer::NAME => {
                let TestContainer {} = input(given)?;
                value(self.test(cancel, events).await?)
            }
            CodeSession::NAME => {
                let session: CodeSession = input(given)?;
                value(self.coding.run(&self.sandbox, session, messages, cancel, events).await?)
            }
            CodeStorage::NAME => {
                let CodeStorage {} = input(given)?;
                value(self.coding.storage().await?)
            }
            CodeCleanUp::NAME => {
                let what: CodeCleanUp = input(given)?;
                value(self.coding.clean_up(&self.sandbox, what, cancel).await?)
            }
            CodeReview::NAME => {
                let review: CodeReview = input(given)?;
                value(self.coding.review(&self.sandbox, review, cancel, events).await?)
            }
            CodeCheck::NAME => {
                let check: CodeCheck = input(given)?;
                value(self.coding.check(&self.sandbox, check, cancel, events).await?)
            }
            CodePullRequest::NAME => {
                let change: CodePullRequest = input(given)?;
                value(self.coding.send(change).await?)
            }
            Ask::NAME => {
                let ask: Ask = input(given)?;
                value(self.plans.ask(&self.sandbox, ask, cancel, events).await?)
            }
            AskModels::NAME => {
                let AskModels { provider } = input(given)?;
                value(self.plans.models(&self.sandbox, provider, cancel, events).await?)
            }
            AskSignIn::NAME => {
                let AskSignIn { provider } = input(given)?;
                value(self.plans.sign_in(&self.sandbox, provider, messages, cancel, events).await?)
            }
            AskSignOut::NAME => {
                let AskSignOut { provider } = input(given)?;
                value(self.plans.sign_out(provider).await?)
            }
            _ => Err(Failure::new(
                FailureCode::UnknownAction,
                "the helper doesn't know this action; it may need an update",
            )),
        }
    }

    pub async fn status(&self) -> StatusReport {
        let docker = self.sandbox.docker().version().await;
        StatusReport {
            version: VERSION.to_owned(),
            docker_problem: docker.as_ref().err().map(|e| e.message.clone()),
            docker_version: docker.ok(),
            containers: self.sandbox.running(),
            limits: self.sandbox.limits().clone(),
        }
    }

    async fn test(&self, cancel: &CancellationToken, events: &Events) -> Result<TestReport, Failure> {
        let limits = self.sandbox.limits();
        let env = vec![
            format!("MEMORY_BYTES={}", u64::from(limits.memory_mb) * 1024 * 1024),
            format!("PROCESSES={}", limits.processes),
        ];
        let job = Job { image: &TEST, command: &[], env, hosts: &[], limits, volumes: &[] };
        let slot = self.sandbox.slot()?;
        let (said, mut heard) = mpsc::channel(16);
        let run = async {
            let ended = self.sandbox.run(&slot, &job, None, cancel, &said).await;
            drop(said);
            ended
        };
        let listen = async {
            let mut checks = Vec::new();
            while let Some(said) = heard.recv().await {
                let text = match said {
                    Said::Note(text) => text,
                    Said::Started => "The container is running",
                    Said::Line(line) => {
                        checks.extend(read_check(&line));
                        continue;
                    }
                    Said::Raw(_) => continue,
                };
                let _ = events.send(value(Progress { text: text.to_owned() }).unwrap_or_default()).await;
            }
            checks
        };
        let (ended, checks) = tokio::join!(run, listen);
        ended?;
        let expected = test_checks();
        if checks.len() != expected {
            let text = format!("the test ended after {} of {expected} checks", checks.len());
            return Err(Failure::new(FailureCode::ContainerFailed, text));
        }
        Ok(TestReport { sealed: checks.iter().all(|c| c.held), checks })
    }
}

/// How many checks `images/test.sh` makes. One that never answers must not look like one that held.
fn test_checks() -> usize {
    TEST.files.iter().flat_map(|(_, text)| text.lines()).filter(|l| l.starts_with("check \"")).count()
}

/// A line of `images/test.sh`.
fn read_check(line: &str) -> Option<Check> {
    let (result, name) = line.split_once('\t')?;
    let held = match result {
        "held" => true,
        "broken" => false,
        _ => return None,
    };
    Some(Check { name: name.to_owned(), held })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    async fn run(settings: &Settings, name: &str, given: Value) -> Result<Value, Failure> {
        let actions = Actions::new(settings, Path::new("/tmp"), "unit");
        let ((events, _heard), (_say, messages)) = (mpsc::channel(1), mpsc::channel(1));
        actions.run(name, given, messages, &CancellationToken::new(), &events).await
    }

    fn without_docker() -> Settings {
        Settings { docker: Some("/nowhere/docker".into()), ..Default::default() }
    }

    #[tokio::test]
    async fn an_unknown_action_is_refused() {
        for name in ["", "shell", "Status", "status ", "run_container"] {
            let failure = run(&without_docker(), name, json!({"command": "id"})).await.unwrap_err();
            assert_eq!(failure.code, FailureCode::UnknownAction, "{name}");
        }
    }

    #[tokio::test]
    async fn an_input_with_anything_more_is_refused() {
        for (name, given) in [
            ("status", json!({"image": "x"})),
            ("status", json!(null)),
            ("test_container", json!({"hosts": []})),
            ("code_session", json!({"session": null, "size": {"cols": 80, "rows": 24}, "repository": "x"})),
            ("code_storage", json!({"path": "/"})),
            ("code_clean_up", json!({"what": "volume", "name": "x"})),
            ("code_review", json!({"session": "0a1b2c3d", "repository": "x"})),
            ("code_check", json!({"session": "0a1b2c3d", "command": "id"})),
            (
                "code_pull_request",
                json!({"session": "0a1b2c3d", "version": "x", "title": "t", "text": "", "branch": "main"}),
            ),
            ("ask_models", json!({"provider": "x"})),
            ("ask_models", json!({"provider": "grok", "hosts": []})),
            ("ask_sign_in", json!({"provider": "claude", "volume": "x"})),
            ("ask_sign_out", json!({})),
        ] {
            let failure = run(&without_docker(), name, given).await.unwrap_err();
            assert_eq!(failure.code, FailureCode::BadInput, "{name}");
        }
    }

    #[tokio::test]
    async fn what_the_settings_leave_out_is_refused() {
        let settings = Settings { actions: Some(vec!["status".into()]), ..without_docker() };
        let failure = run(&settings, "test_container", json!({})).await.unwrap_err();
        assert_eq!(failure.code, FailureCode::NotAllowed);
        assert!(run(&settings, "status", json!({})).await.is_ok());
        assert_eq!(Actions::new(&settings, Path::new("/tmp"), "unit").info().actions, ["status"]);
    }

    #[tokio::test]
    async fn status_answers_without_docker() {
        let status = run(&without_docker(), "status", json!({})).await.unwrap();
        assert_eq!(status["docker_version"], Value::Null);
        assert!(status["docker_problem"].as_str().unwrap().contains("isn't installed"));
        assert_eq!(status["limits"]["memory_mb"], 2048);
        let failure = run(&without_docker(), "test_container", json!({})).await.unwrap_err();
        assert_eq!(failure.code, FailureCode::DockerUnavailable);
    }

    #[test]
    fn the_test_containers_lines_are_read() {
        assert_eq!(read_check("held\tIt holds"), Some(Check { name: "It holds".into(), held: true }));
        assert_eq!(read_check("broken\tIt holds"), Some(Check { name: "It holds".into(), held: false }));
        assert_eq!(read_check("held"), None);
        assert_eq!(test_checks(), 11);
    }
}
