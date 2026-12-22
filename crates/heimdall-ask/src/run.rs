//! Answering, in the `ai` worker: a conversation in which the model searches until it gives its answer.
//!
//! What is stored says what comes next: calls that wait are run, a step that has its result isn't run
//! again, and otherwise it is the model's turn. So a question goes on where it was after a worker died,
//! and one made by changing a step needs nothing of its own.

use std::sync::Arc;
use std::time::{Duration, Instant};

use heimdall_ai::conversation::{Conversation, Part, Tool, ToolCall, ToolResult};
use heimdall_ai::ledger::{self, Call};
use heimdall_ai::policy::Providers;
use heimdall_ai::prompts::{self, Prompts};
use heimdall_ai::provider::{LlmProvider, structured};
use heimdall_ai::reply::{Outcome, Turn, TurnOptions, Unfinished};
use heimdall_ai::turn::{Caller, TurnError, take_turn};
use heimdall_ai::{AiError, AiErrorClass};
use heimdall_core::Settings;
use heimdall_core::errors::ErrorClass;
use heimdall_core::timeutil::utcnow;
use heimdall_explore::run::begin;
use heimdall_jobs::llm::ProvidersFn;
use heimdall_store::Database;
use serde_json::json;
use tokio::sync::watch;

use crate::HOSTED;
use crate::answer::{self, Checked, Given};
use crate::reader::{self, Outside, Passages};
use crate::shape::{clean, fitted, labelled, unlabelled};
use crate::store::{self, Access, AskError, End, Held, Step, Work};
use crate::tools::{ANSWER, Found, TOOLS, ToolError, explained, tool};

/// The name its calls have in the ledger.
pub const ADAPTER: &str = "ask";
const PROMPT: &str = "ask_case";
/// Turns and searches a question gets, without those it was copied with.
pub const TURNS: usize = 16;
pub const STEPS: usize = 30;
const TIME: Duration = Duration::from_secs(600);
/// A turn that was cut off is taken once more with this.
const MORE_TOKENS: u32 = 128_000;
/// Times a question is started before it is given up.
const ATTEMPTS: i32 = 3;
const RETRIES: usize = 2;

const NO_TOOL: &str = "Nobody reads this text. Give your answer with the tool `answer`.";
const LAST: &str = "These were the last searches. Give your answer now, with what you have.";

/// How often the worker looks.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// For a question, when there is none.
    pub poll: Duration,
    /// Whether it was asked to stop.
    pub beat: Duration,
    /// Before a call that failed is made again, when its provider doesn't say.
    pub retry: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self { poll: Duration::from_secs(1), beat: Duration::from_secs(2), retry: Duration::from_secs(5) }
    }
}

/// Answers the questions that wait.
pub struct Desk {
    db: Database,
    settings: Arc<Settings>,
    providers: ProvidersFn,
    pace: Pace,
}

/// Why it goes no further.
enum Halt {
    Failed {
        class: String,
        error: String,
    },
    Stopped,
    /// Another worker has it, or it was deleted.
    Lost,
    /// The worker shuts down.
    ShutDown,
}

type Go<T> = Result<T, Halt>;

fn failed(class: impl Into<String>, error: impl Into<String>) -> Halt {
    Halt::Failed { class: class.into(), error: error.into() }
}

fn broken(error: impl std::fmt::Display) -> Halt {
    tracing::error!(module = "ask", %error, "ask.broken");
    failed("Internal", "something went wrong in Heimdall; the log says what")
}

impl From<sqlx::Error> for Halt {
    fn from(e: sqlx::Error) -> Self {
        broken(e)
    }
}

impl From<AskError> for Halt {
    fn from(e: AskError) -> Self {
        broken(e)
    }
}

impl From<AiError> for Halt {
    fn from(e: AiError) -> Self {
        failed(e.error_class(), e.message)
    }
}

/// Until the worker is told to stop.
async fn stopped(stop: &mut watch::Receiver<bool>) {
    while !*stop.borrow() {
        if stop.changed().await.is_err() {
            return std::future::pending().await;
        }
    }
}

impl Desk {
    pub fn new(db: Database, settings: Arc<Settings>, providers: ProvidersFn, pace: Pace) -> Self {
        Self { db, settings, providers, pace }
    }

