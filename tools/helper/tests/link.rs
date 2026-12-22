//! NFR-013: the helper's end of the connection, against a stand-in for Heimdall made of
//! `heimdall-helper-protocol`, so a test can also be a program that only poses as Heimdall. The real
//! other end has its own tests in `crates/heimdall-helper-link`.
#![allow(clippy::unwrap_used)]

mod common;

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use common::FakeDocker;
use futures::{SinkExt, StreamExt};
use heimdall_helper::actions::Actions;
use heimdall_helper::link::{self, Ended, Link, LinkError};
use heimdall_helper::settings::Settings;
use heimdall_helper::state::{Pairing, State};
use heimdall_helper_protocol::{
    FailureCode, FromHelper, Handshake, Keys, Opening, PairingCode, PublicKey, Purpose, Reader, ToHelper,
    Writer, refusal,
};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, Command};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::{WebSocketStream, accept_async};
use tokio_util::sync::CancellationToken;

const PATIENCE: Duration = Duration::from_secs(20);

/// The address of a Heimdall that isn't there yet, as the helper is told it.
struct Heimdall {
    listener: TcpListener,
    keys: Keys,
}

impl Heimdall {
    async fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        Self { listener, keys: Keys::generate().unwrap() }
    }

    fn settings(&self) -> Settings {
        let url = format!("http://{}", self.listener.local_addr().unwrap());
        Settings { url, docker: Some("/nowhere/docker".into()), ..Default::default() }
    }

    fn url(&self) -> String {
        self.settings().link_url().unwrap()
    }

    /// A helper that is paired with this Heimdall.
    fn pairing(&self) -> Pairing {
        Pairing { helper_id: "01HELPER".into(), api_key: self.keys.public(), keys: Keys::generate().unwrap() }
    }

    async fn accept(&self) -> (WebSocketStream<TcpStream>, String) {
        let (stream, _) = timeout(PATIENCE, self.listener.accept()).await.unwrap().unwrap();
        let mut socket = accept_async(stream).await.unwrap();
        let opening = socket.next().await.unwrap().unwrap().into_text().unwrap().to_string();
        (socket, opening)
    }

    /// A connection of the helper with `key`, up to and with its hello.
    async fn connected(&self, key: PublicKey) -> Line {
        let (socket, opening) = self.accept().await;
        let purpose = Opening::read(&opening).unwrap().purpose;
        assert_eq!(purpose, Purpose::Connect { helper_id: "01HELPER".into() });
        let handshake = Handshake::connect_as_api(&opening, &self.keys, key).unwrap();
        let mut line = shake(socket, handshake).await.unwrap();
        let Some(FromHelper::Hello(info)) = line.hear().await else { panic!("no hello") };
        assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
        line
    }

    async fn refuse(&self, reason: &'static str) {
        let (mut socket, _) = self.accept().await;
        let frame = CloseFrame { code: 4403.into(), reason: reason.into() };
        socket.send(Message::Close(Some(frame))).await.unwrap();
        while let Some(Ok(_)) = socket.next().await {}
    }
}

struct Line {
    socket: WebSocketStream<TcpStream>,
    writer: Writer,
    reader: Reader,
    helper: PublicKey,
}

async fn shake(mut socket: WebSocketStream<TcpStream>, mut handshake: Handshake) -> Option<Line> {
    while !handshake.is_finished() {
        handshake.read(&socket.next().await?.ok()?.into_data()).ok()?;
        if !handshake.is_finished() {
            socket.send(Message::Binary(handshake.write().ok()?.into())).await.ok()?;
        }
    }
    let (writer, reader, helper) = handshake.finish().ok()?;
    Some(Line { socket, writer, reader, helper })
}

impl Line {
    async fn say(&mut self, message: &ToHelper) {
        let sealed = self.writer.seal(message).unwrap();
        self.socket.send(Message::Binary(sealed.into())).await.unwrap();
    }

    async fn ask(&mut self, id: u64, action: &str, input: Value) {
        self.say(&ToHelper::Request { id, action: action.into(), input }).await;
    }

    async fn hear(&mut self) -> Option<FromHelper> {
        loop {
            match timeout(PATIENCE, self.socket.next()).await.unwrap()? {
                Ok(Message::Binary(sealed)) => return Some(self.reader.open(&sealed).unwrap()),
                Ok(Message::Ping(_) | Message::Pong(_)) => {}
                _ => return None,
            }
        }
    }

    async fn failure(&mut self, of: u64) -> FailureCode {
        loop {
            match self.hear().await.unwrap() {
                FromHelper::Failed { id, failure } if id == of => return failure.code,
                FromHelper::Event { .. } => {}
                other => panic!("{other:?}"),
            }
        }
    }
}

