//! A scripted agent for tests: an `ai` adapter whose rounds carry on the investigation's session
//! (AI-012). With `heimdall_ai::testing::FakeProvider::conversing` as the model, a whole investigation
//! runs without a network, through the real runner, runtime and database.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use heimdall_adapter_sdk::meta::MetaError;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, InputError, RunContext, RunSummary, SessionAgent,
    SessionAnswer, SessionEnd, SessionPrompt, SessionTool, from_serde,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// The adapter's name, for `HEIMDALL_GEOINT__AGENT_ADAPTER`.
pub const NAME: &str = "ai_scripted_session";

#[derive(Debug, Default)]
struct State {
    sent_back: VecDeque<String>,
    openings: usize,
    deaths: usize,
    called: Vec<(String, Value)>,
    concluded: Vec<String>,
    ends: Vec<SessionEnd>,
}

/// The agent: how it opens, what its own tools answer, and which conclusions it sends back.
#[derive(Debug)]
pub struct ScriptedAgent {
    meta: AdapterMeta,
    opening: SessionPrompt,
    answers: BTreeMap<String, SessionAnswer>,
    state: Mutex<State>,
}

impl ScriptedAgent {
    /// Opens with the `ping` prompt and shows `pictures` (evidence of the case, by SHA-256).
    pub fn new(pictures: impl IntoIterator<Item = String>) -> Result<Self, MetaError> {
        let toml = format!(
            "name = \"{NAME}\"\nversion = \"1.0.0\"\nkind = \"ai\"\ntitle = \"Scripted session\"\n\
             inputs = []\noutputs = []\nsource_key = \"{NAME}\"\n\
             [rate_limit]\nrate = 1000\nper_seconds = 1\nburst = 1000\nconcurrency = 64\n\
             [timeouts]\nrun_s = 900\n[egress]\ndefault_route = \"direct\"\n\
             [retry]\nmax_attempts = 2\non = [\"RateLimited\", \"SourceUnavailable\", \"Timeout\"]\n"
        );
        let opening = SessionPrompt {
            prompt: "ping".to_owned(),
            values: BTreeMap::from([("word".to_owned(), "ready".to_owned())]),
            pictures: pictures.into_iter().collect(),
            ..SessionPrompt::default()
        };
        Ok(Self {
            meta: AdapterMeta::from_toml(&toml)?,
            opening,
            answers: BTreeMap::new(),
            state: Mutex::default(),
        })
    }

    /// With a tool of its own, which always answers this. Its input is one text, `about`.
    #[must_use]
    pub fn with_tool(mut self, name: &str, answer: SessionAnswer) -> Self {
        self.opening.tools.push(SessionTool {
            name: name.to_owned(),
            description: format!("A made-up tool, {name}."),
            input_schema: json!({
                "type": "object", "properties": {"about": {"type": "string"}}, "required": ["about"],
            }),
        });
        self.answers.insert(name.to_owned(), answer);
        self
    }

    /// With this many seconds for a run.
    #[must_use]
    pub fn running_for(mut self, run_s: f64) -> Self {
        self.meta.timeouts.run_s = run_s;
        self
    }

    /// The first `runs` runs fail once their session has ended them, as if their worker had died there.
    #[must_use]
    pub fn dying_after(self, runs: usize) -> Self {
        self.state().deaths = runs;
        self
    }

    /// Sends the next conclusions back with these texts; it accepts the ones after them.
    #[must_use]
    pub fn sending_back<S: Into<String>>(self, texts: impl IntoIterator<Item = S>) -> Self {
        self.state().sent_back.extend(texts.into_iter().map(Into::into));
        self
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How many conversations it opened.
    pub fn openings(&self) -> usize {
        self.state().openings
    }

    /// The calls of its own tools, in order.
    pub fn called(&self) -> Vec<(String, Value)> {
        self.state().called.clone()
    }

    /// The conclusions it was asked about, in order.
    pub fn concluded(&self) -> Vec<String> {
        self.state().concluded.clone()
    }

    /// How its session ended its runs, those that didn't fail before.
    pub fn ends(&self) -> Vec<SessionEnd> {
        self.state().ends.clone()
    }
}

#[async_trait]
impl SessionAgent for ScriptedAgent {
    async fn opening(&self) -> Result<SessionPrompt, AdapterError> {
        self.state().openings += 1;
        Ok(self.opening.clone())
    }

    async fn call(&self, name: &str, input: &Map<String, Value>) -> Result<SessionAnswer, AdapterError> {
        self.state().called.push((name.to_owned(), Value::Object(input.clone())));
        let missing = || SessionAnswer::error(format!("there is no tool {name}"));
        Ok(self.answers.get(name).cloned().unwrap_or_else(missing))
    }

    async fn finished(&self, conclusion: &str) -> Result<Option<String>, AdapterError> {
        let mut state = self.state();
        state.concluded.push(conclusion.to_owned());
        Ok(state.sent_back.pop_front())
    }
}

/// What the runtime starts a round with.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundInput {
    investigation_id: String,
    round: i64,
}

impl AdapterInput for RoundInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        from_serde(raw)
    }

    fn json_schema() -> Value {
        json!({
            "type": "object",
            "properties": {"investigation_id": {"type": "string"}, "round": {"type": "integer"}},
            "required": ["investigation_id", "round"],
        })
    }

    fn dump(&self) -> Option<Value> {
        serde_json::to_value(self).ok()
    }
}

#[async_trait]
impl Adapter for ScriptedAgent {
    type Input = RoundInput;

    fn meta(&self) -> &AdapterMeta {
        &self.meta
    }

    async fn run(&self, ctx: &dyn RunContext, input: RoundInput) -> Result<RunSummary, AdapterError> {
        let end = ctx.session(&input.investigation_id, self).await?;
        let message = format!("round {}: {end:?}", input.round);
        let mut state = self.state();
        state.ends.push(end);
        if state.deaths > 0 {
            state.deaths -= 1;
            return Err(AdapterError::source_unavailable("the worker died"));
        }
        Ok(RunSummary { message, ..RunSummary::default() })
    }
}
