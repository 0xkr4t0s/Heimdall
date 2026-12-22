//! The coding container (AI-016, ADR-0062, card K2): Claude Code, unmodified, on a copy of Heimdall's
//! source, on a terminal that the panel in Heimdall shows.
//!
//! Two containers make a session. The first copies the source into the session's volume; it reaches only
//! the repository's host and doesn't get Claude's sign-in. The second runs Claude Code; it reaches
//! Claude and the package registries, and gets the session's volume and the one with the sign-in, which
//! the operator filled through Claude Code's own flow. The helper mounts that volume and deletes it when
//! asked, and never looks inside.

use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use heimdall_helper_protocol::action::Limits;
use heimdall_helper_protocol::coding::{
    Bytes, CleanedUp, CodeCleanUp, CodeEnd, CodeEnded, CodeEvent, CodeMessage, CodeSession, KeptSession,
    Size, StorageReport,
};
use heimdall_helper_protocol::{Failure, FailureCode};
use tokio::sync::{SemaphorePermit, mpsc};
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;

use crate::actions::{Events, Messages, value};
use crate::images::CODE;
use crate::sandbox::{Job, Said, Sandbox};
use crate::settings::CodeSettings;
use crate::volumes::{Volume, Volumes};

/// What Claude Code needs (its "Network access requirements") to run and to sign in, and where Heimdall's
/// builds get their packages: crates.io, npm, and Node.js for the browser driver of heimdall-browser.
const HOSTS: [&str; 7] = [
    "api.anthropic.com:443",
    "claude.ai:443",
    "platform.claude.com:443",
    "index.crates.io:443",
    "static.crates.io:443",
    "registry.npmjs.org:443",
    "nodejs.org:443",
];
/// For copying the source and for deleting what a build made.
const CHORE_TIME: u32 = 20 * 60;
/// Between looks at how much a session has on disk.
const MEASURE_EVERY: Duration = Duration::from_secs(60);
/// For Claude Code to write down what it was doing after it was told to stop.
const LAST_WORDS: Duration = Duration::from_secs(10);
/// Typed input that waits for the container.
const WAITING: usize = 64;
/// As Heimdall shows sizes, so that a limit of 60 reads as 60.
const GB: u64 = 1 << 30;

#[derive(Debug)]
pub struct Coding {
    settings: CodeSettings,
    limits: Limits,
    volumes: Volumes,
    running: Mutex<Option<String>>,
    measure_every: Duration,
}

/// Forgets which session runs when that has ended, however it did.
struct Running<'a>(&'a Mutex<Option<String>>);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// A message for `images/code/terminal.py`.
fn framed(kind: u8, content: &[u8]) -> Vec<u8> {
    let length = u32::try_from(content.len()).unwrap_or(u32::MAX);
    [&[kind], &length.to_be_bytes()[..], content].concat()
}

fn written(size: Size) -> String {
    let Size { cols, rows } = size.sane();
    format!("{cols}x{rows}")
}

async fn tell(events: &Events, event: CodeEvent) {
    if let Ok(event) = value(event) {
        let _ = events.send(event).await;
    }
}

async fn progress(events: &Events, text: &str) {
    tell(events, CodeEvent::Progress { text: text.to_owned() }).await;
}

impl Coding {
    pub fn new(settings: &CodeSettings, sandbox: &Sandbox) -> Self {
        Self {
            limits: settings.into(),
            settings: settings.clone(),
            volumes: Volumes::new(sandbox.docker().clone(), sandbox.owner()),
            running: Mutex::new(None),
            measure_every: MEASURE_EVERY,
        }
    }

