//! One run of a session.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::pin;
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use heimdall_adapter_sdk::{AdapterError, ErrorClass, SessionAnswer, SessionEnd, cancelled, picture_label};
use heimdall_ai::conversation::{Conversation, Part, Role, Tool, ToolCall, ToolResult};
use heimdall_ai::prompts;
use heimdall_ai::reply::{Outcome, Turn, TurnOptions, Unfinished};
use heimdall_ai::turn::{Caller, TurnError, take_turn};
use heimdall_ai::{AiError, AiErrorClass, LlmProvider};
use heimdall_geoint::service::{self, GeointError};
use heimdall_geoint_types::{MAX_CALLS_PER_ROUND, Phase, Plan, ToolRequest, ToolResult as GeointResult};
use heimdall_imaging::ImageLimits;
use heimdall_jobs::agent::{RoundEnd, SessionRun};
use heimdall_jobs::events;
use heimdall_jobs::llm::AskError;
use serde_json::{Map, Value, json};
use tokio::time::MissedTickBehavior;

use crate::guard;
use crate::rules::{self, cut};
use crate::runtime::{AgentRuntime, end_round, is_final, parse_agent};
use crate::session::looking::{self, Seen, View};
use crate::session::reader::{self, Contents, Outside, Reading};
use crate::session::store::{Begun, Found, Known, Out, Round, Session, Writing};
use crate::session::{budget, case, store, words};

mod case_tools;

/// The longest a turn may take.
const TURN: Duration = Duration::from_secs(600);
/// A run with less time left than this leaves the next turn to the next run.
const ROOM: Duration = Duration::from_secs(300);
/// What a run keeps back to store a turn before the runner stops it.
const MARGIN: Duration = Duration::from_secs(5);
/// How many results are read at once.
const READERS: usize = 4;
/// How often a run shows that it is alive.
const BEAT: Duration = Duration::from_secs(20);
/// What a turn that was cut off gets on the second try: the most any Claude model writes.
const MORE_TOKENS: u32 = 128_000;
/// The API takes 600 pictures in a request, and 100 for the models with a small context, which are those
/// that take small pictures.
const PICTURES: u32 = 500;
const FEW_PICTURES: u32 = 90;
/// Of the API's 128 MB a request, for the whole conversation.
const BYTES: usize = 90_000_000;
/// The trail keeps this much of what the model said in a turn.
const REASONING_CHARS: usize = 4000;
const REASON_CHARS: usize = 1000;

/// What ends a run before its last line.
enum Stop {
    End(SessionEnd),
    Fail(AdapterError),
}

impl From<AdapterError> for Stop {
    fn from(e: AdapterError) -> Self {
        Self::Fail(e)
    }
}

type Step<T> = Result<T, Stop>;

/// Carries on the investigation's session until it has to wait or is done (`ctx.session`).
pub async fn run(runtime: &AgentRuntime, run: SessionRun<'_>) -> Result<SessionEnd, AdapterError> {
    let round = Round {
        investigation_id: run.investigation_id.to_owned(),
        case_id: run.ctx.case_id().to_owned(),
        job_id: run.ctx.job_id().to_owned(),
        run_id: run.ctx.run_id().to_owned(),
    };
    let runner = async {
        let mut conn = runtime.db.acquire().await?;
        let inv = service::get_investigation(&mut conn, &round.investigation_id).await?;
        Ok::<_, GeointError>(inv.goal.is_some())
    };
    let case = runner.await.map_err(|e| run.failure.internal("GeointError", e))?;
    match (Runner { runtime, run, round, case }).go().await {
        Ok(end) | Err(Stop::End(end)) => Ok(end),
        Err(Stop::Fail(e)) => Err(e),
    }
}

/// A result to answer with, the texts it is about when this run looked them up itself, and its calls.
type ToRead = (Box<GeointResult>, Option<Contents>, Vec<ToolCall>);

struct Runner<'a> {
    runtime: &'a AgentRuntime,
    run: SessionRun<'a>,
    round: Round,
    /// It is a case investigation (AI-009).
    case: bool,
}

