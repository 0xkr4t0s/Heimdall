//! The adapter contract (04 §3): port of the `Adapter` class in `adapters/base.py`.
//!
//! An adapter crate implements [`Adapter`] with its own input type. The registry, the API and the
//! runner hold adapters as [`DynAdapter`] trait objects, which take the job input as JSON: the API
//! validates it with [`DynAdapter::validate_input`] (pydantic's `Input.model_validate`, whose errors
//! go back to the operator as 422 problems), the runner validates it again and runs it.

use std::any::Any;
use std::fmt;

use async_trait::async_trait;
use heimdall_core::AdapterError;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::context::{Health, RunContext, RunSummary};
use crate::meta::AdapterMeta;

/// One part of an error's location: a field name or a list index, as pydantic's `loc` holds them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum LocPart {
    Field(String),
    Index(usize),
}

impl From<&str> for LocPart {
    fn from(name: &str) -> Self {
        LocPart::Field(name.to_owned())
    }
}

impl From<usize> for LocPart {
    fn from(index: usize) -> Self {
        LocPart::Index(index)
    }
}

/// One validation error of a job input: pydantic's `loc` and `msg`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InputError {
    pub loc: Vec<LocPart>,
    pub msg: String,
}

impl InputError {
    pub fn new(loc: Vec<LocPart>, msg: impl Into<String>) -> Self {
        Self { loc, msg: msg.into() }
    }

    pub fn at(field: &str, msg: impl Into<String>) -> Self {
        Self::new(vec![LocPart::from(field)], msg)
    }
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let loc: Vec<String> = self
            .loc
            .iter()
            .map(|part| match part {
                LocPart::Field(name) => name.clone(),
                LocPart::Index(i) => i.to_string(),
            })
            .collect();
        write!(f, "{}: {}", loc.join("."), self.msg)
    }
}

/// An adapter's input type: the Rust side of its pydantic `Input` model.
pub trait AdapterInput: Sized + Send + Sync + 'static {
    /// `Input.model_validate(raw)`, with pydantic's errors (lax mode, extra keys ignored).
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>>;
    /// `Input.model_json_schema()`: what the API serves for the input form and the agent offers.
    fn json_schema() -> Value;
    /// `input.model_dump(mode="json")`: what the job runner stores as the run's input. None when the
    /// input type can't write itself; the runner then stores the request's fields as given.
    fn dump(&self) -> Option<Value> {
        None
    }
}

/// Reads an input with serde, for inputs whose fields need no pydantic message of their own. Anything
/// but a JSON object is refused as pydantic refuses it; a field serde refuses is reported at its
/// path with serde's message.
pub fn from_serde<T: DeserializeOwned>(raw: &Value) -> Result<T, Vec<InputError>> {
    if !raw.is_object() {
        return Err(vec![InputError::new(
            Vec::new(),
            "Input should be a valid dictionary or instance of Input",
        )]);
    }
    serde_path_to_error::deserialize::<_, T>(raw.clone()).map_err(|e| {
        let loc = e
            .path()
            .iter()
            .filter_map(|segment| match segment {
                serde_path_to_error::Segment::Map { key } => Some(LocPart::Field(key.clone())),
                serde_path_to_error::Segment::Seq { index } => Some(LocPart::Index(*index)),
                serde_path_to_error::Segment::Enum { variant } => Some(LocPart::Field(variant.clone())),
                serde_path_to_error::Segment::Unknown => None,
            })
            .collect();
        vec![InputError::new(loc, e.into_inner().to_string())]
    })
}

