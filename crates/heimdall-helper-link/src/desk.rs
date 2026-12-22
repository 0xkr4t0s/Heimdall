//! What the API process holds about the coding session on the operator's computer (AI-016, ADR-0062,
//! card K2): the call to the helper, and the last of what its terminal showed.
//!
//! The session belongs to the process and not to a browser tab, so closing the tab leaves Claude Code
//! at work, and a tab that opens later sees what it did. What the terminal shows is kept in memory
//! only, and nothing of it, or of what is typed, is logged or written to the audit log.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use heimdall_core::timeutil::utcnow;
use heimdall_helper_protocol::coding::{
    Bytes, CodeEnd, CodeEnded, CodeEvent, CodeMessage, CodeSession, Size,
};
use heimdall_helper_protocol::{Failure, FailureCode};
use serde::Serialize;
use time::OffsetDateTime;
use tokio::sync::mpsc;

use crate::changes::Changes;
use crate::hub::{Call, Caller, Hub, Step};

/// How long a terminal's token can be used, as in the live view (ADR-0013).
pub const TOKEN_LIFETIME: Duration = Duration::from_secs(60);
/// Tokens that wait at once; the oldest goes first.
const TOKENS: usize = 16;
/// What a terminal that opens is shown of the past.
const KEPT: usize = 1 << 20;
/// Pieces of output that may wait for one browser. One that falls further behind is closed, and shows
/// the past again when it comes back.
const WAITING: usize = 512;

/// What a program writes when it starts and stops taking a paste as one piece of text.
const PASTE_ON: &[u8] = b"\x1b[?2004h";
const PASTE_OFF: &[u8] = b"\x1b[?2004l";

/// See the module's documentation. Cloning is cheap: every clone is the same desk.
#[derive(Clone)]
pub struct CodeDesk(Arc<Inner>);

struct Inner {
    hub: Hub,
    state: Mutex<State>,
    changes: Changes,
}

#[derive(Default)]
struct State {
    tokens: Vec<(String, Instant)>,
    running: Option<Running>,
    last_end: Option<End>,
    sessions_so_far: u64,
}

struct Running {
    /// Tells this session's run from a later one.
    number: u64,
    session: Option<String>,
    phase: Phase,
    progress: Option<String>,
    since: OffsetDateTime,
    size: Size,
    screen: Screen,
    watchers: Vec<mpsc::Sender<Vec<u8>>>,
    orders: mpsc::UnboundedSender<Order>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Until the terminal is there: images are built and the source is copied.
    Starting,
    Running,
    Stopping,
}

/// What the desk asks of the task that holds the call.
enum Order {
    Say(CodeMessage),
    /// Drops the call, which removes the container at once.
    GiveUp,
}

/// The session under way, for the panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Under {
    /// Not known yet while the source of a new session is being copied.
    pub id: Option<String>,
    pub phase: Phase,
    /// What happens while it starts.
    pub progress: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub since: OffsetDateTime,
}

/// How the last session of this process ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct End {
    pub id: Option<String>,
    pub reason: Reason,
    /// For `failed`, in words for the operator.
    pub message: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Exited,
    Stopped,
    DiskFull,
    TimeUp,
    Failed,
}

impl From<CodeEnd> for Reason {
    fn from(end: CodeEnd) -> Self {
        match end {
            CodeEnd::Exited => Self::Exited,
            CodeEnd::Stopped => Self::Stopped,
            CodeEnd::DiskFull => Self::DiskFull,
            CodeEnd::TimeUp => Self::TimeUp,
        }
    }
}

/// A browser's view of the terminal.
pub struct View {
    number: u64,
    /// What was shown so far, as far as it is kept.
    pub past: Vec<u8>,
    /// What comes next. It closes when the session ends, and when the browser falls too far behind.
    pub live: mpsc::Receiver<Vec<u8>>,
}

/// The last of what the terminal showed.
#[derive(Default)]
struct Screen {
    kept: Vec<u8>,
    takes_paste: bool,
}

impl Screen {
    fn show(&mut self, data: &[u8]) {
        // From just before the new part, since a sequence can be split between two.
        let from = self.kept.len().saturating_sub(PASTE_ON.len() - 1);
        self.kept.extend_from_slice(data);
        let last = |what: &[u8]| self.kept[from..].windows(what.len()).rposition(|w| w == what);
        match (last(PASTE_ON), last(PASTE_OFF)) {
            (Some(on), off) if off.is_none_or(|off| off < on) => self.takes_paste = true,
            (_, Some(_)) => self.takes_paste = false,
            _ => {}
        }
        // A quarter at a time, so that not every piece moves the whole of it.
        if self.kept.len() > KEPT + KEPT / 4 {
            let mut cut = self.kept.len() - KEPT;
            // From the start of a line, which is seldom in the middle of a sequence.
            cut += self.kept[cut..].iter().take(4096).position(|&b| b == b'\n').map_or(0, |i| i + 1);
            self.kept.drain(..cut);
        }
    }
}

