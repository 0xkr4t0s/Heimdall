//! AI-016: the coding container and its volumes, with a stand-in for `docker`. `tests/docker.rs` runs
//! the real image.
#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::FakeDocker;
use heimdall_helper::actions::Actions;
use heimdall_helper::images;
use heimdall_helper_protocol::{Failure, FailureCode};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

const SIZE: [u16; 2] = [120, 40];

/// A session under way.
struct Session {
    say: mpsc::Sender<Value>,
    events: mpsc::Receiver<Value>,
    cancel: CancellationToken,
    ended: JoinHandle<Result<Value, Failure>>,
}

impl Session {
    fn start(actions: &Arc<Actions>, session: Value) -> Self {
        let ((say, messages), (events, heard)) = (mpsc::channel(16), mpsc::channel(16));
        let (actions, cancel) = (Arc::clone(actions), CancellationToken::new());
        let given = json!({"session": session, "size": {"cols": SIZE[0], "rows": SIZE[1]}});
        let stop = cancel.clone();
        let ended =
            tokio::spawn(async move { actions.run("code_session", given, messages, &stop, &events).await });
        Self { say, events: heard, cancel, ended }
    }

    async fn event(&mut self, kind: &str) -> Value {
        let next = async {
            loop {
                let event = self.events.recv().await.expect("the session ended");
                if event["type"] == kind {
                    return event;
                }
            }
        };
        timeout(Duration::from_secs(20), next).await.unwrap()
    }

    async fn end(self) -> Result<Value, Failure> {
        let mut events = self.events;
        tokio::spawn(async move { while events.recv().await.is_some() {} });
        timeout(Duration::from_secs(20), self.ended).await.unwrap().unwrap()
    }
}

async fn ask(docker: &FakeDocker, action: &str, given: Value) -> Result<Value, Failure> {
    let ((events, _heard), (_say, messages)) = (mpsc::channel(1), mpsc::channel(1));
    docker.actions(&docker.settings()).run(action, given, messages, &CancellationToken::new(), &events).await
}

/// A docker with one session on it.
fn with_session(id: &str) -> FakeDocker {
    let inspected = json!([{
        "CreatedAt": "2026-12-22T10:00:00Z",
        "Labels": {"io.heimdall.helper.session": id},
        "Name": "x",
    }]);
    FakeDocker::new().with("volumes", "x\n").with("inspect", &inspected.to_string())
}

#[tokio::test]
async fn a_new_session_gets_a_copy_and_then_claude() {
    let docker = FakeDocker::new();
    let mut session = Session::start(&docker.actions(&docker.settings()), Value::Null);
    let id = session.event("started").await["session"].as_str().unwrap().to_owned();
    session.say.send(json!({"type": "keys", "data": "aGk="})).await.unwrap();
    // The stand-in shows what it is sent: the message for terminal.py.
    let shown = session.event("output").await;
    assert_eq!(shown["data"], "awAAAAJoaQ==");
    session.say.send(json!({"type": "size", "cols": 1, "rows": 9999})).await.unwrap();
    assert_eq!(session.event("output").await["data"], "cwAAAAYyMHgzMDA=");
    session.say.send(json!({"type": "stop"})).await.unwrap();
    assert_eq!(session.end().await.unwrap(), json!({"session": id, "reason": "stopped"}));

    let log = docker.log();
    let created: Vec<&String> = log.iter().filter(|l| l.starts_with("create ")).collect();
    let [copy_proxy, copy, proxy, claude] = created[..] else { panic!("{created:#?}") };
    let work = format!("-code-{id},dst=/work");
    // Whoever copies the source reaches its host only, and doesn't get the sign-in.
    assert!(copy_proxy.ends_with(" github.com:443"), "{copy_proxy}");
    assert!(copy.contains(&work) && !copy.contains("/claude") && !copy.contains("--interactive"), "{copy}");
    assert!(copy.ends_with(&format!("clone.sh {id} https://github.com/0xkr4t0s/Heimdall main")), "{copy}");
    // Claude reaches no place where code could be pushed.
    assert!(proxy.contains(" api.anthropic.com:443") && !proxy.contains("github"), "{proxy}");
    assert!(claude.contains(&work) && claude.contains("-sign-in,dst=/claude"), "{claude}");
    assert!(claude.ends_with(&format!("session.sh {id} 120x40")), "{claude}");
    for line in [copy, claude] {
        for flag in [
            "--user=65534:65534",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges",
            "--read-only",
            "--ipc=none",
            "--memory=8192m",
            "--memory-swap=8192m",
            "--cpus=4",
            "--pids-limit=2048",
        ] {
            assert!(line.contains(flag), "{flag} is missing: {line}");
        }
        let mounts = line.split(' ').filter(|w| w.starts_with("--mount"));
        assert!(mounts.clone().all(|m| m.starts_with("--mount=type=volume,src=heimdall-helper-")), "{line}");
        assert!(!line.contains("--volume") && !line.contains(" -v ") && !line.contains("docker.sock"));
    }
    assert!(docker.made().iter().all(|(_, removed)| *removed), "{:#?}", docker.made());
    assert!(!log.iter().any(|l| l.starts_with("volume rm")), "the session's volume stays");
}

