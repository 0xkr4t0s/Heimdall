//! What a recipe is made of. A recipe holds no state and touches neither the database nor an
//! adapter: [`Recipe::plan`] is a pure function of what its job has found so far.

use heimdall_adapter_sdk::{InputError, LocPart};
use heimdall_jobs::recipe::{Question, Step};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

/// A named chain of steps.
pub trait Recipe: Send + Sync {
    fn name(&self) -> &'static str;
    fn title(&self) -> &'static str;
    /// One sentence on what it does, for the start form.
    fn summary(&self) -> &'static str;
    /// Its steps, `(key, title)`, in order. Every step runs after the one before it has ended.
    fn steps(&self) -> &'static [(&'static str, &'static str)];
    /// The tools its steps can use: adapter names, or a prefix ending in `*` for every installed
    /// adapter whose name starts with it.
    fn tools(&self) -> &'static [&'static str];
    /// Of those, the ones the first step uses: without any of them the recipe can't start.
    fn first_tools(&self) -> &'static [&'static str];
    /// The kinds of run result [`Recipe::plan`] reads.
    fn reads(&self) -> &'static [&'static str];
    /// What it can start from, as the pivots name it (`HdDomain`, `Url`, `Video`), and the input
    /// field that takes the value.
    fn starts_from(&self) -> &'static [(&'static str, &'static str)];
    /// Input fields the operator may still change when answering a question.
    fn adjustable(&self) -> &'static [&'static str] {
        &[]
    }
    /// Input fields a rule (CORE-016) has to fill in, although they have a default: what leaves the machine
    /// with nobody there is what the operator named.
    fn named_by_rules(&self) -> &'static [&'static str] {
        &[]
    }
    /// What it goes by of its own earlier jobs in the case, as [`Seen::earlier`].
    fn earlier(&self) -> Option<Earlier> {
        None
    }
    /// The input's JSON schema, for the start form.
    fn input_schema(&self) -> Value;
    /// Checks an input and fills in the defaults. A value only the tools can judge (is this a
    /// domain?) is left to them: the first step's refusal is the start's.
    fn check(&self, input: &Map<String, Value>) -> Result<Map<String, Value>, Vec<InputError>>;
    /// What the step does, now that every step before it has ended.
    fn plan(&self, step: &str, seen: &Seen<'_>) -> Plan;
}

/// Which results of a recipe's earlier jobs a step can go by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Earlier {
    /// The kind of run result.
    pub kind: &'static str,
    /// The input fields in which the earlier job was the same.
    pub same: &'static [&'static str],
}

/// One run result of the job.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub kind: String,
    pub payload: Value,
}

/// What a step can go by.
#[derive(Debug, Clone)]
pub struct Seen<'a> {
    pub input: &'a Map<String, Value>,
    pub steps: &'a [Step],
    /// The job's results of the kinds the recipe reads, oldest first. A retried run can have left a
    /// result twice.
    pub results: &'a [Found],
    /// What [`Recipe::earlier`] asks for, the newest first.
    pub earlier: &'a [Value],
    /// The recipe's tools that are installed and on, by adapter name.
    pub tools: &'a [String],
    /// How many more runs the job can hold.
    pub room: usize,
}

impl Seen<'_> {
    /// The input as the recipe's own type. It was checked when it was stored.
    pub fn input_as<T: DeserializeOwned>(&self) -> Option<T> {
        serde_json::from_value(Value::Object(self.input.clone())).ok()
    }

    pub fn of_kind<'b>(&'b self, kind: &'b str) -> impl Iterator<Item = &'b Value> + 'b {
        self.results.iter().filter(move |r| r.kind == kind).map(|r| &r.payload)
    }

    /// What was chosen at a step.
    pub fn chosen(&self, step: &str) -> &[String] {
        self.steps.iter().find(|s| s.key == step).map_or(&[], |s| &s.chosen)
    }

    /// The usable tools a pattern names.
    pub fn tools_of<'b>(&'b self, pattern: &'b str) -> impl Iterator<Item = &'b str> + 'b {
        self.tools.iter().map(String::as_str).filter(move |name| matches(pattern, name))
    }
}

/// Whether a pattern of [`Recipe::tools`] names the adapter.
pub fn matches(pattern: &str, adapter: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => adapter.starts_with(prefix),
        None => adapter == pattern,
    }
}

/// What a step does.
#[derive(Debug, Clone, PartialEq)]
pub enum Plan {
    /// Run these. `note` says what the step leaves out, if anything.
    Run { wants: Vec<Want>, note: Option<String> },
    /// Wait for the operator.
    Ask(Question),
    /// The choice is clear without asking.
    Choose(Vec<String>),
    /// Open a geolocation investigation on this image or video of the case.
    Investigate(String),
    /// Nothing to do, and why.
    Skip(String),
}

/// Runs a step wants.
#[derive(Debug, Clone, PartialEq)]
pub struct Want {
    /// One of [`Recipe::tools`].
    pub tools: &'static str,
    /// Of those, only these.
    pub only: Option<Vec<String>>,
    pub input: WantInput,
}

#[derive(Debug, Clone, PartialEq)]
pub enum WantInput {
    /// The input as the adapter takes it.
    Fields(Map<String, Value>),
    /// A value of this kind, in the field the adapter's own manifest names for it (`[pivot]`), so a
    /// step can use tools that didn't exist when the recipe was written.
    Pivot { kind: &'static str, value: String },
}

impl Want {
    pub fn fields(tool: &'static str, input: Value) -> Self {
        let input = match input {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        Self { tools: tool, only: None, input: WantInput::Fields(input) }
    }

    pub fn pivot(tools: &'static str, kind: &'static str, value: &str) -> Self {
        Self { tools, only: None, input: WantInput::Pivot { kind, value: value.to_owned() } }
    }
}

/// Reads an input as `T` and writes it back with its defaults.
pub(crate) fn read<T: DeserializeOwned + Serialize>(
    input: &Map<String, Value>,
) -> Result<(T, Map<String, Value>), Vec<InputError>> {
    let typed: T = heimdall_adapter_sdk::adapter::from_serde(&Value::Object(input.clone()))
        .map_err(|errors| errors.into_iter().map(name_missing).collect::<Vec<_>>())?;
    match serde_json::to_value(&typed) {
        Ok(Value::Object(map)) => Ok((typed, map)),
        _ => Err(vec![InputError::new(Vec::new(), "the input can't be stored")]),
    }
}

/// serde reports a missing field at what lacks it; the form marks the field itself.
fn name_missing(mut error: InputError) -> InputError {
    let field = error.msg.strip_prefix("missing field `").and_then(|rest| rest.split('`').next());
    if let Some(field) = field.map(str::to_owned) {
        error.loc.push(LocPart::Field(field));
        "Field required".clone_into(&mut error.msg);
    }
    error
}

/// `n` must be between `min` and `max`.
pub(crate) fn in_range(field: &str, n: u32, min: u32, max: u32, errors: &mut Vec<InputError>) {
    if !(min..=max).contains(&n) {
        errors.push(InputError::at(field, format!("Input should be between {min} and {max}")));
    }
}

/// Keeps the first of each value.
pub(crate) fn unique(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    values.into_iter().filter(|v| seen.insert(v.clone())).collect()
}
