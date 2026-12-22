//! NFR-013: how the helper starts containers and that it always removes them, with a stand-in for
//! `docker`. That the real Docker seals them is checked by `heimdall-helper test`, which CI runs.
#![allow(clippy::unwrap_used)]

mod common;

use common::FakeDocker;
use heimdall_helper::settings::Settings;
use heimdall_helper_protocol::{Failure, FailureCode};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// For an action that takes no messages.
fn nothing() -> mpsc::Receiver<Value> {
    mpsc::channel(1).1
}

async fn test(
    docker: &FakeDocker,
    settings: &Settings,
    cancel: &CancellationToken,
) -> Result<Value, Failure> {
    let (events, mut heard) = mpsc::channel(16);
    let listen = tokio::spawn(async move { while heard.recv().await.is_some() {} });
    let ended = docker.actions(settings).run("test_container", json!({}), nothing(), cancel, &events).await;
    drop(events);
    listen.await.unwrap();
    ended
}

fn all_removed(docker: &FakeDocker, made: usize) {
    let found = docker.made();
    assert_eq!(found.len(), made, "{found:#?}");
    assert!(found.iter().all(|(_, removed)| *removed), "{found:#?}");
}

#[tokio::test]
async fn a_container_is_sealed_and_removed() {
    let docker = FakeDocker::new().sealed();
    let report = test(&docker, &docker.settings(), &CancellationToken::new()).await.unwrap();
    assert_eq!(report["sealed"], true);
    assert_eq!(report["checks"].as_array().unwrap().len(), 11);
    all_removed(&docker, 4);

    let log = docker.log();
    let created: Vec<&String> = log.iter().filter(|l| l.starts_with("create ")).collect();
    for line in &created {
        for flag in [
            "--pull=never",
            "--user=65534:65534",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges",
            "--read-only",
            "--ipc=none",
            "--dns-search=.",
            "--memory=",
            "--memory-swap=",
            "--cpus=",
            "--pids-limit=",
        ] {
            assert!(line.contains(flag), "{flag} is missing: {line}");
        }
        for never in ["--volume", "--mount", " -v ", "--privileged", "--cap-add", "--publish", "docker.sock"]
        {
            assert!(!line.contains(never), "{never}: {line}");
        }
    }
    let [proxy, container] = created[..] else { panic!("{created:#?}") };
    assert!(proxy.contains("-out "));
    // The container is only ever on the inner network, which has no way out.
    assert!(container.contains("-in ") && !container.contains("-out"));
    let inner = log.iter().find(|l| l.starts_with("network create") && l.ends_with("-in")).unwrap();
    assert!(inner.contains("--internal") && inner.contains("gateway_mode_ipv4=isolated"));
    let limits = ["--memory=2048m", "--memory-swap=2048m", "--cpus=2", "--pids-limit=256", "size=512m"];
    assert!(limits.iter().all(|l| container.contains(l)), "{container}");
}

#[tokio::test]
async fn a_broken_check_is_reported_and_a_missing_one_is_a_failure() {
    let lines = "held\tIt holds\n".repeat(10);
    let docker = FakeDocker::new().with("output", &format!("{lines}broken\tIt doesn't\n"));
    let report = test(&docker, &docker.settings(), &CancellationToken::new()).await.unwrap();
    assert_eq!(report["sealed"], false);

    let docker = FakeDocker::new().with("output", &lines);
    let failure = test(&docker, &docker.settings(), &CancellationToken::new()).await.unwrap_err();
    assert_eq!(failure.code, FailureCode::ContainerFailed);
    assert!(failure.message.contains("10 of 11"), "{failure}");
}

#[tokio::test]
async fn cancelling_removes_everything() {
    let docker = FakeDocker::new().with("hang", "");
    let (settings, cancel) = (docker.settings(), CancellationToken::new());
    let stop = async {
        docker.asked("start --attach").await;
        cancel.cancel();
    };
    let (ended, ()) = tokio::join!(test(&docker, &settings, &cancel), stop);
    assert_eq!(ended.unwrap_err().code, FailureCode::Cancelled);
    assert!(docker.made().len() >= 3);
    all_removed(&docker, docker.made().len());
}

