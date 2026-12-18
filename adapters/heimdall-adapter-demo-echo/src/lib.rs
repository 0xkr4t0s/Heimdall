//! `demo_echo`: the reference adapter (M0.10, card A1). Port of `backend/heimdall/adapters/demo_echo/`.
//!
//! It shows every part of the contract (04 §3): a typed input checked as pydantic checks it, progress,
//! results, evidence capture, cancellation checks, typed errors and the human hand-off. It makes no
//! network calls. Copy this crate to start a new adapter: `adapter.toml` beside `Cargo.toml`, pure
//! parsing in `parse.rs`, the run in `lib.rs`, the Python tests redone in `tests/adapter.rs` and the
//! parity fixtures the Python code wrote read by `tests/parity.rs`.

pub mod parse;

use std::sync::LazyLock;
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::context::CaptureOptions;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, ErrorClass, InputError, RunContext, RunSummary,
    emit_result,
};
use heimdall_geoint_types::lax;
use serde_json::{Map, Value, json};

pub use parse::{EchoResult, echo_lines};

/// The manifest, as the reference's `adapter.toml` (a copy of it; the catalogue's parity test
/// checks it against the reference's).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("demo_echo's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> DemoEcho {
    DemoEcho
}

/// The error classes `fail_with` may name, in the reference's `Literal` order.
pub const FAILS: [ErrorClass; 5] = [
    ErrorClass::RateLimited,
    ErrorClass::SourceUnavailable,
    ErrorClass::Timeout,
    ErrorClass::Blocked,
    ErrorClass::ParseError,
];

const FAIL_WITH_MSG: &str =
    "Input should be 'RateLimited', 'SourceUnavailable', 'Timeout', 'Blocked' or 'ParseError'";

/// The job input (`EchoInput`). The last four fields are test switches: make the run fail with a
/// typed error, hang, or ask for a human.
#[derive(Debug, Clone, PartialEq)]
pub struct EchoInput {
    /// 1 to 2000 characters.
    pub message: String,
    /// 1 to 50, default 3.
    pub steps: i64,
    /// 0 to 10 seconds, default 0.2.
    pub delay_s: f64,
    pub fail_with: Option<ErrorClass>,
    pub fail_after_step: i64,
    pub hang: bool,
    pub ask_human: bool,
}

impl Default for EchoInput {
    /// The defaults, with an empty message (which the input check refuses).
    fn default() -> Self {
        Self {
            message: String::new(),
            steps: 3,
            delay_s: 0.2,
            fail_with: None,
            fail_after_step: 0,
            hang: false,
            ask_human: false,
        }
    }
}

impl EchoInput {
    /// An input with the defaults and this message.
    pub fn new(message: &str) -> Self {
        Self { message: message.to_owned(), ..Self::default() }
    }
}

/// Reads one field with `read`, or takes `default` when it is missing; an error goes in `errors`.
fn field<T>(
    object: &Map<String, Value>,
    name: &str,
    default: T,
    errors: &mut Vec<InputError>,
    read: impl FnOnce(&Value) -> Result<T, String>,
) -> T
where
    T: Clone,
{
    match object.get(name) {
        None => default,
        Some(value) => read(value).unwrap_or_else(|msg| {
            errors.push(InputError::at(name, msg));
            default
        }),
    }
}

fn read_message(value: &Value) -> Result<String, String> {
    let Value::String(text) = value else {
        return Err("Input should be a valid string".to_owned());
    };
    // Python counts characters (code points).
    match text.chars().count() {
        0 => Err("String should have at least 1 character".to_owned()),
        n if n > 2000 => Err("String should have at most 2000 characters".to_owned()),
        _ => Ok(text.clone()),
    }
}

fn read_steps(value: &Value) -> Result<i64, String> {
    match lax::int(value)? {
        n if n < 1 => Err("Input should be greater than or equal to 1".to_owned()),
        n if n > 50 => Err("Input should be less than or equal to 50".to_owned()),
        n => Ok(n),
    }
}

fn read_delay(value: &Value) -> Result<f64, String> {
    let f = lax::float(value)?;
    // pydantic checks `le` before `ge`, so NaN fails the first.
    if f.is_nan() || f > 10.0 {
        return Err("Input should be less than or equal to 10".to_owned());
    }
    if f < 0.0 {
        return Err("Input should be greater than or equal to 0".to_owned());
    }
    Ok(f)
}

/// A bool field. `lax::boolean` names every number it can't read "unable to interpret input";
/// pydantic says that only for a number it can read as an integer, and "Input should be a valid
/// boolean" for a float with a fraction or beyond an i64.
fn read_bool(value: &Value) -> Result<bool, String> {
    if let Value::Number(n) = value {
        let integral = if n.is_f64() {
            let f = n.as_f64().unwrap_or(f64::NAN);
            // pydantic takes a whole float strictly inside i64's range (-2^63 itself is not).
            f.fract() == 0.0 && f > -9_223_372_036_854_775_808.0 && f < 9_223_372_036_854_775_808.0
        } else {
            // An integer from 2^63 up to u64's top is beyond an i64 for pydantic too.
            n.as_i64().is_some()
        };
        if !integral {
            return Err("Input should be a valid boolean".to_owned());
        }
    }
    lax::boolean(value)
}

fn read_fail_with(value: &Value) -> Result<Option<ErrorClass>, String> {
    match value {
        Value::Null => Ok(None),
        Value::String(name) => FAILS
            .iter()
            .find(|class| class.as_str() == name)
            .map(|class| Some(*class))
            .ok_or_else(|| FAIL_WITH_MSG.to_owned()),
        _ => Err(FAIL_WITH_MSG.to_owned()),
    }
}