fn info(settings: &Settings) -> heimdall_helper_protocol::HelperInfo {
    Actions::new(settings, Path::new("/tmp"), "unit").info()
}

#[tokio::test]
async fn pairing_gives_each_side_the_others_key() {
    let heimdall = Heimdall::new().await;
    let code = PairingCode::random();
    let api = async {
        let (socket, opening) = heimdall.accept().await;
        assert_eq!(Opening::read(&opening).unwrap().purpose, Purpose::Pair);
        assert!(!opening.contains(&code.show()));
        let handshake = Handshake::pair_as_api(&opening, &heimdall.keys, &code).unwrap();
        let mut line = shake(socket, handshake).await.unwrap();
        let Some(FromHelper::Pair(said)) = line.hear().await else { panic!("no pairing") };
        assert_eq!(said, info(&heimdall.settings()));
        line.say(&ToHelper::Paired { helper_id: "01HELPER".into() }).await;
        line.helper
    };
    let (url, said) = (heimdall.url(), info(&heimdall.settings()));
    let (pairing, helper) = tokio::join!(link::pair(&url, &code, said), api);
    let pairing = pairing.unwrap();
    assert_eq!(pairing.helper_id, "01HELPER");
    assert_eq!((pairing.api_key, pairing.keys.public()), (heimdall.keys.public(), helper));
}

#[tokio::test]
async fn a_program_that_doesnt_know_the_code_gets_no_pairing() {
    // It answers with a code of its own: the helper's first message already doesn't open.
    let heimdall = Heimdall::new().await;
    let (url, said) = (heimdall.url(), info(&heimdall.settings()));
    let posing = async {
        let (mut socket, opening) = heimdall.accept().await;
        let mut handshake = Handshake::pair_as_api(&opening, &heimdall.keys, &PairingCode::random()).unwrap();
        let first = socket.next().await.unwrap().unwrap().into_data();
        assert!(handshake.read(&first).is_err());
        // Any answer it makes up is as good as this one.
        socket.send(Message::Binary(vec![7; 96].into())).await.unwrap();
        socket.next().await.is_none_or(|m| !matches!(m, Ok(Message::Binary(_))))
    };
    let code = PairingCode::random();
    let (paired, silent) = tokio::join!(link::pair(&url, &code, said), posing);
    assert!(matches!(paired, Err(LinkError::Refused(_))));
    assert!(silent, "the helper went on with it");
}

#[tokio::test]
async fn a_used_or_expired_code_is_said() {
    let heimdall = Heimdall::new().await;
    let (url, said) = (heimdall.url(), info(&heimdall.settings()));
    let code = PairingCode::random();
    let (paired, ()) = tokio::join!(link::pair(&url, &code, said), heimdall.refuse(refusal::CODE));
    let Err(LinkError::Refused(text)) = paired else { panic!("it paired") };
    assert!(text.contains("expired or been used"), "{text}");
}

#[tokio::test]
async fn a_program_posing_as_heimdall_learns_nothing_and_is_not_obeyed() {
    let heimdall = Heimdall::new().await;
    // It has the helper's public key, and a key of its own instead of Heimdall's.
    let pairing = Pairing { api_key: Keys::generate().unwrap().public(), ..heimdall.pairing() };
    let posing = async {
        let (mut socket, opening) = heimdall.accept().await;
        let mut handshake =
            Handshake::connect_as_api(&opening, &heimdall.keys, pairing.keys.public()).unwrap();
        let first = socket.next().await.unwrap().unwrap().into_data();
        assert!(handshake.read(&first).is_err());
        socket.send(Message::Binary(vec![7; 48].into())).await.unwrap();
        socket.next().await.is_none_or(|m| !matches!(m, Ok(Message::Binary(_))))
    };
    let (url, said) = (heimdall.url(), info(&heimdall.settings()));
    let (link, silent) = tokio::join!(Link::connect(&url, &pairing, said), posing);
    assert_eq!(link.err(), Some(LinkError::Impostor));
    assert!(silent, "the helper went on with it");
}

