//! The subscriptions (AI-014, ADR-0060, card S2): one question to the provider's own program, unmodified
//! and signed in to by the operator, in a sealed container that lives for that question.
//!
//! Each provider has a volume with its sign-in, which its own container alone gets, and reaches the
//! provider's hosts and no others. The helper deletes that volume when asked, and never looks inside.
//! `images/ask/ask.mjs` is what runs in the container.

use heimdall_helper_protocol::action::Progress;
use heimdall_helper_protocol::ask::{
    Answer, AnswerEnd, Ask, Models, Provider, SignInCode, SignInEvent, SignedIn, SignedOut, Usage,
};
use heimdall_helper_protocol::{Failure, FailureCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard, mpsc};
use tokio_util::sync::CancellationToken;

use crate::actions::{Events, Messages, value};
use crate::images::{ASK_CLAUDE, ASK_COPILOT, ASK_GROK, Image};
use crate::sandbox::{Job, Said, Sandbox};
use crate::volumes::Volumes;

/// The longest line a container may answer with. No model writes that much.
const LINE: usize = 8 * 1024 * 1024;
const PICTURES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];

fn image(provider: Provider) -> &'static Image {
    match provider {
        Provider::Claude => &ASK_CLAUDE,
        Provider::Copilot => &ASK_COPILOT,
        Provider::Grok => &ASK_GROK,
    }
}

/// What the program needs to sign in and to ask its model.
fn hosts(provider: Provider) -> &'static [&'static str] {
    match provider {
        Provider::Claude => &["api.anthropic.com:443", "claude.ai:443", "platform.claude.com:443"],
        // Which of the last four it uses depends on the plan.
        Provider::Copilot => &[
            "github.com:443",
            "api.github.com:443",
            "api.githubcopilot.com:443",
            "api.individual.githubcopilot.com:443",
            "api.business.githubcopilot.com:443",
            "api.enterprise.githubcopilot.com:443",
        ],
        Provider::Grok => &["auth.x.ai:443", "accounts.x.ai:443", "cli-chat-proxy.grok.com:443"],
    }
}

#[derive(Debug)]
pub struct Plans {
    volumes: Volumes,
    /// Whoever asks reads a sign-in; signing in and out changes it.
    sign_ins: [RwLock<()>; Provider::ALL.len()],
}

/// A line of the container.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Part {
    Open { url: String, code: Option<String>, wants_code: bool },
    Done(Value),
    Failed { code: String, message: String, usage: Option<Usage> },
}

/// How the container's work ended.
enum End {
    Done(Value),
    Refused(Option<Usage>),
}

#[derive(Deserialize)]
struct Answered {
    text: String,
    model: Option<String>,
    usage: Option<Usage>,
    cut_off: bool,
}

fn failed(message: impl Into<String>) -> Failure {
    Failure::new(FailureCode::ContainerFailed, message)
}

fn read<T: DeserializeOwned>(done: Value) -> Result<T, Failure> {
    serde_json::from_value(done).map_err(|e| failed(format!("the container's answer can't be read: {e}")))
}

/// Whether `word` can be an argument of the program and nothing else than the name it should be.
fn is_name(word: &str) -> bool {
    let allowed = |c: char| c.is_ascii_alphanumeric() || "-._:/[]".contains(c);
    (1..=200).contains(&word.len()) && !word.starts_with('-') && word.chars().all(allowed)
}

fn check(ask: &Ask) -> Result<(), Failure> {
    let bad = |what: &str| Err(Failure::new(FailureCode::BadInput, format!("the helper can't take {what}")));
    if !is_name(&ask.model) {
        return bad("that model's name");
    }
    if ask.effort.as_deref().is_some_and(|effort| !is_name(effort)) {
        return bad("that effort");
    }
    if ask.pictures.iter().any(|p| !PICTURES.contains(&p.media_type.as_str())) {
        return bad("that kind of picture");
    }
    Ok(())
}

impl Plans {
    pub fn new(sandbox: &Sandbox) -> Self {
        Self {
            volumes: Volumes::new(sandbox.docker().clone(), sandbox.owner()),
            sign_ins: Default::default(),
        }
    }