/// `text` as the paste of a terminal: one piece, in which a line break doesn't send anything. What could
/// end the paste early or do something else than write is left out.
fn as_paste(text: &str) -> Vec<u8> {
    let plain: String = text
        .replace("\r\n", "\n")
        .chars()
        .map(|c| if c == '\r' { '\n' } else { c })
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect();
    // Terminals send a pasted line break as a carriage return.
    [b"\x1b[200~", plain.replace('\n', "\r").as_bytes(), b"\x1b[201~"].concat()
}

fn no_session() -> Failure {
    Failure::new(FailureCode::NotAllowed, "no coding session is running")
}

impl CodeDesk {
    pub fn new(hub: Hub) -> Self {
        Self(Arc::new(Inner { hub, state: Mutex::default(), changes: Changes::default() }))
    }

    pub fn hub(&self) -> &Hub {
        &self.0.hub
    }

    /// What is known about the changes sessions made.
    pub(crate) fn changes(&self) -> &Changes {
        &self.0.changes
    }

    fn state(&self) -> MutexGuard<'_, State> {
        // Nothing panics while it holds this, and the value stays whole if it did.
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `f` on the run `number`, while it is the one under way.
    fn with<T>(&self, number: u64, f: impl FnOnce(&mut Running) -> T) -> Option<T> {
        self.state().running.as_mut().filter(|r| r.number == number).map(f)
    }

    pub fn now(&self) -> (Option<Under>, Option<End>) {
        let state = self.state();
        let under = state.running.as_ref().map(|r| Under {
            id: r.session.clone(),
            phase: r.phase,
            progress: r.progress.clone(),
            since: r.since,
        });
        (under, state.last_end.clone())
    }