#[tokio::test]
async fn a_container_that_takes_too_long_is_stopped_and_removed() {
    let docker = FakeDocker::new().with("hang", "");
    let mut settings = docker.settings();
    settings.limits.timeout_s = 1;
    let failure = test(&docker, &settings, &CancellationToken::new()).await.unwrap_err();
    assert_eq!(failure.code, FailureCode::TimedOut);
    all_removed(&docker, docker.made().len());
}

#[tokio::test]
async fn a_failure_anywhere_removes_what_was_made() {
    for refuse in ["network create", "create", "network connect", "start"] {
        // Every command that starts like this fails, so the run ends at the first of them.
        let docker = FakeDocker::new().sealed().with("refuse", refuse);
        let failure = test(&docker, &docker.settings(), &CancellationToken::new()).await.unwrap_err();
        assert_eq!(failure.code, FailureCode::ContainerFailed, "{refuse}: {failure}");
        assert!(docker.made().iter().all(|(_, removed)| *removed), "{refuse}: {:#?}", docker.made());
    }
    let docker = FakeDocker::new().with("exit", "3");
    let failure = test(&docker, &docker.settings(), &CancellationToken::new()).await.unwrap_err();
    assert!(failure.message.contains("ended with 3"), "{failure}");
    all_removed(&docker, 4);
}

#[tokio::test]
async fn no_more_containers_run_than_the_settings_allow() {
    let docker = FakeDocker::new().with("hang", "");
    let mut settings = docker.settings();
    settings.limits.at_once = 1;
    let (actions, cancel) = (docker.actions(&settings), CancellationToken::new());
    let (events, mut heard) = mpsc::channel(16);
    tokio::spawn(async move { while heard.recv().await.is_some() {} });
    let first = {
        let (actions, cancel, events) = (actions.clone(), cancel.clone(), events.clone());
        tokio::spawn(
            async move { actions.run("test_container", json!({}), nothing(), &cancel, &events).await },
        )
    };
    docker.asked("start --attach").await;
    assert_eq!(actions.status().await.containers, 1);
    let second = actions.run("test_container", json!({}), nothing(), &cancel, &events).await;
    assert_eq!(second.unwrap_err().code, FailureCode::Busy);
    cancel.cancel();
    assert_eq!(first.await.unwrap().unwrap_err().code, FailureCode::Cancelled);
    assert_eq!(actions.status().await.containers, 0);
}

#[tokio::test]
async fn what_a_killed_helper_left_is_removed_first() {
    let docker = FakeDocker::new().sealed().with("left", "abc123\ndef456\n");
    test(&docker, &docker.settings(), &CancellationToken::new()).await.unwrap();
    let log = docker.log();
    let at = |line: &str| log.iter().position(|l| l == line).unwrap_or_else(|| panic!("{line}: {log:#?}"));
    let first = log.iter().position(|l| l.starts_with("network create")).unwrap();
    assert!(at("rm --force --volumes abc123 def456") < first && at("network rm abc123 def456") < first);
    // Only its own: the lists are asked for by this helper's label.
    let lists = log.iter().filter(|l| l.starts_with("ps ") || l.starts_with("network ls"));
    assert!(lists.clone().count() == 2 && lists.clone().all(|l| l.contains("label=io.heimdall.helper=run-")));
}

#[tokio::test]
async fn an_old_docker_is_refused() {
    let docker = FakeDocker::new().with("version", "27.5.1\n");
    let failure = test(&docker, &docker.settings(), &CancellationToken::new()).await.unwrap_err();
    assert_eq!(failure.code, FailureCode::DockerUnavailable);
    assert!(failure.message.contains("too old"), "{failure}");
    assert!(docker.made().is_empty());
}
