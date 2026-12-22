//! AI-016 and AI-014: whole sessions, and the subscriptions' programs, with the real Docker, the real
//! images and the programs themselves, as far as they go without anyone signing in. CI runs it on Linux; it needs the network and some 5 GB of disk.
//!
//!     cargo test --test docker -- --ignored
#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::time::Duration;

use heimdall_helper::actions::Actions;
use heimdall_helper::images;
use heimdall_helper::settings::Settings;
use heimdall_helper_protocol::change::ChangeReport;
use heimdall_helper_protocol::coding::{CodeEvent, StorageReport};
use heimdall_helper_protocol::{Failure, FailureCode, coding::Bytes};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

/// For building the image, which downloads the toolchains.
const PATIENCE: Duration = Duration::from_secs(25 * 60);

struct Session {
    say: mpsc::Sender<Value>,
    events: mpsc::Receiver<Value>,
    ended: JoinHandle<Result<Value, Failure>>,
    shown: String,
}

impl Session {
    fn start(actions: &Arc<Actions>, session: Option<&str>) -> Self {
        let ((say, messages), (events, heard)) = (mpsc::channel(16), mpsc::channel(16));
        let actions = Arc::clone(actions);
        let given = json!({"session": session, "size": {"cols": 120, "rows": 40}});
        let ended = tokio::spawn(async move {
            actions.run("code_session", given, messages, &CancellationToken::new(), &events).await
        });
        Self { say, events: heard, ended, shown: String::new() }
    }

    async fn started(&mut self) -> String {
        loop {
            let event = timeout(PATIENCE, self.events.recv()).await.unwrap();
            let Some(event) = event else { panic!("it ended: {:?}", (&mut self.ended).await) };
            match serde_json::from_value(event).unwrap() {
                CodeEvent::Started { session } => return session,
                CodeEvent::Progress { text } => println!("{text}"),
                CodeEvent::Output { .. } => panic!("output before the start"),
            }
        }
    }

    /// Reads the terminal until it has shown `text`, spaces and colours aside.
    async fn until(&mut self, text: &str) {
        let read = async {
            while !plain(&self.shown).contains(text) {
                let Some(event) = self.events.recv().await else {
                    panic!("it ended: {}", plain(&self.shown))
                };
                if let CodeEvent::Output { data: Bytes(data) } = serde_json::from_value(event).unwrap() {
                    self.shown.push_str(&String::from_utf8_lossy(&data));
                }
            }
        };
        if timeout(Duration::from_secs(60), read).await.is_err() {
            panic!("no {text:?} in {}", plain(&self.shown));
        }
    }

    async fn stop(mut self) -> Value {
        self.say.send(json!({"type": "stop"})).await.unwrap();
        tokio::spawn(async move { while self.events.recv().await.is_some() {} });
        timeout(Duration::from_secs(60), self.ended).await.unwrap().unwrap().unwrap()
    }
}

/// What was shown, without escape sequences and spaces: Claude Code moves the cursor between words.
fn plain(shown: &str) -> String {
    let mut out = String::new();
    let mut chars = shown.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            if !c.is_whitespace() && !c.is_control() {
                out.push(c);
            }
            continue;
        }
        match chars.next() {
            Some('[') => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
            Some(']') => while chars.next().is_some_and(|c| c != '\x07' && c != '\x1b') {},
            _ => {}
        }
    }
    out
}

async fn ask(actions: &Actions, action: &str, given: Value) -> Value {
    // Nobody listens to its progress. A listener that never reads would hold it up for ever.
    let (events, (_say, messages)) = (mpsc::channel(1).0, mpsc::channel(1));
    let cancel = CancellationToken::new();
    timeout(PATIENCE, actions.run(action, given, messages, &cancel, &events)).await.unwrap().unwrap()
}

async fn storage(actions: &Actions) -> StorageReport {
    serde_json::from_value(ask(actions, "code_storage", json!({})).await).unwrap()
}