    /// Starts a session, a new one or the kept `session`. It runs until it ends, is stopped, or this
    /// process does.
    pub async fn start(&self, session: Option<String>, size: Size) -> Result<(), Failure> {
        let size = size.sane();
        let (orders, taken) = mpsc::unbounded_channel();
        let number = {
            let mut state = self.state();
            if state.running.is_some() {
                return Err(Failure::new(FailureCode::Busy, "a coding session is already running"));
            }
            state.sessions_so_far += 1;
            state.last_end = None;
            let number = state.sessions_so_far;
            state.running = Some(Running {
                number,
                session: session.clone(),
                phase: Phase::Starting,
                progress: None,
                since: utcnow(),
                size,
                screen: Screen::default(),
                watchers: Vec::new(),
                orders,
            });
            number
        };
        // The rest in a task of its own: a request that is given up doesn't take the session with it, or
        // leave one behind that nothing runs.
        let desk = self.clone();
        let (began, asked) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let asked = desk.hub().call(Caller::operator(), &CodeSession { session, size }).await;
            match asked {
                Ok(call) => {
                    let _ = began.send(Ok(()));
                    let ended = desk.follow(number, call, taken).await;
                    desk.ended(number, ended);
                }
                Err(failure) => {
                    desk.state().running = None;
                    let _ = began.send(Err(failure));
                }
            }
        });
        asked.await.unwrap_or_else(|_| Err(Failure::new(FailureCode::Internal, "the session didn't start")))
    }

    /// Passes everything between the call and the desk until the call is over. `None` when the operator
    /// gave it up.
    async fn follow(
        &self,
        number: u64,
        mut call: Call<CodeSession>,
        mut orders: mpsc::UnboundedReceiver<Order>,
    ) -> Option<Result<CodeEnded, Failure>> {
        loop {
            tokio::select! {
                step = call.next() => match step {
                    Ok(Step::Event(event)) => self.happened(number, event),
                    Ok(Step::Done(ended)) => return Some(Ok(ended)),
                    Err(failure) => return Some(Err(failure)),
                },
                order = orders.recv() => match order {
                    Some(Order::Say(message)) => call.say(&message),
                    Some(Order::GiveUp) | None => return None,
                },
            }
        }
    }

    fn happened(&self, number: u64, event: CodeEvent) {
        self.with(number, |running| match event {
            CodeEvent::Progress { text } => running.progress = Some(text),
            CodeEvent::Started { session } => {
                running.session = Some(session);
                if running.phase == Phase::Starting {
                    running.phase = Phase::Running;
                }
                running.progress = None;
            }
            CodeEvent::Output { data: Bytes(data) } => {
                running.screen.show(&data);
                running.watchers.retain(|watcher| watcher.try_send(data.clone()).is_ok());
            }
        });
    }

    fn ended(&self, number: u64, ended: Option<Result<CodeEnded, Failure>>) {
        let mut state = self.state();
        let Some(running) = state.running.take_if(|r| r.number == number) else { return };
        let (reason, message) = match ended {
            Some(Ok(ended)) => (ended.reason.into(), None),
            None => (Reason::Stopped, None),
            Some(Err(failure)) => {
                tracing::warn!(module = "helper", code = failure.code.as_str(), "code.session_failed");
                (Reason::Failed, Some(failure.message))
            }
        };
        state.last_end = Some(End { id: running.session, reason, message, at: utcnow() });
    }

    /// Stops the session: Claude Code is told first. Asked again, or before the terminal is there, the
    /// container is removed at once.
    pub fn stop(&self) -> Result<(), Failure> {
        let mut state = self.state();
        let running = state.running.as_mut().ok_or_else(no_session)?;
        let order =
            if running.phase == Phase::Running { Order::Say(CodeMessage::Stop) } else { Order::GiveUp };
        running.phase = Phase::Stopping;
        let _ = running.orders.send(order);
        Ok(())
    }

    /// Puts `text` where the operator types, without sending it: they read it there and press Enter.
    pub fn insert(&self, text: &str) -> Result<(), Failure> {
        let mut state = self.state();
        let running = state.running.as_mut().filter(|r| r.phase == Phase::Running).ok_or_else(no_session)?;
        if !running.screen.takes_paste {
            // Without it every line break would be Enter.
            return Err(Failure::new(
                FailureCode::NotAllowed,
                "Claude Code isn't ready for text; answer what it asks in the terminal first",
            ));
        }
        let _ = running.orders.send(Order::Say(CodeMessage::Keys { data: Bytes(as_paste(text)) }));
        Ok(())
    }

    // --- the terminal in a browser ------------------------------------------------------------------

    /// A token that opens the terminal once, soon.
    pub fn issue_token(&self) -> Result<String, Failure> {
        let mut state = self.state();
        if state.running.as_ref().is_none_or(|r| r.phase == Phase::Starting) {
            return Err(no_session());
        }
        let token = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
        state.tokens.retain(|(_, until)| Instant::now() < *until);
        if state.tokens.len() >= TOKENS {
            state.tokens.remove(0);
        }
        state.tokens.push((token.clone(), Instant::now() + TOKEN_LIFETIME));
        Ok(token)
    }

    /// Uses `token` up: true once, and only in its time.
    pub fn redeem_token(&self, token: &str) -> bool {
        let mut state = self.state();
        let Some(at) = state.tokens.iter().position(|(known, _)| known == token) else { return false };
        Instant::now() < state.tokens.remove(at).1
    }

    /// Joins the terminal of the session under way.
    pub fn view(&self) -> Option<View> {
        let mut state = self.state();
        let running = state.running.as_mut().filter(|r| r.phase != Phase::Starting)?;
        let (watcher, live) = mpsc::channel(WAITING);
        running.watchers.push(watcher);
        Some(View { number: running.number, past: running.screen.kept.clone(), live })
    }

    /// What was typed in `view`.
    pub fn typed(&self, view: &View, data: Vec<u8>) {
        self.with(view.number, |running| {
            if running.phase == Phase::Running {
                let _ = running.orders.send(Order::Say(CodeMessage::Keys { data: Bytes(data) }));
            }
        });
    }

    /// The size of `view`. With two browsers the last one to say decides.
    pub fn resized(&self, view: &View, size: Size) {
        self.with(view.number, |running| {
            let size = size.sane();
            if running.phase == Phase::Running && running.size != size {
                running.size = size;
                let _ = running.orders.send(Order::Say(CodeMessage::Size(size)));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn a_paste_cannot_end_itself_or_press_enter() {
        assert_eq!(as_paste("Fix it\r\nplease\n"), b"\x1b[200~Fix it\rplease\r\x1b[201~");
        // Escape, the eight-bit form of it, Ctrl-C and the rest are left out.
        assert_eq!(as_paste("a\x1b[201~\x03\u{9b}201~b\x7f\tc"), b"\x1b[200~a[201~201~b\tc\x1b[201~");
    }

    #[test]
    fn the_screen_knows_when_a_paste_stays_one_piece() {
        let mut screen = Screen::default();
        assert!(!screen.takes_paste);
        // Split between two pieces of output.
        screen.show(b"hello \x1b[?20");
        assert!(!screen.takes_paste);
        screen.show(b"04h>");
        assert!(screen.takes_paste);
        screen.show(b"more");
        assert!(screen.takes_paste);
        screen.show(b"\x1b[?2004h bye \x1b[?2004l");
        assert!(!screen.takes_paste);
        screen.show(b"\x1b[?2004l\x1b[?2004h");
        assert!(screen.takes_paste);
    }

    #[test]
    fn the_past_is_kept_up_to_a_size_and_from_the_start_of_a_line() {
        let mut screen = Screen::default();
        let line = [&[b'x'; 99][..], b"\n"].concat();
        for _ in 0..(3 * KEPT / 100) {
            screen.show(&line);
            assert!(screen.kept.len() <= KEPT + KEPT / 4);
        }
        assert!(screen.kept.len() > KEPT / 2);
        assert_eq!(&screen.kept[..100], &line[..]);
        // Without a line break it is cut all the same.
        screen.show(&vec![b'y'; 4 * KEPT]);
        assert_eq!(screen.kept.len(), KEPT);
    }
}