    /// Runs a session until Claude Code is closed, the operator stops it, or a limit does.
    pub async fn run(
        &self,
        sandbox: &Sandbox,
        asked: CodeSession,
        messages: Messages,
        cancel: &CancellationToken,
        events: &Events,
    ) -> Result<CodeEnded, Failure> {
        let slot = sandbox.code_slot()?;
        // The volumes are asked for first, and a Docker that is missing or too old should say so itself.
        sandbox.docker().version().await?;
        let (session, volume) = match &asked.session {
            Some(id) => (id.clone(), self.volumes.session(id).await?),
            None => self.copy_source(sandbox, &slot, cancel, events).await?,
        };
        let sign_in = self.volumes.sign_in();
        self.volumes.make(&sign_in, &[]).await?;
        *self.running.lock().unwrap_or_else(PoisonError::into_inner) = Some(session.clone());
        let _running = Running(&self.running);

        let size = written(asked.size);
        let job = Job {
            image: &CODE,
            command: &["/opt/heimdall/session.sh", &session, &size],
            env: Vec::new(),
            hosts: &HOSTS,
            limits: &self.limits,
            volumes: &[(&volume, "/work"), (&sign_in, "/claude")],
        };
        let stop = cancel.child_token();
        let why = OnceLock::new();
        let (say, input) = mpsc::channel(WAITING);
        let (said, heard) = mpsc::channel(16);
        let run = async {
            let ended = sandbox.run(&slot, &job, Some(input), &stop, &said).await;
            drop(said);
            stop.cancel();
            ended
        };
        let (ended, (), (), ()) = tokio::join!(
            run,
            show(heard, &session, events),
            pass_on(messages, say, &why, &stop),
            self.watch_disk(&volume, &why, &stop),
        );
        let reason = match (ended, why.get()) {
            (Ok(()), why) => why.copied().unwrap_or(CodeEnd::Exited),
            (Err(failure), Some(why)) if failure.code == FailureCode::Cancelled && !cancel.is_cancelled() => {
                *why
            }
            (Err(failure), _) if failure.code == FailureCode::TimedOut => CodeEnd::TimeUp,
            (Err(failure), _) => return Err(failure),
        };
        Ok(CodeEnded { session, reason })
    }

    /// A new session with a fresh copy of the source. When that fails nothing of it is kept.
    async fn copy_source(
        &self,
        sandbox: &Sandbox,
        slot: &SemaphorePermit<'_>,
        cancel: &CancellationToken,
        events: &Events,
    ) -> Result<(String, Volume), Failure> {
        let host = self
            .settings
            .repository_host()
            .map_err(|e| Failure::new(FailureCode::NotAllowed, e.to_string()))?;
        let (session, volume) = self.volumes.add_session().await?;
        let CodeSettings { repository, branch, .. } = &self.settings;
        let command = ["/opt/heimdall/clone.sh", &session, repository, branch];
        let copied = self
            .chore(sandbox, slot, &command, &[&host], &volume, "Copying the source", cancel, events)
            .await;
        match copied {
            Ok(()) => Ok((session, volume)),
            Err(failure) => {
                if let Err(e) = self.volumes.remove(&volume).await {
                    eprintln!("the volume of a session that never began couldn't be removed: {e}");
                }
                Err(failure)
            }
        }
    }

    /// Runs one of the image's own scripts on a session's volume, without the sign-in.
    #[allow(clippy::too_many_arguments)]
    async fn chore(
        &self,
        sandbox: &Sandbox,
        slot: &SemaphorePermit<'_>,
        command: &[&str],
        hosts: &[&str],
        volume: &Volume,
        what: &str,
        cancel: &CancellationToken,
        events: &Events,
    ) -> Result<(), Failure> {
        let limits = Limits { timeout_s: CHORE_TIME, ..self.limits.clone() };
        let volumes = [(volume, "/work")];
        let job = Job { image: &CODE, command, env: Vec::new(), hosts, limits: &limits, volumes: &volumes };
        let (said, mut heard) = mpsc::channel(16);
        let run = async {
            let ended = sandbox.run(slot, &job, None, cancel, &said).await;
            drop(said);
            ended
        };
        let listen = async {
            while let Some(said) = heard.recv().await {
                match said {
                    Said::Note(text) => progress(events, text).await,
                    Said::Started => progress(events, what).await,
                    Said::Line(_) | Said::Raw(_) => {}
                }
            }
        };
        tokio::join!(run, listen).0
    }

    /// Stops the session when it has more on disk than it may. Docker can't limit a volume, so a build
    /// can go over between two looks.
    async fn watch_disk(&self, volume: &Volume, why: &OnceLock<CodeEnd>, stop: &CancellationToken) {
        let limit = self.session_limit();
        loop {
            tokio::select! {
                () = stop.cancelled() => return,
                () = sleep(self.measure_every) => {}
            }
            let sizes = tokio::select! {
                () = stop.cancelled() => return,
                sizes = self.volumes.sizes() => sizes,
            };
            // Without an answer there is nothing to go by; the next look may have one.
            if sizes.is_ok_and(|sizes| sizes.of(volume).is_some_and(|bytes| bytes > limit)) {
                let _ = why.set(CodeEnd::DiskFull);
                stop.cancel();
                return;
            }
        }
    }