#[tokio::test]
async fn a_session_that_never_got_its_copy_leaves_nothing() {
    let docker = FakeDocker::new().with("exit", "128");
    let session = Session::start(&docker.actions(&docker.settings()), Value::Null);
    assert_eq!(session.end().await.unwrap_err().code, FailureCode::ContainerFailed);
    let log = docker.log();
    let made = log.iter().find(|l| l.starts_with("volume create")).unwrap().rsplit(' ').next().unwrap();
    assert!(log.contains(&format!("volume rm --force {made}")), "{log:#?}");
    assert!(docker.made().iter().all(|(_, removed)| *removed));
}

#[tokio::test]
async fn an_earlier_session_goes_on_without_a_new_copy() {
    let docker = with_session("0a1b2c3d");
    let mut session = Session::start(&docker.actions(&docker.settings()), json!("0a1b2c3d"));
    assert_eq!(session.event("started").await["session"], "0a1b2c3d");
    session.cancel.cancel();
    assert_eq!(session.end().await.unwrap_err().code, FailureCode::Cancelled);
    assert!(!docker.log().iter().any(|l| l.contains("clone.sh")));
    assert!(docker.made().iter().all(|(_, removed)| *removed));
}

#[tokio::test]
async fn only_a_session_of_this_helper_can_be_named() {
    let docker = with_session("0a1b2c3d");
    for id in ["ffffffff", "", "0a1b2c3d,dst=/etc", "../0a1b2c3d", "--all"] {
        let given = json!({"session": id, "size": {"cols": 80, "rows": 24}});
        for (action, given) in [
            ("code_session", given),
            ("code_clean_up", json!({"what": "session", "session": id})),
            ("code_clean_up", json!({"what": "build_files", "session": id})),
        ] {
            assert_eq!(ask(&docker, action, given).await.unwrap_err().code, FailureCode::BadInput, "{id}");
        }
    }
    let log = docker.log();
    assert!(!log.iter().any(|l| l.starts_with("create") || l.starts_with("volume rm")), "{log:#?}");
}

#[tokio::test]
async fn one_session_runs_at_a_time_and_is_not_deleted_meanwhile() {
    let docker = with_session("0a1b2c3d");
    let actions = docker.actions(&docker.settings());
    let mut first = Session::start(&actions, json!("0a1b2c3d"));
    first.event("started").await;
    let second = Session::start(&actions, json!("0a1b2c3d"));
    assert_eq!(second.end().await.unwrap_err().code, FailureCode::Busy);
    for what in [json!({"what": "session", "session": "0a1b2c3d"}), json!({"what": "sign_in"})] {
        let ((events, _heard), (_say, messages)) = (mpsc::channel(1), mpsc::channel(1));
        let cancel = CancellationToken::new();
        let refused = actions.run("code_clean_up", what, messages, &cancel, &events).await;
        assert_eq!(refused.unwrap_err().code, FailureCode::Busy);
    }
    // Other work isn't kept out by it.
    assert_eq!(actions.status().await.containers, 0);
    first.cancel.cancel();
    first.end().await.unwrap_err();
}