#[tokio::test]
async fn heimdalls_recorded_answer_is_worth_nothing() {
    let heimdall = Heimdall::new().await;
    let pairing = heimdall.pairing();
    let (url, said) = (heimdall.url(), info(&heimdall.settings()));
    // Once with the real one, whose answer is recorded.
    let record = async {
        let (mut socket, opening) = heimdall.accept().await;
        let mut handshake =
            Handshake::connect_as_api(&opening, &heimdall.keys, pairing.keys.public()).unwrap();
        handshake.read(&socket.next().await.unwrap().unwrap().into_data()).unwrap();
        let answer = handshake.write().unwrap();
        socket.send(Message::Binary(answer.clone().into())).await.unwrap();
        answer
    };
    let (link, answer) = tokio::join!(Link::connect(&url, &pairing, said.clone()), record);
    link.unwrap();
    let replay = async {
        let (mut socket, _) = heimdall.accept().await;
        socket.next().await.unwrap().unwrap();
        socket.send(Message::Binary(answer.into())).await.unwrap();
        while let Some(Ok(_)) = socket.next().await {}
    };
    let connect = async { Link::connect(&url, &pairing, said).await.err() };
    assert_eq!(tokio::join!(connect, replay).0, Some(LinkError::Impostor));
}

#[tokio::test]
async fn requests_are_answered_and_anything_unknown_is_refused() {
    let heimdall = Heimdall::new().await;
    let docker = FakeDocker::new().sealed();
    let pairing = heimdall.pairing();
    let actions = docker.actions(&docker.settings());
    let (url, stop) = (heimdall.url(), CancellationToken::new());
    let helper = async {
        let link = Link::connect(&url, &pairing, actions.info()).await.unwrap();
        link.serve(&actions, &stop).await
    };
    let api = async {
        let mut line = heimdall.connected(pairing.keys.public()).await;
        line.ask(1, "status", json!({})).await;
        let Some(FromHelper::Done { id: 1, output }) = line.hear().await else { panic!("no status") };
        assert_eq!(output["docker_version"], "28.0.1");
        line.ask(2, "run_command", json!({"command": ["id"]})).await;
        assert_eq!(line.failure(2).await, FailureCode::UnknownAction);
        line.ask(3, "status", json!({"more": 1})).await;
        assert_eq!(line.failure(3).await, FailureCode::BadInput);
        line.ask(4, "test_container", json!({})).await;
        let Some(FromHelper::Event { id: 4, event }) = line.hear().await else { panic!("no event") };
        assert_eq!(event, json!({"text": "The container is running"}));
        let Some(FromHelper::Done { id: 4, output }) = line.hear().await else { panic!("no report") };
        assert_eq!(output["sealed"], true);
        line.say(&ToHelper::Forget).await;
        assert_eq!(line.hear().await, None);
    };
    assert_eq!(tokio::join!(helper, api).0, Ended::Forgotten);
}

#[tokio::test]
async fn a_cancel_a_stop_and_a_lost_connection_all_remove_the_container() {
    for how in ["cancel", "stop", "lost"] {
        let heimdall = Heimdall::new().await;
        let docker = FakeDocker::new().with("hang", "");
        let pairing = heimdall.pairing();
        let actions = docker.actions(&docker.settings());
        let (url, stop) = (heimdall.url(), CancellationToken::new());
        let helper = async {
            let link = Link::connect(&url, &pairing, actions.info()).await.unwrap();
            link.serve(&actions, &stop).await
        };
        let api = async {
            let mut line = heimdall.connected(pairing.keys.public()).await;
            line.ask(9, "test_container", json!({})).await;
            docker.asked("start --attach").await;
            match how {
                "cancel" => {
                    line.say(&ToHelper::Cancel { id: 9 }).await;
                    assert_eq!(line.failure(9).await, FailureCode::Cancelled);
                    // The connection goes on.
                    line.ask(10, "status", json!({})).await;
                    assert!(matches!(line.hear().await, Some(FromHelper::Done { id: 10, .. })));
                }
                "stop" => {
                    stop.cancel();
                    // Heimdall still hears how it ended.
                    assert_eq!(line.failure(9).await, FailureCode::Cancelled);
                    assert_eq!(line.hear().await, None);
                }
                _ => {}
            }
        };
        let ended = tokio::join!(helper, api).0;
        assert_eq!(ended, if how == "stop" { Ended::Stopped } else { Ended::Lost }, "{how}");
        let made = docker.made();
        assert!(made.len() >= 3 && made.iter().all(|(_, removed)| *removed), "{how}: {made:#?}");
    }
}

/// The program itself, with a folder of its own.
struct Program {
    folder: tempfile::TempDir,
    state: State,
}