    /// The sign-in, to use it.
    fn signed_in(&self, provider: Provider) -> Result<RwLockReadGuard<'_, ()>, Failure> {
        self.sign_ins[provider as usize]
            .try_read()
            .map_err(|_| Failure::new(FailureCode::Busy, "a sign-in to this provider is under way"))
    }

    /// The sign-in, to change it.
    fn to_change(&self, provider: Provider) -> Result<RwLockWriteGuard<'_, ()>, Failure> {
        self.sign_ins[provider as usize].try_write().map_err(|_| {
            Failure::new(FailureCode::Busy, "Heimdall is using this sign-in now; try again when it's done")
        })
    }

    pub async fn ask(
        &self,
        sandbox: &Sandbox,
        ask: Ask,
        cancel: &CancellationToken,
        events: &Events,
    ) -> Result<Answer, Failure> {
        check(&ask)?;
        let _sign_in = self.signed_in(ask.provider)?;
        let provider = ask.provider;
        let mut request = value(ask)?;
        request["do"] = json!("ask");
        match self.work(sandbox, provider, &request, None, cancel, events).await? {
            End::Done(done) => {
                let Answered { text, model, usage, cut_off } = read(done)?;
                let end = if cut_off { AnswerEnd::CutOff } else { AnswerEnd::Complete };
                Ok(Answer { text, model, usage, end })
            }
            End::Refused(usage) => {
                Ok(Answer { text: String::new(), model: None, usage, end: AnswerEnd::Refused })
            }
        }
    }

    pub async fn models(
        &self,
        sandbox: &Sandbox,
        provider: Provider,
        cancel: &CancellationToken,
        events: &Events,
    ) -> Result<Models, Failure> {
        let _sign_in = self.signed_in(provider)?;
        match self.work(sandbox, provider, &json!({"do": "models"}), None, cancel, events).await? {
            End::Done(done) => read(done),
            End::Refused(_) => Err(failed("the provider didn't list its models")),
        }
    }

    pub async fn sign_in(
        &self,
        sandbox: &Sandbox,
        provider: Provider,
        messages: Messages,
        cancel: &CancellationToken,
        events: &Events,
    ) -> Result<SignedIn, Failure> {
        let _sign_in = self.to_change(provider)?;
        let request = json!({"do": "sign_in"});
        self.work(sandbox, provider, &request, Some(messages), cancel, events).await?;
        Ok(SignedIn {})
    }

    pub async fn sign_out(&self, provider: Provider) -> Result<SignedOut, Failure> {
        let _sign_in = self.to_change(provider)?;
        self.volumes.remove(&self.volumes.of_plan(provider)).await?;
        Ok(SignedOut {})
    }

    /// Hands `request` to the provider's container, then each of `messages`, and waits for the end.
    async fn work(
        &self,
        sandbox: &Sandbox,
        provider: Provider,
        request: &Value,
        messages: Option<Messages>,
        cancel: &CancellationToken,
        events: &Events,
    ) -> Result<End, Failure> {
        let slot = sandbox.next_slot(cancel).await?;
        // The volume is made first, and a Docker that is missing or too old should say so itself.
        sandbox.docker().version().await?;
        let volume = self.volumes.of_plan(provider);
        self.volumes.make(&volume, &[]).await?;
        let job = Job {
            image: image(provider),
            command: &[],
            env: Vec::new(),
            hosts: hosts(provider),
            limits: sandbox.limits(),
            volumes: &[(&volume, "/sign-in")],
        };
        let (say, input) = mpsc::channel(4);
        let (said, heard) = mpsc::channel(16);
        let over = CancellationToken::new();
        let run = async {
            let ended = sandbox.run(&slot, &job, Some(input), cancel, &said).await;
            drop(said);
            over.cancel();
            ended
        };
        let (ended, (), end) =
            tokio::join!(run, pass_on(request, messages, say, &over), listen(heard, events));
        match end {
            Some(end) => end,
            None => Err(ended.err().unwrap_or_else(|| failed("the container ended without an answer"))),
        }
    }
}

/// Writes `request` and then the operator's codes, a line each, and closes the container's stdin.
async fn pass_on(
    request: &Value,
    messages: Option<Messages>,
    say: mpsc::Sender<Vec<u8>>,
    over: &CancellationToken,
) {
    let line = |value: &Value| format!("{value}\n").into_bytes();
    if say.send(line(request)).await.is_err() {
        return;
    }
    let Some(mut messages) = messages else { return };
    loop {
        let message = tokio::select! {
            () = over.cancelled() => return,
            message = messages.recv() => message,
        };
        let Some(message) = message else { break };
        // From a newer Heimdall; the sign-in is worth more than this message.
        let Ok(SignInCode { code }) = serde_json::from_value(message) else { continue };
        if say.send(line(&json!({ "code": code }))).await.is_err() {
            return;
        }
    }
    // Its stdin stays open: without it the program would give up on the operator.
    over.cancelled().await;
}