    fn session_limit(&self) -> u64 {
        u64::from(self.settings.disk_gb) * GB
    }

    /// What is on disk.
    pub async fn storage(&self) -> Result<StorageReport, Failure> {
        let (sessions, sizes) = (self.volumes.sessions().await?, self.volumes.sizes().await?);
        let running = self.running.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let mut kept = Vec::new();
        for session in sessions {
            let volume = self.volumes.of_session(&session.session);
            kept.push(KeptSession {
                bytes: sizes.of(&volume).unwrap_or_default(),
                running: running.as_deref() == Some(&session.session),
                id: session.session,
                created_at: session.created_at,
            });
        }
        Ok(StorageReport {
            sessions: kept,
            sign_in_bytes: sizes.of(&self.volumes.sign_in()),
            image_bytes: sizes.images,
            old_image_bytes: sizes.old_images,
            session_limit_bytes: self.session_limit(),
            repository: self.settings.repository.clone(),
        })
    }

    pub async fn clean_up(
        &self,
        sandbox: &Sandbox,
        what: CodeCleanUp,
        cancel: &CancellationToken,
    ) -> Result<CleanedUp, Failure> {
        if what == CodeCleanUp::OldImages {
            self.volumes.remove_old_images().await?;
            return Ok(CleanedUp {});
        }
        let slot = sandbox.code_slot()?;
        match what {
            CodeCleanUp::BuildFiles { session } => {
                let volume = self.volumes.session(&session).await?;
                let (events, _) = mpsc::channel(1);
                let command = ["rm", "-rf", "/work/target"];
                self.chore(sandbox, &slot, &command, &[], &volume, "Deleting", cancel, &events).await?;
            }
            CodeCleanUp::Session { session } => {
                let volume = self.volumes.session(&session).await?;
                self.volumes.remove(&volume).await?;
            }
            CodeCleanUp::SignIn => self.volumes.remove(&self.volumes.sign_in()).await?,
            CodeCleanUp::OldImages => {}
        }
        Ok(CleanedUp {})
    }
}

/// Passes what the container shows on to Heimdall.
async fn show(mut heard: mpsc::Receiver<Said>, session: &str, events: &Events) {
    while let Some(said) = heard.recv().await {
        match said {
            Said::Note(text) => progress(events, text).await,
            Said::Started => tell(events, CodeEvent::Started { session: session.to_owned() }).await,
            Said::Raw(data) => tell(events, CodeEvent::Output { data: Bytes(data) }).await,
            Said::Line(_) => {}
        }
    }
}

/// Passes what the operator does on to the terminal, until the session ends. Told to stop, it closes the
/// terminal first, and the container soon after if that wasn't enough.
async fn pass_on(
    mut messages: Messages,
    say: mpsc::Sender<Vec<u8>>,
    why: &OnceLock<CodeEnd>,
    stop: &CancellationToken,
) {
    loop {
        let message = tokio::select! {
            () = stop.cancelled() => return,
            message = messages.recv() => message,
        };
        let Some(message) = message else {
            // Nobody is left to type. The session goes on until it is cancelled.
            stop.cancelled().await;
            return;
        };
        let bytes = match serde_json::from_value(message) {
            Ok(CodeMessage::Keys { data }) => framed(b'k', &data.0),
            Ok(CodeMessage::Size(size)) => framed(b's', written(size).as_bytes()),
            Ok(CodeMessage::Stop) => break,
            // From a newer Heimdall; the session is worth more than this message.
            Err(_) => continue,
        };
        tokio::select! {
            () = stop.cancelled() => return,
            sent = say.send(bytes) => if sent.is_err() { return },
        }
    }
    let _ = why.set(CodeEnd::Stopped);
    drop(say);
    tokio::select! {
        () = stop.cancelled() => {}
        () = sleep(LAST_WORDS) => stop.cancel(),
    }
}