impl AdapterInput for EchoInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of EchoInput",
            )]);
        };
        let mut errors = Vec::new();
        let message = match object.get("message") {
            None => {
                errors.push(InputError::at("message", "Field required"));
                String::new()
            }
            Some(value) => read_message(value).unwrap_or_else(|msg| {
                errors.push(InputError::at("message", msg));
                String::new()
            }),
        };
        let input = EchoInput {
            message,
            steps: field(object, "steps", 3, &mut errors, read_steps),
            delay_s: field(object, "delay_s", 0.2, &mut errors, read_delay),
            fail_with: field(object, "fail_with", None, &mut errors, read_fail_with),
            fail_after_step: field(object, "fail_after_step", 0, &mut errors, lax::int),
            hang: field(object, "hang", false, &mut errors, read_bool),
            ask_human: field(object, "ask_human", false, &mut errors, read_bool),
        };
        if errors.is_empty() { Ok(input) } else { Err(errors) }
    }

    /// `model_dump(mode="json")`: every field, defaults filled in, `delay_s` as a float.
    fn dump(&self) -> Option<Value> {
        Some(json!({
            "message": self.message,
            "steps": self.steps,
            "delay_s": self.delay_s,
            "fail_with": self.fail_with.map(ErrorClass::as_str),
            "fail_after_step": self.fail_after_step,
            "hang": self.hang,
            "ask_human": self.ask_human,
        }))
    }

    fn json_schema() -> Value {
        json!({
            "properties": {
                "message": {"maxLength": 2000, "minLength": 1, "title": "Message", "type": "string"},
                "steps": {"default": 3, "maximum": 50, "minimum": 1, "title": "Steps", "type": "integer"},
                "delay_s": {"default": 0.2, "maximum": 10, "minimum": 0, "title": "Delay S", "type": "number"},
                "fail_with": {
                    "anyOf": [
                        {"enum": FAILS.map(ErrorClass::as_str), "type": "string"},
                        {"type": "null"},
                    ],
                    "default": null,
                    "title": "Fail With",
                },
                "fail_after_step": {"default": 0, "title": "Fail After Step", "type": "integer"},
                "hang": {"default": false, "title": "Hang", "type": "boolean"},
                "ask_human": {"default": false, "title": "Ask Human", "type": "boolean"},
            },
            "required": ["message"],
            "title": "EchoInput",
            "type": "object",
        })
    }
}

/// Python's `str(value)` for a config value (`str(ctx.config.get("prefix", "echo"))`).
pub fn py_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => py_repr(other),
    }
}

/// Python's `repr(value)` for a JSON value as Python holds it.
fn py_repr(value: &Value) -> String {
    match value {
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Number(n) if n.is_f64() => {
            heimdall_core::canonical::py_float_repr(n.as_f64().unwrap_or(f64::NAN))
        }
        Value::Number(n) => n.to_string(),
        Value::String(text) => heimdall_adapter_sdk::pystr::repr(text),
        Value::Array(items) => format!("[{}]", items.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(map) => format!(
            "{{{}}}",
            map.iter()
                .map(|(k, v)| format!("{}: {}", heimdall_adapter_sdk::pystr::repr(k), py_repr(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// The adapter.
#[derive(Debug, Clone, Copy, Default)]
pub struct DemoEcho;

#[async_trait]
impl Adapter for DemoEcho {
    type Input = EchoInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: EchoInput) -> Result<RunSummary, AdapterError> {
        let prefix = ctx.config().get("prefix").map_or_else(|| "echo".to_owned(), py_str);
        let lines = echo_lines(&input.message, input.steps, &prefix);
        if lines.is_empty() {
            return Err(AdapterError::invalid_input("nothing to echo"));
        }
        ctx.rate().acquire().await?;
        let options = CaptureOptions {
            mime: Some("text/plain".to_owned()),
            origin: Some("api".to_owned()),
            original_name: Some("message.txt".to_owned()),
            ..CaptureOptions::default()
        };
        ctx.capture(input.message.as_bytes().into(), options).await?;
        if input.ask_human {
            ctx.needs_human("demo hand-off: select Resume to continue", 60).await?;
        }
        for line in &lines {
            if ctx.cancelled().is_set() {
                break;
            }
            if let Some(class) = input.fail_with
                && line.step > input.fail_after_step
            {
                return Err(AdapterError::new(class, format!("demo failure at step {}", line.step)));
            }
            emit_result(ctx, line).await?;
            #[allow(clippy::cast_precision_loss)] // steps are at most 50
            let pct = (100 * line.step) as f64 / line.total as f64;
            ctx.progress(pct, &line.text).await?;
            // `asyncio.sleep(delay_s)`: 0 still yields once.
            if input.delay_s > 0.0 {
                tokio::time::sleep(Duration::from_secs_f64(input.delay_s)).await;
            } else {
                tokio::task::yield_now().await;
            }
        }
        if input.hang {
            // Only cancellation or the run timeout ends this.
            ctx.cancelled().wait().await;
        }
        let n = i64::try_from(lines.len()).unwrap_or(i64::MAX);
        Ok(RunSummary { message: format!("echoed {n} lines"), results: n, evidence: 1, tool_version: None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_reads() {
        assert_eq!(Adapter::meta(&adapter()).name, "demo_echo");
    }

    #[test]
    fn py_str_matches_python_for_scalars() {
        assert_eq!(py_str(&json!("x")), "x");
        assert_eq!(py_str(&json!(true)), "True");
        assert_eq!(py_str(&json!(null)), "None");
        assert_eq!(py_str(&json!(1e16)), "1e+16");
        assert_eq!(py_str(&json!(["a", 1])), "['a', 1]");
    }
}