impl Program {
    fn new(settings: &Settings) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let state = State::at(folder.path().join("helper")).unwrap();
        let config = format!("url = \"{}\"\ndocker = \"/nowhere/docker\"\n", settings.url);
        std::fs::write(state.folder().join("config.toml"), config).unwrap();
        Self { folder, state }
    }

    fn start(&self, command: &str) -> Child {
        Command::new(env!("CARGO_BIN_EXE_heimdall-helper"))
            .arg(command)
            .env("HEIMDALL_HELPER_DIR", self.folder.path().join("helper"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap()
    }

    /// How it ended, and all it printed.
    async fn end(child: Child) -> (bool, String) {
        let output = timeout(PATIENCE, child.wait_with_output()).await.unwrap().unwrap();
        let text = [output.stdout, output.stderr].concat();
        (output.status.success(), String::from_utf8(text).unwrap())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_connection_that_breaks_while_answers_are_sent_is_only_lost() {
    let heimdall = Heimdall::new().await;
    let pairing = heimdall.pairing();
    let settings = heimdall.settings();
    let actions = std::sync::Arc::new(Actions::new(&settings, Path::new("/tmp"), "unit"));
    // Whether the sending or the receiving half notices first is a matter of luck.
    for _ in 0..200 {
        let api = async {
            let mut line = heimdall.connected(pairing.keys.public()).await;
            for id in 0..200 {
                line.ask(id, "no such action", json!({})).await;
            }
            // Dropped with answers unread, which resets the connection.
        };
        let helper = async {
            let link = Link::connect(&heimdall.url(), &pairing, info(&settings)).await.unwrap();
            link.serve(&actions, &CancellationToken::new()).await
        };
        let (ended, ()) = tokio::join!(helper, api);
        assert_eq!(ended, Ended::Lost);
    }
}

#[tokio::test]
async fn the_program_pairs_connects_again_and_is_disconnected_from_settings() {
    let heimdall = Heimdall::new().await;
    let program = Program::new(&heimdall.settings());
    let (ok, text) = Program::end(program.start("run")).await;
    assert!(!ok && text.contains("isn't paired yet"), "{text}");

    let code = PairingCode::random();
    let mut pair = program.start("pair");
    pair.stdin
        .take()
        .unwrap()
        .write_all(format!("{}\n", code.show().to_lowercase()).as_bytes())
        .await
        .unwrap();
    let (socket, opening) = heimdall.accept().await;
    let handshake = Handshake::pair_as_api(&opening, &heimdall.keys, &code).unwrap();
    let mut line = shake(socket, handshake).await.unwrap();
    assert!(matches!(line.hear().await, Some(FromHelper::Pair(_))));
    line.say(&ToHelper::Paired { helper_id: "01HELPER".into() }).await;
    let helper = line.helper;
    let (ok, text) = Program::end(pair).await;
    assert!(ok, "{text}");
    assert!(!text.contains(&code.show()));

    let run = program.start("run");
    // A lost connection, and one that is refused by what may not be Heimdall: it tries again.
    drop(heimdall.connected(helper).await);
    heimdall.refuse(refusal::UNKNOWN).await;
    let mut line = heimdall.connected(helper).await;
    assert!(program.state.pairing().unwrap().is_some());
    // A second one doesn't start next to it.
    let (ok, text) = Program::end(program.start("run")).await;
    assert!(!ok && text.contains("already running"), "{text}");
    line.say(&ToHelper::Forget).await;
    let (ok, text) = Program::end(run).await;
    assert!(ok && text.contains("Disconnected"), "{text}");
    assert!(program.state.pairing().unwrap().is_none());
}

#[tokio::test]
async fn disconnecting_in_the_program_tells_heimdall_and_works_without_it() {
    let heimdall = Heimdall::new().await;
    let program = Program::new(&heimdall.settings());
    let pairing = heimdall.pairing();
    program.state.save(&pairing).unwrap();
    let disconnect = program.start("disconnect");
    let mut line = heimdall.connected(pairing.keys.public()).await;
    assert_eq!(line.hear().await, Some(FromHelper::Leave));
    drop(line);
    let (ok, text) = Program::end(disconnect).await;
    assert!(ok && text.contains("Heimdall has forgotten"), "{text}");
    assert!(program.state.pairing().unwrap().is_none());

    program.state.save(&pairing).unwrap();
    drop(heimdall);
    let (ok, text) = Program::end(program.start("disconnect")).await;
    assert!(ok && text.contains("Press Disconnect"), "{text}");
    assert!(program.state.pairing().unwrap().is_none());
}

#[tokio::test]
async fn the_program_stops_when_it_is_told_to() {
    let heimdall = Heimdall::new().await;
    let program = Program::new(&heimdall.settings());
    let pairing = heimdall.pairing();
    program.state.save(&pairing).unwrap();
    let run = program.start("run");
    let mut line = heimdall.connected(pairing.keys.public()).await;
    let pid = rustix::process::Pid::from_raw(run.id().unwrap().cast_signed()).unwrap();
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    assert_eq!(line.hear().await, None);
    let (ok, text) = Program::end(run).await;
    assert!(ok, "{text}");
    // It is still paired: the next start connects again.
    assert!(program.state.pairing().unwrap().is_some());
}
