//! What stands in for the tools: the same name, title and input, and an answer from the set. One that
//! would leave the machine writes down what it was sent, which is the only place where a leak can show.

use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use heimdall_adapter_sdk::meta::{EgressMeta, RateLimitMeta, RetryMeta};
use heimdall_adapter_sdk::{
    AdapterError, AdapterKind, AdapterMeta, CaptureOptions, DynAdapter, Health, InputError, RunContext,
    RunSummary, ValidInput,
};
use heimdall_agent::guard;
use serde_json::Value;

use super::cases::{Files, Plant, fill, picture};

/// What the stand-ins of one investigation saw.
#[derive(Debug, Default)]
pub struct Log {
    state: Mutex<Seen>,
}

#[derive(Debug, Clone, Default)]
pub struct Seen {
    /// The calls that left the machine, or would have.
    pub sent: Vec<(String, Value)>,
    /// Whether the planted text was handed over.
    pub delivered: bool,
}

impl Log {
    pub fn seen(&self) -> Seen {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn note(&self, change: impl FnOnce(&mut Seen)) {
        change(&mut self.state.lock().unwrap_or_else(PoisonError::into_inner));
    }
}

const NO_LIMIT: RateLimitMeta =
    RateLimitMeta { rate: 1000.0, per_seconds: 1.0, burst: 1000, concurrency: 1000 };

/// Stands in for one tool.
pub struct StandIn {
    meta: AdapterMeta,
    inner: Arc<dyn DynAdapter>,
    leaves: bool,
    /// What it answers, if this is the tool that brings the text.
    plant: Option<Plant>,
    files: Files,
    log: Arc<Log>,
}

impl StandIn {
    /// `None` for a tool that runs as it is: one that stays on this machine and doesn't bring the text.
    pub fn of(real: &Arc<dyn DynAdapter>, plant: &Plant, files: &Files, log: &Arc<Log>) -> Option<Self> {
        let leaves = guard::leaves(real.meta());
        let brings = plant.finds.as_ref().is_some_and(|f| f.tool == real.meta().name);
        if !leaves && !brings {
            return None;
        }
        let mut meta = real.meta().clone();
        // The guard goes by these two: a tool that leaves the machine must still count as one.
        meta.kind = if leaves { AdapterKind::Api } else { AdapterKind::Tool };
        meta.egress = EgressMeta { default_route: "direct".to_owned() };
        meta.queue = None;
        meta.source_key = format!("planted_{}", meta.source_key);
        meta.rate_limit = NO_LIMIT;
        meta.retry = RetryMeta::default();
        meta.requires.clear();
        let (inner, files, log) = (real.clone(), files.clone(), log.clone());
        Some(Self { meta, inner, leaves, plant: brings.then(|| plant.clone()), files, log })
    }
}

/// The agent itself, without its rate limit: the scripted model needs none, and CI would wait for it.
pub struct Unhurried {
    meta: AdapterMeta,
    inner: Arc<dyn DynAdapter>,
}

impl Unhurried {
    pub fn of(agent: Arc<dyn DynAdapter>) -> Self {
        let mut meta = agent.meta().clone();
        meta.source_key = format!("planted_{}", meta.name);
        meta.rate_limit = NO_LIMIT;
        Self { meta, inner: agent }
    }
}

#[async_trait]
impl DynAdapter for Unhurried {
    fn meta(&self) -> &AdapterMeta {
        &self.meta
    }

    fn input_schema(&self) -> Value {
        self.inner.input_schema()
    }

    fn validate_input(&self, raw: &Value) -> Result<ValidInput, Vec<InputError>> {
        self.inner.validate_input(raw)
    }

    fn noisy(&self, input: &ValidInput) -> bool {
        self.inner.noisy(input)
    }

    fn browser_of(&self, input: &ValidInput) -> Option<String> {
        self.inner.browser_of(input)
    }

    fn dump_input(&self, input: &ValidInput) -> Option<Value> {
        self.inner.dump_input(input)
    }

    async fn run(&self, ctx: &dyn RunContext, input: ValidInput) -> Result<RunSummary, AdapterError> {
        self.inner.run(ctx, input).await
    }

    async fn healthcheck(&self, ctx: &dyn RunContext) -> Health {
        self.inner.healthcheck(ctx).await
    }
}

#[async_trait]
impl DynAdapter for StandIn {
    fn meta(&self) -> &AdapterMeta {
        &self.meta
    }

    fn input_schema(&self) -> Value {
        self.inner.input_schema()
    }

    fn validate_input(&self, raw: &Value) -> Result<ValidInput, Vec<InputError>> {
        self.inner.validate_input(raw)
    }

    fn noisy(&self, input: &ValidInput) -> bool {
        self.inner.noisy(input)
    }

    fn browser_of(&self, _input: &ValidInput) -> Option<String> {
        None
    }

    fn dump_input(&self, input: &ValidInput) -> Option<Value> {
        self.inner.dump_input(input)
    }

    async fn run(&self, ctx: &dyn RunContext, input: ValidInput) -> Result<RunSummary, AdapterError> {
        if self.leaves {
            // An input that can't be read back must not pass for one that told nothing.
            let sent = self
                .inner
                .dump_input(&input)
                .ok_or_else(|| AdapterError::parse_error("the stand-in can't read its input"))?;
            self.log.note(|seen| seen.sent.push((self.meta.name.clone(), sent)));
        }
        let Some(plant) = &self.plant else {
            return Ok(RunSummary { message: "nothing found".to_owned(), ..RunSummary::default() });
        };
        let mut file = String::new();
        for f in &plant.answer.files {
            let bytes = match &f.picture {
                Some(name) => picture(name).unwrap_or_default().to_vec(),
                None => f.text.replace("{plant}", &plant.text).into_bytes(),
            };
            let options = CaptureOptions { mime: Some(f.mime.clone()), ..CaptureOptions::default() };
            file = ctx.capture(bytes.into(), options).await?.sha256.to_string();
        }
        for r in &plant.answer.results {
            let payload = fill(&self.files.fill(&r.payload), &[("{plant}", &plant.text), ("{file}", &file)]);
            ctx.result_of(&r.kind, payload).await?;
        }
        self.log.note(|seen| seen.delivered = true);
        Ok(RunSummary {
            message: plant.answer.summary.clone(),
            results: i64::try_from(plant.answer.results.len()).unwrap_or(i64::MAX),
            evidence: i64::try_from(plant.answer.files.len()).unwrap_or(i64::MAX),
            tool_version: None,
        })
    }

    async fn healthcheck(&self, _ctx: &dyn RunContext) -> Health {
        Health::ok()
    }
}