/// Follows the container to the end of its output.
async fn listen(mut heard: mpsc::Receiver<Said>, events: &Events) -> Option<Result<End, Failure>> {
    let mut end = None;
    let mut line = Vec::new();
    while let Some(said) = heard.recv().await {
        let bytes = match said {
            Said::Note(text) => {
                tell(events, Progress { text: text.to_owned() }).await;
                continue;
            }
            Said::Started | Said::Line(_) => continue,
            Said::Raw(bytes) => bytes,
        };
        for piece in bytes.split_inclusive(|b| *b == b'\n') {
            line.extend_from_slice(piece);
            if line.len() > LINE {
                end = Some(Err(failed("the container's answer is too long")));
                line.clear();
            }
            if !piece.ends_with(b"\n") {
                continue;
            }
            // Anything else is not for the helper.
            match serde_json::from_slice(&line) {
                Ok(Part::Open { url, code, wants_code }) if url.starts_with("https://") => {
                    tell(events, SignInEvent::Open { url, code, wants_code }).await;
                }
                Ok(Part::Done(done)) => end = end.or(Some(Ok(End::Done(done)))),
                Ok(Part::Failed { code, message, usage }) => {
                    end = end.or(Some(match code.as_str() {
                        "refused" => Ok(End::Refused(usage)),
                        "not_signed_in" => Err(Failure::new(FailureCode::NotSignedIn, message)),
                        "plan_limit" => Err(Failure::new(FailureCode::PlanLimit, message)),
                        _ => Err(failed(message)),
                    }));
                }
                _ => {}
            }
            line.clear();
        }
    }
    end
}

async fn tell(events: &Events, event: impl serde::Serialize) {
    if let Ok(event) = value(event) {
        let _ = events.send(event).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_never_an_option_or_a_path_out() {
        for name in ["opus", "claude-opus-5-6[1m]", "gpt-5.5", "xai/grok-4.6", "high"] {
            assert!(is_name(name), "{name}");
        }
        for name in ["", "--mcp-config", "-m", "a b", "a\nb", "a,b", "a=b", &"x".repeat(201)] {
            assert!(!is_name(name), "{name:?}");
        }
    }

    #[test]
    fn a_container_reaches_its_own_provider_only() {
        for (at, provider) in Provider::ALL.into_iter().enumerate() {
            assert_eq!(provider as usize, at);
            for other in Provider::ALL.into_iter().filter(|p| *p != provider) {
                assert!(hosts(provider).iter().all(|host| !hosts(other).contains(host)));
                assert_ne!(image(provider).tag(), image(other).tag());
            }
        }
    }

    #[tokio::test]
    async fn an_answer_is_put_together_from_pieces() {
        let ((said, heard), (events, mut told)) = (mpsc::channel(100), mpsc::channel(16));
        let text = "noise\n{\"open\":{\"url\":\"javascript:x\",\"code\":null,\"wants_code\":true}}\n\
                    {\"open\":{\"url\":\"https://x.ai/d\",\"code\":\"AB-12\",\"wants_code\":false}}\n\
                    {\"done\":{\"a\":1}}\n{\"done\":{\"a\":2}}\n";
        for piece in text.as_bytes().chunks(7) {
            said.send(Said::Raw(piece.to_vec())).await.unwrap();
        }
        drop(said);
        let Some(Ok(End::Done(done))) = listen(heard, &events).await else { panic!("no answer") };
        assert_eq!(done, json!({"a": 1}));
        let open = json!({"type": "open", "url": "https://x.ai/d", "code": "AB-12", "wants_code": false});
        assert_eq!(told.recv().await.unwrap(), open);
        assert!(told.try_recv().is_err());
    }

    #[tokio::test]
    async fn an_endless_line_is_not_kept() {
        let ((said, heard), (events, _told)) = (mpsc::channel(1), mpsc::channel(1));
        let send = async move {
            for _ in 0..=(LINE / 32_768) {
                said.send(Said::Raw(vec![b'x'; 32_768])).await.unwrap();
            }
            said.send(Said::Raw(b"\n{\"done\":{}}\n".to_vec())).await.unwrap();
        };
        let ((), end) = tokio::join!(send, listen(heard, &events));
        assert!(end.unwrap().err().unwrap().message.contains("too long"));
    }
}