    /// Answers questions until `stop`, two at a time.
    pub async fn serve(&self, stop: watch::Receiver<bool>) {
        tokio::join!(self.serve_one_by_one(stop.clone()), self.serve_one_by_one(stop));
    }

    async fn serve_one_by_one(&self, mut stop: watch::Receiver<bool>) {
        while !*stop.borrow() {
            match self.next(&stop).await {
                Ok(true) => continue,
                Ok(false) => {}
                Err(error) => tracing::warn!(module = "ask", %error, "ask.claim_failed"),
            }
            tokio::select! {
                () = stopped(&mut stop) => return,
                () = tokio::time::sleep(self.pace.poll) => {}
            }
        }
    }

    /// Answers the next question, if one waits.
    pub async fn next(&self, stop: &watch::Receiver<bool>) -> Result<bool, AskError> {
        let Some(held) = store::claim(&mut *self.db.acquire().await?).await? else { return Ok(false) };
        let end = match self.answer(&held, stop.clone()).await {
            // The answer is stored.
            Ok(()) | Err(Halt::Lost) => return Ok(true),
            Err(Halt::Failed { class, error }) => End::Failed { class, error },
            Err(Halt::Stopped) => End::Stopped,
            Err(Halt::ShutDown) => {
                store::put_back(&mut *self.db.acquire().await?, &held).await?;
                return Ok(true);
            }
        };
        store::end(&mut *self.db.acquire().await?, &held, &end).await?;
        Ok(true)
    }

    async fn answer(&self, held: &Held, stop: watch::Receiver<bool>) -> Go<()> {
        if held.attempts > ATTEMPTS {
            return Err(failed(
                "Crashed",
                format!("it was started {ATTEMPTS} times and never came to an end"),
            ));
        }
        let Some(work) = store::work(&mut *self.db.acquire().await?, &held.id).await? else {
            return Err(Halt::Lost);
        };
        let providers = (self.providers)().await.map_err(broken)?;
        let done = Asking { desk: self, held, stop, ends: Instant::now() + TIME }.go(work, &providers).await;
        providers.aclose().await;
        done
    }
}

struct Asking<'a> {
    desk: &'a Desk,
    held: &'a Held,
    stop: watch::Receiver<bool>,
    ends: Instant,
}

/// The conversation with what is known of it.
struct Talk {
    conversation: Conversation,
    /// Messages that are stored.
    stored: usize,
    steps: Vec<Step>,
    /// Of which came with it.
    copied: usize,
    question: String,
}