impl Runner<'_> {
    async fn go(&self) -> Step<SessionEnd> {
        let provider = self.run.llm.get().await?;
        if !provider.converses() {
            let why = format!("the case's model ({}) can't hold a conversation with tools", provider.model());
            return Err(AdapterError::not_configured(why).into());
        }
        // The run of a worker that died after the last turn: there is nothing left to do.
        if let Some(done) = self.writing(None, &[]).await?.st.done.clone() {
            return Ok(SessionEnd::Done(done));
        }
        let limits = provider.image_limits();
        let mut session = self.open(provider.as_ref()).await?;
        drop(provider);
        let (mut turns, mut more, mut silent) = (0, None, false);
        loop {
            if !session.conversation.pending_calls().is_empty() {
                if !self.answer(&mut session, limits).await? {
                    return Ok(SessionEnd::Asleep);
                }
            } else if let Some(conclusion) = conclusion(&session) {
                match self.alive(&session.id, self.run.agent.finished(&conclusion)).await?? {
                    None => return self.accept(&mut session, conclusion).await,
                    Some(more) => self.say(&mut session, vec![Part::text(more)]).await?,
                }
            } else {
                self.news(&mut session).await?;
            }
            self.may_go_on(&session, turns).await?;
            // Reads the case's policy again, after the wait for a call.
            let provider = self.alive(&session.id, self.run.llm.next_call()).await??;
            if provider.model() != session.model {
                return Ok(SessionEnd::Yielded);
            }
            let stored = session.conversation.messages().len();
            let turn = self.turn(&mut session, provider.as_ref(), more, turns).await?;
            turns += 1;
            match &turn.outcome {
                Outcome::Unfinished { why: Unfinished::CutOff, .. } if more.is_none() => {
                    more = Some(MORE_TOKENS);
                    continue;
                }
                Outcome::Unfinished { why: Unfinished::ContextFull, error } => {
                    self.end(&session.id, "context_full").await?;
                    // A new conversation that is as full would come to the same end.
                    if session.conversation.messages().iter().any(|m| m.role() == Role::Assistant) {
                        return Ok(SessionEnd::Yielded);
                    }
                    return Err(self.ai(error.clone()));
                }
                Outcome::Unfinished { error, .. } => return Err(self.ai(error.clone())),
                Outcome::Calls(_) | Outcome::Done | Outcome::Paused => {}
            }
            more = None;
            self.keep_turn(&session, stored, &turn).await?;
            if session.conversation.messages().len() == stored {
                // It said nothing, and the same request would come to the same end.
                if silent {
                    return self.accept(&mut session, "The model ended without a conclusion.".into()).await;
                }
                silent = true;
                self.say(&mut session, vec![Part::text(words::SAY_SOMETHING)]).await?;
            } else {
                silent = false;
            }
        }
    }

    // ---------- opening ----------

    async fn open(&self, provider: &dyn LlmProvider) -> Step<Session> {
        let found = {
            let mut conn = self.runtime.db.acquire().await.map_err(|e| self.db(e))?;
            store::load(&mut conn, &self.round.investigation_id).await.map_err(|e| self.geoint(e))?
        };
        match found {
            Found::Open(session) if session.model == provider.model() => return Ok(*session),
            // Another model can't read this one's reasoning, and would answer for what it didn't do.
            Found::Open(session) => self.end(&session.id, "model_changed").await?,
            Found::Broken(id) => self.end(&id, "unreadable").await?,
            Found::None => {}
        }
        let (heard_seq, spend) = {
            let mut conn = self.runtime.db.acquire().await.map_err(|e| self.db(e))?;
            let id = &self.round.investigation_id;
            let seq = store::last_step(&mut conn, id).await.map_err(|e| self.geoint(e))?;
            let spend = budget::spend(&mut conn, &self.runtime.settings, id, provider.model()).await;
            (seq, spend.map_err(|e| self.geoint(e))?)
        };
        if let Some((_, why)) = spend.unpriced.as_ref().and_then(|_| spend.exhausted()) {
            return Err(
                AdapterError::not_configured(format!("a session has a budget in dollars: {why}")).into()
            );
        }
        let opening = self.run.agent.opening().await?;
        let mut tools = Vec::new();
        for tool in opening.tools {
            let own = is_looking(&tool.name) || (self.case && case::ALL.contains(&tool.name.as_str()));
            if own || rules::is_offered(&tool.name, self.case) {
                let why = format!("{} is a tool of the runtime's; name the adapter's another way", tool.name);
                return Err(AdapterError::invalid_input(why).into());
            }
            tools.push(tool);
        }
        tools.extend(looking::tools());
        if self.case {
            tools.extend(case::tools());
        }
        let offered = self
            .runtime
            .tools(&self.round.investigation_id, Some(&self.round.case_id))
            .await
            .map_err(|e| self.geoint(e))?;
        for offer in offered.tools.iter().filter(|t| !opening.without.contains(&t.tool)) {
            let leaves =
                self.runtime.registry.get(&offer.tool).is_none_or(|r| guard::leaves(r.adapter.meta()));
            match words::job_tool(offer, leaves, self.case) {
                Some(tool) => tools.push(tool),
                None => tracing::warn!(tool = %offer.tool, "session.tool_without_usable_schema"),
            }
        }
        let tools: Vec<Tool> = tools
            .into_iter()
            .map(|t| Tool { name: t.name, description: t.description, input_schema: t.input_schema })
            .collect();
        let version = opening.version.map(|v| u64::try_from(v).unwrap_or(0));
        let rendered = self
            .run
            .llm
            .prompts()
            .load(&opening.prompt, version)
            .and_then(|p| prompts::render(&p, &opening.values))
            .map_err(|e| AdapterError::invalid_input(e.to_string()))?;
        let mut images = Vec::new();
        for sha256 in &opening.pictures {
            let shown = self.show(sha256, None, None, provider.image_limits()).await?;
            images.push(shown.map_err(AdapterError::invalid_input)?.image);
        }
        let conversation =
            Conversation::new(&rendered.with_images(images), &tools).map_err(|e| self.ai(e))?;
        let mut w = self.writing(None, &opening.pictures).await?;
        let session = w.open(provider.model(), conversation, heard_seq).await.map_err(|e| self.geoint(e))?;
        w.add_pictures(&session.id, &opening.pictures).await.map_err(|e| self.geoint(e))?;
        self.commit(w).await?;
        Ok(session)
    }

    // ---------- what the model hears ----------

    /// Answers the calls the model waits for. False: some are jobs that have yet to run, and the round
    /// now asks for them.
    async fn answer(&self, session: &mut Session, limits: ImageLimits) -> Step<bool> {
        let calls = session.conversation.pending_calls();
        let ids: Vec<String> = calls.iter().map(|c| c.id.clone()).collect();
        let mut known = {
            let mut conn = self.runtime.db.acquire().await.map_err(|e| self.db(e))?;
            store::known(&mut conn, &self.round.investigation_id, &session.id, &ids)
                .await
                .map_err(|e| self.geoint(e))?
        };
        let mut jobs = Vec::new();
        let mut plan = None;
        for call in &calls {
            // Looking is done over when the results go out: a view is only its label until then.
            if known.contains_key(&call.id) || is_looking(&call.name) {
                continue;
            }
            let answer = if self.case && case::ALL.contains(&call.name.as_str()) {
                match self.alive(&session.id, self.case_tool(call)).await?? {
                    case_tools::Said::Answer(answer) => answer,
                    case_tools::Said::Read(result, contents) => {
                        known.insert(call.id.clone(), Known::Read(result, contents));
                        continue;
                    }
                    case_tools::Said::Plan(_) if plan.is_some() => {
                        SessionAnswer::error("not proposed: one plan at a time, and this turn has another")
                    }
                    case_tools::Said::Plan(proposed) => {
                        plan = Some(proposed);
                        continue;
                    }
                }
            } else if rules::is_offered(&call.name, self.case) {
                let request = match self.unplanned(&call.name).await? {
                    Some(why) => Err(why),
                    None => self.request(call).await?,
                };
                match request {
                    Ok(request) => {
                        jobs.push((call, request));
                        continue;
                    }
                    Err(why) => SessionAnswer::error(why),
                }
            } else {
                let input = call.input.as_object().cloned().unwrap_or_default();
                self.alive(&session.id, self.run.agent.call(&call.name, &input)).await??
            };
            let mut w = self.writing(Some(&session.id), &[]).await?;
            w.answered(&session.id, &call.id, &call.name, &answer).await.map_err(|e| self.geoint(e))?;
            self.commit(w).await?;
            known.insert(call.id.clone(), Known::Answer(answer));
        }
        if !jobs.is_empty() || plan.is_some() {
            self.ask_for(session, &jobs, plan).await?;
            return Ok(false);
        }

        self.read(session, &calls, &mut known).await?;
        let mut shown = Shown::new(&session.conversation, limits);
        let mut results = Vec::new();
        for call in &calls {
            let found = known.remove(&call.id);
            // Many large pictures take minutes to prepare.
            let answered = self.alive(&session.id, async {
                match found {
                    Some(Known::Answer(answer)) => self.parts(answer, &mut shown).await,
                    // `read` has made an answer of each.
                    Some(Known::Result(_) | Known::Read(..)) => {
                        Err(AdapterError::parse_error("a result wasn't read").into())
                    }
                    None => self.look(call, &mut shown).await,
                }
            });
            let (parts, is_error) = answered.await??;
            results.push(ToolResult { call_id: call.id.clone(), parts, is_error });
        }
        let (mut note, heard_seq) = self.heard(session).await?;
        note.push(Part::text(self.budget_line(session).await?));
        let stored = session.conversation.messages().len();
        session.conversation.answer(&results, &note).map_err(|e| self.ai(e))?;
        session.heard_seq = heard_seq;
        self.keep(session, stored, &shown.new).await?;
        Ok(true)
    }

    /// Makes answers of the jobs' results. What came from outside is read by a call of its own first
    /// ([`reader`]), and the answer is kept, so that a run that takes over doesn't pay for it again.
    async fn read(
        &self,
        session: &Session,
        calls: &[ToolCall],
        known: &mut BTreeMap<String, Known>,
    ) -> Step<()> {
        // Calls that asked for the same share a job and its result.
        let mut jobs: BTreeMap<String, ToRead> = BTreeMap::new();
        for call in calls {
            let (result, contents) = match known.get(&call.id) {
                Some(Known::Result(result)) => (result, None),
                Some(Known::Read(result, contents)) => (result, Some(contents)),
                _ => continue,
            };
            let same = jobs
                .entry(result.call_id.clone())
                .or_insert_with(|| (result.clone(), contents.cloned(), Vec::new()));
            same.2.push(call.clone());
        }
        let mut unread = Vec::new();
        for (result, found, same) in jobs.into_values() {
            let here = found.is_some();
            let mut contents = found.unwrap_or_default();
            if let Some(run_id) = result.run_id.as_deref().filter(|_| !here && reader::is_outside(&result)) {
                let mut conn = self.runtime.db.acquire().await.map_err(|e| self.db(e))?;
                contents = store::contents(&mut conn, &self.round.case_id, run_id)
                    .await
                    .map_err(|e| self.geoint(e))?;
            }
            let texts = reader::texts(&result, &contents);
            if texts.is_empty() {
                let answer = reader::answer(&result, &contents, &Reading::default());
                known.extend(same.iter().map(|c| (c.id.clone(), Known::Answer(answer.clone()))));
            } else {
                unread.push((result, contents, texts, same));
            }
        }
        if unread.is_empty() {
            return Ok(());
        }
        if self.spend(session).await?.exhausted().is_some() {
            return Err(Stop::End(SessionEnd::Yielded));
        }
        let reading = async {
            let mut readings = futures::stream::iter(unread)
                .map(|(result, contents, texts, same)| async move {
                    let read = self.reading(&result, &texts).await;
                    (result, contents, texts, same, read)
                })
                .buffer_unordered(READERS);
            let mut stop = None;
            // One that failed doesn't lose what the others have been paid for.
            while let Some((result, contents, texts, same, read)) = readings.next().await {
                let (reading, ai) = match read {
                    Ok(read) => read,
                    Err(e) => {
                        stop.get_or_insert(e);
                        continue;
                    }
                };
                let answer = reader::answer(&result, &contents, &reading);
                let files: Vec<String> = contents.into_keys().collect();
                let mut w = self.writing(Some(&session.id), &files).await?;
                for call in &same {
                    w.answered(&session.id, &call.id, &call.name, &answer)
                        .await
                        .map_err(|e| self.geoint(e))?;
                    known.insert(call.id.clone(), Known::Answer(answer.clone()));
                }
                // The conversation holds words of these files: deleting one has to take them out.
                w.add_pictures(&session.id, &files).await.map_err(|e| self.geoint(e))?;
                let counts = reading.counts(&texts);
                let mut step = json!({
                    "event": "outside_read", "round": w.st.round, "call_id": result.call_id, "tool": result.tool,
                    "texts": counts.texts, "quoted": counts.quoted, "withheld": counts.withheld, "ai": ai,
                });
                if reading.is_failed() {
                    step["failed"] = json!(true);
                }
                let step = step.as_object().cloned().unwrap_or_default();
                w.step("runtime", step).await.map_err(|e| self.geoint(e))?;
                self.commit(w).await?;
            }
            stop.map_or(Ok(()), Err)
        };
        self.alive(&session.id, reading).await?
    }

    /// Has the texts read by the case's model, without tools and without the conversation.
    async fn reading(
        &self,
        result: &GeointResult,
        texts: &[Outside],
    ) -> Step<(Reading, BTreeMap<String, String>)> {
        let left = self.run.deadline.saturating_duration_since(Instant::now()).saturating_sub(MARGIN);
        let limit = left.min(TURN);
        let asked = self.run.llm.ask(reader::request(result, texts), &reader::accepts);
        match tokio::time::timeout(limit, asked).await {
            Ok(Ok(reply)) => Ok((Reading::new(texts, &reply.data), reply.provenance)),
            // Text that a model won't read, or that broke its output, isn't passed on unread.
            Ok(Err(AskError::Ai(e)))
                if matches!(
                    e.class,
                    AiErrorClass::ModelRefused | AiErrorClass::Adapter(ErrorClass::ParseError)
                ) =>
            {
                tracing::warn!(tool = %result.tool, error = %e, "session.reader_failed");
                Ok((Reading::failed(), BTreeMap::new()))
            }
            Ok(Err(AskError::Ai(e))) => Err(self.ai(e)),
            Ok(Err(AskError::Adapter(e))) => Err(e.into()),
            Err(_) => {
                let why =
                    format!("reading what {} found took longer than {} s", result.tool, limit.as_secs());
                Err(AdapterError::timeout(why).into())
            }
        }
    }

    /// The job a call asks for, or why there can't be one.
    async fn request(&self, call: &ToolCall) -> Step<Result<ToolRequest, String>> {
        let own = self.runtime.registry.get(&call.name).map(|r| r.adapter.input_schema());
        let own = own.as_ref().and_then(Value::as_object).cloned().unwrap_or_default();
        let (input, reason) = words::job_input(&call.input, &own);
        let mut input = Value::Object(input);
        let mut labels = BTreeMap::new();
        words::labels(&input, &mut labels);
        let mut hashes = BTreeMap::new();
        for (label, name) in labels {
            if name.part.is_some() {
                return Ok(Err(format!(
                    "{label} is a part you were shown, not an item of the case; cut it with media_crop first"
                )));
            }
            let mut conn = self.runtime.db.acquire().await.map_err(|e| self.db(e))?;
            match looking::resolve(&mut conn, &self.round.case_id, &name.hash)
                .await
                .map_err(|e| self.db(e))?
            {
                Ok(sha256) => hashes.insert(label, sha256),
                Err(why) => return Ok(Err(why)),
            };
        }
        words::put_hashes(&mut input, &hashes);
        let input = input.as_object().cloned().unwrap_or_default();
        Ok(Ok(ToolRequest { tool: call.name.clone(), input, reason: cut(Some(&reason), REASON_CHARS) }))
    }

    /// Ends the round with these calls, and a plan the operator has to decide on. The same call twice is one
    /// job with one result.
    async fn ask_for(
        &self,
        session: &Session,
        jobs: &[(&ToolCall, ToolRequest)],
        plan: Option<Plan>,
    ) -> Step<()> {
        let requests: Vec<ToolRequest> = jobs.iter().map(|(_, r)| r.clone()).collect();
        let mut unique = rules::unique_requests(&requests);
        unique.truncate(MAX_CALLS_PER_ROUND);
        let keys: Vec<String> = unique.iter().map(rules::request_key).collect();
        let mut w = self.writing(Some(&session.id), &[]).await?;
        for (call, request) in jobs {
            let key = rules::request_key(request);
            let kept = match keys.iter().position(|k| *k == key) {
                Some(n) => {
                    let job_call = rules::call_id(w.st.round, n);
                    w.sent(&session.id, &call.id, &call.name, &job_call).await
                }
                None => {
                    let why = format!(
                        "not run: a turn starts at most {MAX_CALLS_PER_ROUND} jobs; ask again if you still want it"
                    );
                    w.answered(&session.id, &call.id, &call.name, &SessionAnswer::error(why)).await
                }
            };
            kept.map_err(|e| self.geoint(e))?;
        }
        self.end_round(&mut w, unique, None)?;
        w.st.proposed_plan = plan;
        w.save_state().await.map_err(|e| self.geoint(e))?;
        self.commit(w).await
    }

    fn end_round(&self, w: &mut Writing, tool_calls: Vec<ToolRequest>, done: Option<String>) -> Step<()> {
        let end = RoundEnd {
            investigation_id: self.round.investigation_id.clone(),
            case_id: self.round.case_id.clone(),
            job_id: self.round.job_id.clone(),
            run_id: self.round.run_id.clone(),
            tool_calls,
            done,
        };
        end_round(&w.inv, &mut w.st, end).map_err(|e| self.geoint(e))
    }

    /// An answer as the parts of a result, its pictures shown.
    async fn parts(&self, answer: SessionAnswer, shown: &mut Shown) -> Step<(Vec<Part>, bool)> {
        let mut parts = vec![Part::text(answer.text)];
        for sha256 in &answer.pictures {
            let view = if shown.full() {
                Err(format!("{} isn't shown: {NO_ROOM}", picture_label(sha256)))
            } else {
                self.show(sha256, None, None, shown.limits).await?
            };
            shown.add(sha256, view, &mut parts);
        }
        Ok((parts, answer.is_error))
    }

    async fn look(&self, call: &ToolCall, shown: &mut Shown) -> Step<(Vec<Part>, bool)> {
        if call.name == looking::LIST {
            let mut conn = self.runtime.db.acquire().await.map_err(|e| self.db(e))?;
            let list = looking::list(&mut conn, &self.round.case_id).await.map_err(|e| self.db(e))?;
            return Ok((vec![Part::text(list)], false));
        }
        let input = call.input.as_object().cloned().unwrap_or_default();
        let mut parts = Vec::new();
        let (name, seen) = match looking::read_view(&input) {
            Ok(read) => read,
            Err(why) => return Ok((vec![Part::text(why)], true)),
        };
        let found = {
            let mut conn = self.runtime.db.acquire().await.map_err(|e| self.db(e))?;
            looking::resolve(&mut conn, &self.round.case_id, &name.hash).await.map_err(|e| self.db(e))?
        };
        let failed = match found {
            Err(why) => shown.add("", Err(why), &mut parts),
            Ok(_) if shown.full() => shown.add("", Err(NO_ROOM.to_owned()), &mut parts),
            Ok(sha256) => {
                let view = self.show(&sha256, name.part, seen, shown.limits).await?;
                shown.add(&sha256, view, &mut parts)
            }
        };
        Ok((parts, failed))
    }

    async fn show(
        &self,
        sha256: &str,
        part: Option<[u32; 4]>,
        seen: Option<Seen>,
        limits: ImageLimits,
    ) -> Step<Result<View, String>> {
        let page = {
            let mut conn = self.runtime.db.acquire().await.map_err(|e| self.db(e))?;
            looking::is_page(&mut conn, &self.round.case_id, &self.round.investigation_id, sha256)
                .await
                .map_err(|e| self.db(e))?
        };
        if page {
            let why = "isn't shown: it is a page from outside, and what a page says reaches you as quotes";
            return Ok(Err(format!("{} {why}", picture_label(sha256))));
        }
        let raw = match looking::read(self.run.ctx, sha256).await? {
            Ok(raw) => raw,
            Err(why) => return Ok(Err(why)),
        };
        let sha256 = sha256.to_owned();
        tokio::task::spawn_blocking(move || looking::view(&raw, &sha256, part, seen, limits))
            .await
            .map_err(|e| self.run.failure.internal("PictureError", e).into())
    }

    /// What the operator did since the model last heard, and the step up to which that is.
    async fn heard(&self, session: &Session) -> Step<(Vec<Part>, i32)> {
        let steps = {
            let mut conn = self.runtime.db.acquire().await.map_err(|e| self.db(e))?;
            store::operator_steps(&mut conn, &self.round.investigation_id, session.heard_seq)
                .await
                .map_err(|e| self.geoint(e))?
        };
        let seq = steps.last().map_or(session.heard_seq, |(seq, _)| *seq);
        let said = steps.iter().filter_map(|(_, payload)| {
            let action = payload.get("action").and_then(Value::as_str).unwrap_or_default();
            words::operator_step(action, payload).or_else(|| self.run.agent.operator_did(action, payload))
        });
        Ok((said.map(Part::text).collect(), seq))
    }

    /// Tells the model what it doesn't know yet, while it waits for nothing: the operator's words, and
    /// that it should go on after a conclusion.
    async fn news(&self, session: &mut Session) -> Step<()> {
        let last = session.conversation.messages().last().and_then(|m| m.answered());
        if last.is_some_and(|a| a.paused) {
            return Ok(()); // the API carries on with its own turn, which nothing may come after
        }
        let (mut said, heard_seq) = self.heard(session).await?;
        if last.is_some() {
            said.insert(0, Part::text(words::GO_ON));
            said.push(Part::text(self.budget_line(session).await?));
        }
        session.heard_seq = heard_seq;
        if said.is_empty() { Ok(()) } else { self.say(session, said).await }
    }

    async fn budget_line(&self, session: &Session) -> Step<String> {
        Ok(self.spend(session).await?.line())
    }

    async fn spend(&self, session: &Session) -> Step<budget::Spend> {
        let mut conn = self.runtime.db.acquire().await.map_err(|e| self.db(e))?;
        budget::spend(&mut conn, &self.runtime.settings, &self.round.investigation_id, &session.model)
            .await
            .map_err(|e| self.geoint(e))
    }

    async fn say(&self, session: &mut Session, parts: Vec<Part>) -> Step<()> {
        let stored = session.conversation.messages().len();
        session.conversation.say(&parts).map_err(|e| self.ai(e))?;
        self.keep(session, stored, &[]).await
    }

    // ---------- turns ----------

    /// Whether the next turn may be taken; a refusal ends the run and leaves the rest to the runtime.
    async fn may_go_on(&self, session: &Session, turns: usize) -> Step<()> {
        if self.run.ctx.cancelled().is_set() {
            return Err(cancelled().into());
        }
        let (inv, open) = {
            let mut conn = self.runtime.db.acquire().await.map_err(|e| self.db(e))?;
            let inv = service::get_investigation(&mut conn, &self.round.investigation_id)
                .await
                .map_err(|e| self.geoint(e))?;
            let open = sqlx::query_scalar!(
                r#"SELECT ended_at IS NULL AS "open!" FROM geoint.session WHERE id = $1"#,
                session.id
            )
            .fetch_optional(&mut *conn)
            .await
            .map_err(|e| self.db(e))?;
            (inv, open.unwrap_or(false))
        };
        let st = parse_agent(&inv.agent).map_err(|e| self.geoint(e))?;
        if st.phase != Phase::Round || st.round_job_id.as_deref() != Some(self.round.job_id.as_str()) {
            return Err(cancelled().into());
        }
        // The first turn of a run is always taken: a run that never took one would come back for ever.
        let no_time = turns > 0 && self.run.deadline.saturating_duration_since(Instant::now()) < ROOM;
        if !open || st.paused || is_final(&inv.status) || no_time {
            return Err(Stop::End(SessionEnd::Yielded));
        }
        if self.spend(session).await?.exhausted().is_some() {
            return Err(Stop::End(SessionEnd::Yielded));
        }
        Ok(())
    }

    async fn turn(
        &self,
        session: &mut Session,
        provider: &dyn LlmProvider,
        max_tokens: Option<u32>,
        turns: usize,
    ) -> Step<Turn> {
        let caller = Caller {
            case_id: Some(self.round.case_id.clone()),
            job_id: Some(self.round.job_id.clone()),
            run_id: Some(self.round.run_id.clone()),
            question_id: None,
            adapter: self.run.adapter.to_owned(),
        };
        let left = self.run.deadline.saturating_duration_since(Instant::now()).saturating_sub(MARGIN);
        let limit = left.min(TURN);
        let options = TurnOptions { max_tokens, on_event: None };
        let id = session.id.clone();
        let turn = take_turn(
            &self.runtime.db,
            self.run.llm.settings(),
            &caller,
            provider,
            &mut session.conversation,
            options,
        );
        match self.alive(&id, tokio::time::timeout(limit, turn)).await? {
            Ok(Ok(turn)) => Ok(turn),
            Ok(Err(TurnError::Ai(e))) => Err(self.ai(e)),
            Ok(Err(TurnError::Ledger(e))) => Err(self.run.failure.internal("LedgerError", e).into()),
            // The run's time was up, not the turn's: the next run gives it a full one.
            Err(_) if turns > 0 && limit < TURN => Err(Stop::End(SessionEnd::Yielded)),
            Err(_) => {
                let why = format!("the model's turn took longer than {} s", limit.as_secs());
                Err(AdapterError::timeout(why).into())
            }
        }
    }

    /// Stores a turn and its `round` step.
    async fn keep_turn(&self, session: &Session, stored: usize, turn: &Turn) -> Step<()> {
        let mut w = self.writing(Some(&session.id), &[]).await?;
        w.add_messages(session, stored).await.map_err(|e| self.geoint(e))?;
        let round = w.st.round;
        w.step("round", self.round_step(round, turn)).await.map_err(|e| self.geoint(e))?;
        self.commit(w).await
    }

    fn round_step(&self, round: i64, turn: &Turn) -> Map<String, Value> {
        let calls = match &turn.outcome {
            Outcome::Calls(calls) => calls.as_slice(),
            _ => &[],
        };
        let calls: Vec<Value> = calls
            .iter()
            .map(|c| {
                let own = self.runtime.registry.get(&c.name).map(|r| r.adapter.input_schema());
                let own = own.as_ref().and_then(Value::as_object).cloned().unwrap_or_default();
                let (input, reason) = words::job_input(&c.input, &own);
                json!({"tool": c.name, "input": input, "reason": cut(Some(&reason), REASON_CHARS)})
            })
            .collect();
        let ai: BTreeMap<_, _> = turn.provenance.as_pairs().into_iter().collect();
        let mut step = Map::new();
        step.insert("round".into(), json!(round));
        let text = cut(Some(&turn.text), REASONING_CHARS);
        let thinking = cut(Some(&turn.thinking.join("\n\n")), REASONING_CHARS);
        if text.is_empty() {
            step.insert("note".into(), json!(thinking));
        } else {
            step.insert("reasoning".into(), json!(text));
            if !thinking.is_empty() {
                step.insert("thinking".into(), json!(thinking));
            }
        }
        step.insert("tool_calls".into(), json!(calls));
        step.insert("ai".into(), json!(ai));
        step
    }

    async fn accept(&self, session: &mut Session, conclusion: String) -> Step<SessionEnd> {
        session.accepted_seq = session.last_seq();
        let mut w = self.writing(Some(&session.id), &[]).await?;
        self.end_round(&mut w, Vec::new(), Some(conclusion.clone()))?;
        w.heard(session).await.map_err(|e| self.geoint(e))?;
        w.save_state().await.map_err(|e| self.geoint(e))?;
        self.commit(w).await?;
        Ok(SessionEnd::Done(conclusion))
    }

    // ---------- storing ----------

    /// Stores what was said since `stored`, and how far the model has heard.
    async fn keep(&self, session: &Session, stored: usize, pictures: &[String]) -> Step<()> {
        let mut w = self.writing(Some(&session.id), pictures).await?;
        w.add_messages(session, stored).await.map_err(|e| self.geoint(e))?;
        w.add_pictures(&session.id, pictures).await.map_err(|e| self.geoint(e))?;
        w.heard(session).await.map_err(|e| self.geoint(e))?;
        self.commit(w).await
    }

    async fn end(&self, session_id: &str, why: &str) -> Step<()> {
        let mut w = self.writing(None, &[]).await?;
        w.end(session_id, why).await.map_err(|e| self.geoint(e))?;
        self.commit(w).await
    }

    async fn writing(&self, session_id: Option<&str>, pictures: &[String]) -> Step<Box<Writing>> {
        match Writing::begin(&self.runtime.db, &self.round, session_id, pictures).await {
            Ok(Begun::Ok(w)) => Ok(w),
            Ok(Begun::Out(Out::Over)) => Err(Stop::End(SessionEnd::Yielded)),
            Ok(Begun::Out(Out::NotCurrent)) if self.run.ctx.cancelled().is_set() => Err(cancelled().into()),
            Ok(Begun::Out(Out::NotCurrent)) => Err(AdapterError::parse_error(
                "only the investigation's current round carries on its session",
            )
            .into()),
            Err(e) => Err(self.geoint(e)),
        }
    }

    async fn commit(&self, w: Box<Writing>) -> Step<()> {
        let events = w.commit().await.map_err(|e| self.geoint(e))?;
        for event in &events {
            events::publish(&self.runtime.redis, event, Some(self.run.adapter))
                .await
                .map_err(|e| self.run.failure.internal("RedisError", e))?;
        }
        Ok(())
    }

    /// Waits for `work`, showing meanwhile that the run is alive; a cancelled run drops it.
    async fn alive<T>(&self, session_id: &str, work: impl Future<Output = T> + Send) -> Step<T> {
        let mut work = pin!(work);
        let mut beat = tokio::time::interval(BEAT);
        beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                out = &mut work => return Ok(out),
                () = self.run.ctx.cancelled().wait() => return Err(cancelled().into()),
                _ = beat.tick() => {
                    let beaten = async {
                        let mut conn = self.runtime.db.acquire().await?;
                        store::beat(&mut conn, session_id).await
                    };
                    if let Err(e) = beaten.await {
                        tracing::warn!(session_id, error = %e, "session.beat_failed");
                    }
                }
            }
        }
    }

    // ---------- errors ----------

    fn ai(&self, e: AiError) -> Stop {
        self.run.llm.ai_error(e).into()
    }

    fn db(&self, e: impl std::fmt::Display) -> Stop {
        self.run.failure.internal("DatabaseError", e).into()
    }

    fn geoint(&self, e: GeointError) -> Stop {
        match e {
            GeointError::Refused { detail, .. } => {
                AdapterError::parse_error(format!("session: {detail}")).into()
            }
            GeointError::Database(e) => self.db(e),
            other => self.run.failure.internal("GeointError", other).into(),
        }
    }
}

