//! AI-016: `images/code/terminal.py`, which gives a program in the coding container a terminal and joins
//! it to the helper's pipes. Run here with the computer's own Python.
#![allow(clippy::unwrap_used)]

use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::time::timeout;

struct Terminal {
    child: Child,
    shown: String,
}

fn framed(kind: u8, content: &[u8]) -> Vec<u8> {
    [&[kind], &u32::try_from(content.len()).unwrap().to_be_bytes()[..], content].concat()
}

impl Terminal {
    fn start(program: &str) -> Self {
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/images/code/terminal.py");
        let child = Command::new("python3")
            .args(["-I", script, "100x40", "sh", "-c", program])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        Self { child, shown: String::new() }
    }

    async fn send(&mut self, bytes: &[u8]) {
        self.child.stdin.as_mut().unwrap().write_all(bytes).await.unwrap();
    }

    async fn until(&mut self, text: &str) {
        let read = async {
            let mut piece = [0; 4096];
            while !self.shown.contains(text) {
                let n = self.child.stdout.as_mut().unwrap().read(&mut piece).await.unwrap();
                assert_ne!(n, 0, "it ended without {text:?}: {:?}", self.shown);
                self.shown.push_str(&String::from_utf8_lossy(&piece[..n]));
            }
        };
        timeout(Duration::from_secs(20), read).await.unwrap();
    }

    async fn code(&mut self) -> i32 {
        // Held here, because waiting closes it, and the program would be told so.
        let _open = self.child.stdin.take();
        timeout(Duration::from_secs(20), self.child.wait()).await.unwrap().unwrap().code().unwrap()
    }
}

#[tokio::test]
async fn a_program_gets_a_terminal_with_keys_and_a_size() {
    let mut t =
        Terminal::start("test -t 0 && test -t 1 && stty size; read x; echo \"<$x>\"; stty size; read y");
    t.until("40 100").await;
    // In pieces, as a pipe may deliver them, and two messages in one.
    let mut bytes = framed(b's', b"120x50");
    bytes.extend(framed(b'k', "h\u{e9}llo\r".as_bytes()));
    t.send(&bytes[..3]).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    t.send(&bytes[3..]).await;
    t.until("<h\u{e9}llo>").await;
    t.until("50 120").await;
    t.send(&framed(b'k', b"\r")).await;
    assert_eq!(t.code().await, 0);
}

#[tokio::test]
async fn how_the_program_ended_doesnt_matter_unless_it_was_killed() {
    assert_eq!(Terminal::start("exit 3").code().await, 0);
    assert_eq!(Terminal::start("kill -9 $$").code().await, 137);
}

#[tokio::test]
async fn a_program_is_told_when_its_terminal_closes() {
    let mut t = Terminal::start("trap 'echo saved; exit' HUP; echo ready; while :; do sleep 0.1; done");
    t.until("ready").await;
    drop(t.child.stdin.take());
    t.until("saved").await;
    assert_eq!(t.code().await, 0);
}

#[tokio::test]
async fn what_it_started_doesnt_keep_it_open() {
    // A Mac takes the terminal away from all of them when the program exits, so it waits until the other
    // has written.
    let mut t = Terminal::start("trap '' HUP; (while :; do echo still here; sleep 0.2; done) & sleep 1");
    t.until("still here").await;
    let ended = t.child.wait();
    assert!(timeout(Duration::from_secs(10), ended).await.is_ok());
}

#[tokio::test]
async fn a_long_paste_arrives_whole() {
    let mut t = Terminal::start("stty raw -echo; echo ready; head -c 300000 | wc -c");
    t.until("ready").await;
    for _ in 0..10 {
        t.send(&framed(b'k', &[b'x'; 30_000])).await;
    }
    t.until("300000").await;
}