fn docker(args: &[&str]) -> String {
    let output = std::process::Command::new("docker").args(args).output().unwrap();
    assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[tokio::test]
#[ignore = "docker"]
async fn claude_code_starts_on_a_copy_of_the_source_and_leaves_nothing_behind() {
    println!("{}", images::CODE.tag());
    let folder = tempfile::tempdir().unwrap();
    let actions = Arc::new(Actions::new(&Settings::default(), folder.path(), "run"));
    let mut session = Session::start(&actions, None);
    let id = session.started().await;
    session.until("WelcometoClaudeCode").await;
    session.until("Choosethetextstyle").await;
    assert!(!plain(&session.shown).contains("didn'tstart"), "{}", plain(&session.shown));
    // It takes a paste as one piece of text, which the API waits for (`CodeDesk::insert`).
    assert!(session.shown.contains("\x1b[?2004h"));
    session.say.send(json!({"type": "keys", "data": "DQ=="})).await.unwrap();
    session.until("Selectloginmethod").await;
    assert_eq!(session.stop().await, json!({"session": id, "reason": "stopped"}));

    let kept = storage(&actions).await;
    assert_eq!(kept.sessions.len(), 1);
    assert!(kept.sessions[0].bytes > 10_000_000, "{kept:?}");
    assert!(kept.sign_in_bytes.is_some() && !kept.sessions[0].running);

    // Again in the same copy.
    let mut session = Session::start(&actions, Some(&id));
    assert_eq!(session.started().await, id);
    session.until("ClaudeCode").await;
    session.stop().await;

    // A change in it comes out as the helper's own copy of the source sees it (card K3).
    let label = format!("label=io.heimdall.helper.session={id}");
    let volume = docker(&["volume", "ls", "--quiet", "--filter", &label]);
    let change = format!("cd /work/{id} && echo more >>README.md && git commit --quiet --all --message More");
    let (mount, image) = (format!("{volume}:/work"), images::CODE.tag());
    docker(&["run", "--rm", "--network=none", "--volume", &mount, &image, "sh", "-c", &change]);
    let report: ChangeReport =
        serde_json::from_value(ask(&actions, "code_review", json!({"session": id})).await).unwrap();
    assert_eq!((report.files.len(), report.files[0].path.as_str()), (1, "README.md"));
    assert!(report.files[0].diff.as_ref().unwrap().ends_with("+more\n"), "{report:?}");
    assert_eq!((report.messages, report.problems), (vec!["More".to_owned()], vec![]));
    let checks = ask(&actions, "code_check", json!({"session": id})).await;
    assert_eq!(checks, json!({"head": report.head, "uncommitted": false, "steps": []}));

    for what in [
        json!({"what": "build_files", "session": id}),
        json!({"what": "session", "session": id}),
        json!({"what": "sign_in"}),
    ] {
        ask(&actions, "code_clean_up", what).await;
    }
    let kept = storage(&actions).await;
    assert_eq!((kept.sessions, kept.sign_in_bytes), (vec![], None));
}

/// AI-014: the subscriptions' programs start in their containers and say that nobody has signed in.
#[tokio::test]
#[ignore = "docker"]
async fn the_programs_of_the_subscriptions_start_and_ask_for_a_sign_in() {
    let folder = tempfile::tempdir().unwrap();
    let actions = Actions::new(&Settings::default(), folder.path(), "docker-ask");
    for provider in ["claude", "copilot", "grok"] {
        let question = json!({
            "provider": provider, "model": "any", "system": "Be brief.", "prompt": "Hello",
            "pictures": [], "effort": null,
        });
        let ((events, mut heard), (_say, messages)) = (mpsc::channel(16), mpsc::channel(1));
        tokio::spawn(async move { while heard.recv().await.is_some() {} });
        let cancel = CancellationToken::new();
        let work = actions.run("ask", question, messages, &cancel, &events);
        let failure = timeout(PATIENCE, work).await.unwrap().unwrap_err();
        assert_eq!(failure.code, FailureCode::NotSignedIn, "{provider}: {failure}");
        ask(&actions, "ask_sign_out", json!({"provider": provider})).await;
    }
}