const NO_ROOM: &str = "the conversation has no room for more pictures";

fn is_looking(tool: &str) -> bool {
    tool == looking::LIST || tool == looking::VIEW
}

/// The model's last word, when it is one it hasn't been answered on.
fn conclusion(session: &Session) -> Option<String> {
    let last = session.conversation.messages().last()?;
    let answered = last.answered()?;
    if answered.paused || session.last_seq() <= session.accepted_seq {
        return None;
    }
    let blocks = last.blocks().iter().map(heimdall_ai::conversation::Block::to_value);
    Some(
        blocks
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str().map(str::to_owned))
            .collect(),
    )
}

/// The pictures a conversation holds, against what a request takes.
struct Shown {
    limits: ImageLimits,
    images: u32,
    bytes: usize,
    /// The evidence of those added now.
    new: Vec<String>,
}

impl Shown {
    fn new(conversation: &Conversation, limits: ImageLimits) -> Self {
        let blocks = conversation.messages().iter().flat_map(|m| m.blocks());
        Self {
            limits,
            images: conversation.images(),
            bytes: blocks.map(|b| b.as_str().len()).sum(),
            new: Vec::new(),
        }
    }

    fn full(&self) -> bool {
        let small = self.limits.max_edge <= ImageLimits::CLAUDE_STANDARD.max_edge;
        self.images >= if small { FEW_PICTURES } else { PICTURES } || self.bytes >= BYTES
    }

    /// Adds the picture, or why it isn't there; true when it isn't.
    fn add(&mut self, sha256: &str, view: Result<View, String>, parts: &mut Vec<Part>) -> bool {
        match view {
            Ok(view) => {
                self.images += 1;
                self.bytes += view.image.data().len() / 3 * 4;
                self.new.push(sha256.to_owned());
                parts.push(Part::text(view.about));
                parts.push(Part::Image(view.image));
                false
            }
            Err(why) => {
                parts.push(Part::text(why));
                true
            }
        }
    }
}