#[tokio::test]
async fn a_session_that_is_closed_or_runs_too_long_says_so() {
    let docker = with_session("0a1b2c3d").with("hang", "");
    let mut settings = docker.settings();
    settings.code.hours = 0; // Not a setting anyone can write; here it is over at once.
    let ended = Session::start(&docker.actions(&settings), json!("0a1b2c3d")).end().await;
    assert_eq!(ended.unwrap()["reason"], "time_up");
    assert!(docker.made().iter().all(|(_, removed)| *removed));
}

#[tokio::test]
async fn what_is_on_disk_is_listed_and_cleaned_up() {
    let docker = with_session("0a1b2c3d");
    let owner = {
        // The helper's own volumes are named after its folder.
        ask(&docker, "code_clean_up", json!({"what": "sign_in"})).await.unwrap();
        let log = docker.log();
        let removed = log.iter().find_map(|l| l.strip_prefix("volume rm --force ")).unwrap();
        removed.strip_suffix("-sign-in").unwrap().to_owned()
    };
    let current = images::CODE.tag();
    let (repository, tag) = current.split_once(':').unwrap();
    let docker = docker
        .with(
            "df-volumes",
            &json!([
                {"Name": format!("{owner}-code-0a1b2c3d"), "Size": "21.5GB"},
                {"Name": format!("{owner}-sign-in"), "Size": "12kB"},
                {"Name": "somebody-elses", "Size": "900GB"},
            ])
            .to_string(),
        )
        .with(
            "df-images",
            &json!([
                {"Repository": repository, "Tag": tag, "Size": "4GB"},
                {"Repository": repository, "Tag": "0000", "Size": "3GB"},
                {"Repository": "postgres", "Tag": "16", "Size": "1GB"},
            ])
            .to_string(),
        )
        .with(
            "images",
            &format!(
                "{}\n{}\n{}\n",
                json!({"Repository": repository, "Tag": tag, "Size": "4GB"}),
                json!({"Repository": repository, "Tag": "0000", "Size": "3GB"}),
                json!({"Repository": "postgres", "Tag": "16", "Size": "1GB"}),
            ),
        );
    let report = ask(&docker, "code_storage", json!({})).await.unwrap();
    assert_eq!(
        report,
        json!({
            "sessions": [{
                "id": "0a1b2c3d",
                "created_at": "2026-12-22T10:00:00Z",
                "bytes": 21_500_000_000_u64,
                "running": false,
            }],
            "sign_in_bytes": 12_000,
            "image_bytes": 4_000_000_000_u64,
            "old_image_bytes": 3_000_000_000_u64,
            "session_limit_bytes": 60_u64 << 30,
            "repository": "https://github.com/0xkr4t0s/Heimdall",
        })
    );
    ask(&docker, "code_clean_up", json!({"what": "old_images"})).await.unwrap();
    ask(&docker, "code_clean_up", json!({"what": "build_files", "session": "0a1b2c3d"})).await.unwrap();
    ask(&docker, "code_clean_up", json!({"what": "session", "session": "0a1b2c3d"})).await.unwrap();
    let log = docker.log();
    let removed: Vec<&String> = log.iter().filter(|l| l.starts_with("image rm")).collect();
    assert_eq!(removed, [&format!("image rm {repository}:0000")]);
    assert!(log.iter().any(|l| l.starts_with("create ") && l.ends_with(" rm -rf /work/target")));
    assert!(log.contains(&format!("volume rm --force {owner}-code-0a1b2c3d")));
}