impl Asking<'_> {
    async fn go(&self, work: Work, providers: &Providers) -> Go<()> {
        let mut access = self.access(work.everywhere).await?;
        let provider = providers.for_policy(HOSTED)?;
        let provider = provider.as_ref();
        if !provider.converses() {
            let why = format!(
                "asking needs a model that can search with tools, and {} can't; use the Claude API",
                provider.model()
            );
            return Err(failed("NotConfigured", why));
        }
        if let Some(model) = work.model.as_deref().filter(|m| *m != provider.model()) {
            let why = format!(
                "it began with {model}, and {} can't go on with another model's thoughts; ask it anew",
                provider.model()
            );
            return Err(failed("ModelChanged", why));
        }
        let brought = work.conversation.as_ref().map_or(0, |c| turns(c, work.copied));
        let mut talk = match work.conversation {
            Some(conversation) => Talk {
                stored: conversation.messages().len(),
                conversation,
                copied: work
                    .steps
                    .iter()
                    .filter(|s| usize::try_from(s.message).is_ok_and(|m| m < work.copied))
                    .count(),
                steps: work.steps,
                question: work.text,
            },
            None => self.open(work.text, work.everywhere, &access, provider).await?,
        };
        let mut taken = turns(&talk.conversation, usize::MAX) - brought;
        let (mut corrected, mut nudged) = (false, false);
        loop {
            let calls = talk.conversation.pending_calls();
            if let [call] = calls.as_slice()
                && call.name == ANSWER
            {
                let checked = self.checked(&talk.steps, &access.open, call).await?;
                match checked {
                    Ok(Checked { answer, errors, empty }) if errors.is_empty() || (corrected && !empty) => {
                        let mut conn = self.desk.db.acquire().await?;
                        store::end(&mut conn, self.held, &End::Done(answer)).await?;
                        return Ok(());
                    }
                    Ok(Checked { errors, .. }) | Err(errors) => {
                        if corrected {
                            let why =
                                "the model's answer rests on nothing it was shown; its searches are kept";
                            return Err(failed("NoAnswer", why));
                        }
                        corrected = true;
                        let why = format!("The answer wasn't given. Put this right:\n{}", errors.join("\n"));
                        let results = [ToolResult::error(&call.id, why)];
                        talk.conversation.answer(&results, &[])?;
                    }
                }
            } else if !calls.is_empty() {
                let message = talk.conversation.messages().len() - 1;
                let mut results = Vec::new();
                for call in &calls {
                    results.push(self.result(&mut talk, &access.open, provider, call, message).await?);
                }
                let last = taken + 1 >= TURNS || talk.steps.len() - talk.copied >= STEPS;
                let note = if last { vec![Part::text(LAST)] } else { Vec::new() };
                talk.conversation.answer(&results, &note)?;
            } else if !talk.conversation.awaits_model() {
                self.nudge(&mut talk, &mut nudged)?;
            }
            self.keep(&mut talk).await?;
            if taken >= TURNS {
                let why = format!("the model gave no answer in {TURNS} turns; its searches are kept");
                return Err(failed("NoAnswer", why));
            }
            // Right before anything is sent: a policy can change while a search runs.
            access = self.access(work.everywhere).await?;
            let before = talk.conversation.messages().len();
            self.turn(&mut talk.conversation, provider, &mut access, work.everywhere).await?;
            taken += 1;
            if talk.conversation.messages().len() == before {
                // It said nothing, and would again.
                self.nudge(&mut talk, &mut nudged)?;
            }
            self.keep(&mut talk).await?;
        }
    }

    fn nudge(&self, talk: &mut Talk, nudged: &mut bool) -> Go<()> {
        if std::mem::replace(nudged, true) {
            return Err(failed("NoAnswer", "the model ended without an answer; its searches are kept"));
        }
        Ok(talk.conversation.say(&[Part::text(NO_TOOL)])?)
    }

    // ---------- opening ----------

    async fn open(
        &self,
        question: String,
        everywhere: bool,
        access: &Access,
        provider: &dyn LlmProvider,
    ) -> Go<Talk> {
        let mut tx = self.desk.db.begin().await?;
        let mut cases = if everywhere {
            // Named only when the model asks for them: a case whose title it has seen is one it has read.
            format!(
                "The question is about all of the operator's cases that you may use: {}. list_cases names them.",
                access.open.len()
            )
        } else {
            let named = sqlx::query!(
                r#"SELECT id, title FROM core."case" WHERE id = ANY($1) ORDER BY title, id"#,
                &access.open
            )
            .fetch_all(&mut *tx)
            .await?;
            let named: Vec<String> =
                named.iter().map(|c| json!({"id": c.id, "title": c.title}).to_string()).collect();
            format!("The question is about:\n{}", named.join("\n"))
        };
        if access.left_out > 0 {
            cases.push_str(&format!(
                "\n{} more can't be used for this question. The operator is told which; say nothing about them.",
                access.left_out
            ));
        }
        let values =
            [("today", utcnow().date().to_string()), ("cases", cases), ("question", question.clone())];
        let values = values.map(|(k, v)| (k.to_owned(), v)).into();
        let prompt = Prompts::shipped()
            .load(PROMPT, None)
            .and_then(|p| prompts::render(&p, &values))
            .map_err(broken)?;
        let mut tools: Vec<Tool> = TOOLS
            .iter()
            .map(|t| Tool {
                name: t.name().to_owned(),
                description: t.description().to_owned(),
                input_schema: t.schema(),
            })
            .collect();
        tools.push(Tool {
            name: ANSWER.to_owned(),
            description: answer::DESCRIPTION.to_owned(),
            input_schema: answer::schema(),
        });
        let conversation = Conversation::new(&prompt, &tools)?;
        if !store::hold(&mut tx, self.held).await? {
            return Err(Halt::Lost);
        }
        if !everywhere {
            store::show_cases(&mut tx, &self.held.id, &access.open).await?;
        }
        store::open(&mut tx, &self.held.id, provider.model(), &conversation).await?;
        tx.commit().await?;
        let stored = conversation.messages().len();
        Ok(Talk { conversation, stored, steps: Vec::new(), copied: 0, question })
    }

    // ---------- searches ----------

    /// The result of a call, from its step where there is one already.
    async fn result(
        &self,
        talk: &mut Talk,
        scope: &[String],
        provider: &dyn LlmProvider,
        call: &ToolCall,
        message: usize,
    ) -> Go<ToolResult> {
        let at = match talk.steps.iter().position(|s| s.call_id == call.id) {
            Some(at) => at,
            None => {
                if call.name == ANSWER {
                    let why = "not given: call answer alone, after you have seen the results";
                    return Ok(ToolResult::error(&call.id, why));
                }
                if tool(&call.name).is_none() {
                    return Ok(ToolResult::error(&call.id, "there is no such tool"));
                }
                if talk.steps.len() - talk.copied >= STEPS {
                    return Ok(ToolResult::error(&call.id, "not run: this question has no searches left"));
                }
                let step = Step {
                    seq: talk.steps.iter().map(|s| s.seq).max().unwrap_or(0) + 1,
                    tool: call.name.clone(),
                    input: clean(call.input.clone()),
                    by: "model".to_owned(),
                    result: None,
                    error: None,
                    ran_at: None,
                    message: i32::try_from(message).unwrap_or(i32::MAX),
                    call_id: call.id.clone(),
                };
                let mut tx = self.desk.db.begin().await?;
                if !store::hold(&mut tx, self.held).await? {
                    return Err(Halt::Lost);
                }
                store::insert_step(&mut tx, &self.held.id, &step).await?;
                tx.commit().await?;
                talk.steps.push(step);
                talk.steps.len() - 1
            }
        };
        if talk.steps[at].ran_at.is_none() {
            self.run(&mut talk.steps[at], scope, provider, &talk.question).await?;
        }
        let step = &talk.steps[at];
        let mut said = json!({"search": format!("S{}", step.seq)});
        if step.by == "operator" {
            // The call in the conversation is still the model's own: its past can't be changed.
            said["changed_by_the_operator"] = json!({"note": "the operator changed this search; this was run in its place", "input": step.input});
        }
        match (&step.result, &step.error) {
            (Some(result), _) => said["result"] = result.clone(),
            (None, error) => said["error"] = json!(error),
        }
        let is_error = step.result.is_none();
        let parts = vec![Part::text(labelled(said).to_string())];
        Ok(ToolResult { call_id: call.id.clone(), parts, is_error })
    }

    /// Runs a step and stores what came of it.
    async fn run(
        &self,
        step: &mut Step,
        scope: &[String],
        provider: &dyn LlmProvider,
        question: &str,
    ) -> Go<()> {
        let looked = self.alive(self.look(step, scope)).await?;
        let (found, mut file) = match looked {
            Ok(Found { result, of_all, outside: None }) => (Ok((result, of_all)), None),
            Ok(Found { result, of_all, outside: Some(file) }) => {
                let read = self.read(provider, question, &file).await?;
                (Ok((reader::quoted(result, &file, read.as_ref()), of_all)), Some(file))
            }
            Err(ToolError::Refused(why)) => (Err(why), None),
            Err(ToolError::Broken(why)) => return Err(broken(why)),
        };
        let mut cases = Vec::new();
        match found {
            Ok((result, of_all)) => {
                let result = fitted(result);
                cases = if of_all { scope.to_vec() } else { store::named_cases(scope, &result) };
                step.result = Some(result);
            }
            Err(why) => step.error = Some(why),
        }
        step.ran_at = Some(utcnow());
        let mut tx = self.desk.db.begin().await?;
        if let Some(read) = &file
            && !store::still_there(&mut tx, read).await?
        {
            (step.result, step.error) = (None, Some("that file was deleted".to_owned()));
            file = None;
            cases.clear();
        }
        if !store::hold(&mut tx, self.held).await? {
            return Err(Halt::Lost);
        }
        store::finish_step(&mut tx, &self.held.id, step, file.as_ref(), &cases).await?;
        tx.commit().await?;
        Ok(())
    }

    /// The search itself, in a transaction that can't write. The step keeps the input as it was run.
    async fn look(&self, step: &mut Step, scope: &[String]) -> Result<Found, ToolError> {
        let Some(tool) = tool(&step.tool) else { return Err(ToolError::refused("there is no such tool")) };
        step.input = tool.check(&step.input).map_err(|e| ToolError::Refused(explained(&e)))?;
        let mut tx = begin(&self.desk.db).await?;
        step.input = unlabelled(&mut tx, scope, step.input.clone()).await?;
        tool.read(&mut tx, scope, &step.input).await
    }

    /// Has a call without tools copy passages out of a file; none when that didn't work.
    async fn read(&self, provider: &dyn LlmProvider, question: &str, file: &Outside) -> Go<Option<Passages>> {
        let prompt = reader::request(question, file).map_err(broken)?;
        let ai = &self.desk.settings.ai;
        let call = Call {
            // What it reads is of one case, whatever the question is about.
            case_id: Some(file.case_id.clone()),
            job_id: None,
            run_id: None,
            question_id: Some(self.held.id.clone()),
            adapter: ADAPTER.to_owned(),
            provider: provider.name().as_str().to_owned(),
            model: provider.model().to_owned(),
            hosted: provider.hosted(),
        };
        // The file can have been closed while the search before it ran.
        let mut tx = self.desk.db.begin().await?;
        let open = sqlx::query_scalar!(
            r#"SELECT llm_policy = $2 AS "open!" FROM core."case" WHERE id = $1"#,
            file.case_id,
            HOSTED
        )
        .fetch_optional(&mut *tx)
        .await?;
        if open != Some(true) {
            return Err(policy_changed());
        }
        let row = match ledger::reserve(&mut tx, ai, &call, &prompt).await {
            Ok(row) => row,
            Err(ledger::LedgerError::SpendCapReached(why)) => return Err(failed("SpendCapReached", why)),
            Err(e) => return Err(broken(e)),
        };
        tx.commit().await?;
        let schema = reader::schema();
        let asked = structured::<Passages>(provider, &prompt, reader::SCHEMA_NAME, &schema, None);
        let answer = self.alive(asked).await?;
        let mut tx = self.desk.db.begin().await?;
        match &answer {
            Ok(out) => ledger::settle(&mut tx, ai, row, Some(&out.provenance.model), Some(&out.usage))
                .await
                .map_err(broken)?,
            Err(e) if e.usage.is_some() || paid(e) => {
                ledger::settle(&mut tx, ai, row, None, e.usage.as_ref()).await.map_err(broken)?;
            }
            Err(_) => ledger::release(&mut tx, row).await?,
        }
        tx.commit().await?;
        match answer {
            Ok(out) => Ok(Some(out.data)),
            // The question goes on without this file's text; the result says so.
            Err(e) => {
                tracing::warn!(module = "ask", class = e.error_class(), "ask.reader_failed");
                Ok(None)
            }
        }
    }

    /// What an `answer` call amounts to, or why it can't be read.
    async fn checked(
        &self,
        steps: &[Step],
        scope: &[String],
        call: &ToolCall,
    ) -> Go<Result<Checked, Vec<String>>> {
        let given: Given = match serde_json::from_value(clean(call.input.clone())) {
            Ok(given) => given,
            Err(e) => return Ok(Err(vec![e.to_string()])),
        };
        let mut conn = self.desk.db.acquire().await?;
        Ok(Ok(answer::check(&mut conn, scope, steps, given).await?))
    }

    // ---------- turns ----------

    /// The cases the question may use now. Ends it when what the model has seen may not be sent any more.
    async fn access(&self, everywhere: bool) -> Go<Access> {
        let mut tx = self.desk.db.begin().await?;
        match store::beat(&mut tx, self.held).await? {
            None => return Err(Halt::Lost),
            Some(true) => return Err(Halt::Stopped),
            Some(false) => {}
        }
        let access = store::access(&mut tx, self.held, everywhere).await?;
        tx.commit().await?;
        if access.closed {
            return Err(policy_changed());
        }
        if access.open.is_empty() {
            return Err(failed(
                "AiDisabled",
                "the AI policy of every case asked keeps it from hosted models",
            ));
        }
        Ok(access)
    }

    async fn turn(
        &self,
        conversation: &mut Conversation,
        provider: &dyn LlmProvider,
        access: &mut Access,
        everywhere: bool,
    ) -> Go<Turn> {
        let caller = Caller {
            // Its case's caps hold for a question about one case; across cases only those of the day.
            case_id: access.only.clone(),
            job_id: None,
            run_id: None,
            question_id: Some(self.held.id.clone()),
            adapter: ADAPTER.to_owned(),
        };
        let (mut max_tokens, mut tries) = (None, 0);
        loop {
            let options = TurnOptions { max_tokens, on_event: None };
            let ai = &self.desk.settings.ai;
            let asked = take_turn(&self.desk.db, ai, &caller, provider, conversation, options);
            match self.alive(asked).await? {
                Ok(turn) => match turn.outcome {
                    Outcome::Unfinished { why: Unfinished::CutOff, .. } if max_tokens.is_none() => {
                        max_tokens = Some(MORE_TOKENS);
                    }
                    Outcome::Unfinished { error, .. } => return Err(error.into()),
                    _ => return Ok(turn),
                },
                Err(TurnError::Ai(e)) if e.retryable() && tries < RETRIES => {
                    tries += 1;
                    let wait = e.retry_after.unwrap_or(self.desk.pace.retry).min(Duration::from_secs(60));
                    self.alive(tokio::time::sleep(wait)).await?;
                }
                Err(TurnError::Ai(e)) => return Err(e.into()),
                Err(TurnError::Ledger(e)) => return Err(broken(e)),
            }
            // It is sent once more, and minutes can have gone by.
            *access = self.access(everywhere).await?;
        }
    }

    // ---------- storing ----------

    /// Stores what was said since the last time.
    async fn keep(&self, talk: &mut Talk) -> Go<()> {
        let messages = talk.conversation.messages();
        if messages.len() == talk.stored {
            return Ok(());
        }
        let mut tx = self.desk.db.begin().await?;
        if !store::hold(&mut tx, self.held).await? {
            return Err(Halt::Lost);
        }
        store::insert_messages(&mut tx, &self.held.id, talk.stored, &messages[talk.stored..]).await?;
        tx.commit().await?;
        talk.stored = messages.len();
        Ok(())
    }

    /// Waits for `work`, shows meanwhile that this worker is alive, and drops it when the operator or the
    /// worker stops, or the time is up.
    async fn alive<T>(&self, work: impl Future<Output = T>) -> Go<T> {
        let mut stop = self.stop.clone();
        tokio::pin!(work);
        loop {
            let left = self.ends.saturating_duration_since(Instant::now());
            tokio::select! {
                out = &mut work => return Ok(out),
                () = stopped(&mut stop) => return Err(Halt::ShutDown),
                () = tokio::time::sleep(left) => {
                    let why = format!("it took longer than {} minutes; its searches are kept", TIME.as_secs() / 60);
                    return Err(failed("Timeout", why));
                }
                () = tokio::time::sleep(self.desk.pace.beat) => {
                    let beat = match self.desk.db.acquire().await {
                        Ok(mut conn) => store::beat(&mut conn, self.held).await,
                        Err(e) => Err(e),
                    };
                    match beat {
                        Ok(Some(false)) => {}
                        Ok(Some(true)) => return Err(Halt::Stopped),
                        Ok(None) => return Err(Halt::Lost),
                        Err(error) => tracing::warn!(module = "ask", %error, "ask.beat_failed"),
                    }
                }
            }
        }
    }
}

fn policy_changed() -> Halt {
    failed("AiDisabled", "the AI policy of a case it had read changed; nothing more was sent")
}

/// An answer that was thrown away was still paid for.
fn paid(e: &AiError) -> bool {
    matches!(e.class, AiErrorClass::Adapter(ErrorClass::ParseError) | AiErrorClass::ModelRefused)
}

/// The model's turns among the first `upto` messages.
fn turns(conversation: &Conversation, upto: usize) -> usize {
    conversation.messages().iter().take(upto).filter(|m| m.answered().is_some()).count()
}