/// The adapter contract. Implement `meta`, `run` and the input type; the rest have the reference's
/// defaults.
#[async_trait]
pub trait Adapter: Send + Sync + 'static {
    type Input: AdapterInput;

    /// From the adapter's `adapter.toml` (04 §4), usually read once into a `LazyLock`.
    fn meta(&self) -> &AdapterMeta;

    async fn run(&self, ctx: &dyn RunContext, input: Self::Input) -> Result<RunSummary, AdapterError>;

    /// True when this input makes the run visible to third parties beyond the source itself (06 §4,
    /// e.g. an archive submission). Such jobs need the case's noisy-actions toggle.
    fn noisy(&self, _input: &Self::Input) -> bool {
        false
    }

    /// For browser adapters that work on another browser adapter's profiles (warm-up): that
    /// adapter's name. The run then gets its profile and egress route.
    fn browser_of(&self, _input: &Self::Input) -> Option<String> {
        None
    }

    /// Cheap; used by the canary and the health page.
    async fn healthcheck(&self, _ctx: &dyn RunContext) -> Health {
        Health::ok()
    }
}

/// A job input one adapter validated. It can only be handed back to the adapter that made it.
pub struct ValidInput {
    adapter: String,
    value: Box<dyn Any + Send + Sync>,
}

impl fmt::Debug for ValidInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ValidInput").field("adapter", &self.adapter).finish_non_exhaustive()
    }
}

impl ValidInput {
    /// The adapter that validated it.
    pub fn adapter(&self) -> &str {
        &self.adapter
    }
}

/// An adapter as the registry, the API and the runner hold it.
#[async_trait]
pub trait DynAdapter: Send + Sync {
    fn meta(&self) -> &AdapterMeta;
    fn input_schema(&self) -> Value;
    fn validate_input(&self, raw: &Value) -> Result<ValidInput, Vec<InputError>>;
    /// False for an input another adapter validated.
    fn noisy(&self, input: &ValidInput) -> bool;
    fn browser_of(&self, input: &ValidInput) -> Option<String>;
    /// [`AdapterInput::dump`]; None for an input another adapter validated.
    fn dump_input(&self, input: &ValidInput) -> Option<Value>;
    /// An input another adapter validated is `InvalidInput`.
    async fn run(&self, ctx: &dyn RunContext, input: ValidInput) -> Result<RunSummary, AdapterError>;
    async fn healthcheck(&self, ctx: &dyn RunContext) -> Health;
}

fn own<'a, A: Adapter>(adapter: &A, input: &'a ValidInput) -> Option<&'a A::Input> {
    if input.adapter != Adapter::meta(adapter).name {
        return None;
    }
    input.value.downcast_ref::<A::Input>()
}

#[async_trait]
impl<A: Adapter> DynAdapter for A {
    fn meta(&self) -> &AdapterMeta {
        Adapter::meta(self)
    }

    fn input_schema(&self) -> Value {
        A::Input::json_schema()
    }

    fn validate_input(&self, raw: &Value) -> Result<ValidInput, Vec<InputError>> {
        let input = A::Input::validate(raw)?;
        Ok(ValidInput { adapter: Adapter::meta(self).name.clone(), value: Box::new(input) })
    }

    fn noisy(&self, input: &ValidInput) -> bool {
        own(self, input).is_some_and(|i| Adapter::noisy(self, i))
    }

    fn browser_of(&self, input: &ValidInput) -> Option<String> {
        own(self, input).and_then(|i| Adapter::browser_of(self, i))
    }

    fn dump_input(&self, input: &ValidInput) -> Option<Value> {
        own(self, input).and_then(AdapterInput::dump)
    }

    async fn run(&self, ctx: &dyn RunContext, input: ValidInput) -> Result<RunSummary, AdapterError> {
        let name = Adapter::meta(self).name.clone();
        if input.adapter != name {
            return Err(AdapterError::invalid_input(format!(
                "input validated by {}, not {name}",
                input.adapter
            )));
        }
        match input.value.downcast::<A::Input>() {
            Ok(input) => Adapter::run(self, ctx, *input).await,
            Err(_) => Err(AdapterError::invalid_input(format!("input is not {name}'s"))),
        }
    }

    async fn healthcheck(&self, ctx: &dyn RunContext) -> Health {
        Adapter::healthcheck(self, ctx).await
    }
}
