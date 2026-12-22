//! An adapter's manifest, `adapter.toml` (04 §4): port of `AdapterMeta` and `load_meta` in
//! `adapters/base.py`.
//!
//! The file is read as pydantic reads the dict `tomllib` makes of it, in lax mode: a float field
//! takes `1`, `"1.5"` and `true`, an int field takes `2.0` and `"2"`, a bool field takes `"yes"`
//! and `1`, a string field takes only a string, unknown keys are ignored, and a sub-table that is
//! missing gets its defaults. `tests/parity.rs` checks this against what pydantic accepts and dumps
//! for every `adapter.toml` of the reference and mutations of them.

use std::collections::BTreeMap;

use heimdall_egress::RateLimit;
use heimdall_geoint_types::lax;
use serde::Serialize;
use serde_json::{Map, Value};

/// How an adapter reaches its source, which decides its queue (04 §1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AdapterKind {
    Api,
    Tool,
    Browser,
    Collector,
    Ai,
}

impl AdapterKind {
    pub const ALL: [AdapterKind; 5] =
        [AdapterKind::Api, AdapterKind::Tool, AdapterKind::Browser, AdapterKind::Collector, AdapterKind::Ai];

    pub const fn as_str(self) -> &'static str {
        match self {
            AdapterKind::Api => "api",
            AdapterKind::Tool => "tool",
            AdapterKind::Browser => "browser",
            AdapterKind::Collector => "collector",
            AdapterKind::Ai => "ai",
        }
    }

    /// The queue a kind runs on unless the manifest names another (`QUEUES`).
    pub const fn default_queue(self) -> &'static str {
        match self {
            AdapterKind::Api | AdapterKind::Tool => "default",
            AdapterKind::Browser => "browser",
            AdapterKind::Ai => "ai",
            AdapterKind::Collector => "collector",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == text)
    }
}

/// `[rate_limit]`: the token bucket of the adapter's `source_key` and its concurrent runs.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RateLimitMeta {
    pub rate: f64,
    pub per_seconds: f64,
    pub burst: i64,
    pub concurrency: i64,
}

impl Default for RateLimitMeta {
    fn default() -> Self {
        Self { rate: 1.0, per_seconds: 1.0, burst: 1, concurrency: 1 }
    }
}

impl RateLimitMeta {
    /// The bucket for `heimdall-egress`. A burst below zero (which the reference accepts) is 0.
    pub fn limit(&self) -> RateLimit {
        RateLimit {
            rate: self.rate,
            per_seconds: self.per_seconds,
            burst: u32::try_from(self.burst).unwrap_or(0),
        }
    }
}

/// `[timeouts]`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TimeoutsMeta {
    /// NFR-003: 120 s for API adapters; browser adapters set 300.
    pub run_s: f64,
}

impl Default for TimeoutsMeta {
    fn default() -> Self {
        Self { run_s: 120.0 }
    }
}

/// `[egress]`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EgressMeta {
    pub default_route: String,
}

impl Default for EgressMeta {
    fn default() -> Self {
        Self { default_route: "vpn".to_owned() }
    }
}

/// `[retry]`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RetryMeta {
    pub max_attempts: i64,
    pub on: Vec<String>,
}

impl Default for RetryMeta {
    fn default() -> Self {
        Self {
            max_attempts: 1,
            on: vec!["RateLimited".to_owned(), "SourceUnavailable".to_owned(), "Timeout".to_owned()],
        }
    }
}

/// The manifest. Serialises as `AdapterMeta.model_dump(mode="json")`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AdapterMeta {
    pub name: String,
    pub version: String,
    pub kind: AdapterKind,
    pub title: String,
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    /// Pivots (GRAPH-007): input kind (`Url`, `Image`, `Video`, `Audio`, `Evidence` or a schema
    /// name) to the input field that takes the entity's value. Adapters without it offer none.
    pub pivot: BTreeMap<String, String>,
    pub source_key: String,
    pub enabled_by_default: bool,
    pub requires: Vec<String>,
    /// Another adapter whose `HEIMDALL_ADAPTER__<NAME>__<KEY>` variables this one reads too, under its
    /// own: for two adapters on one account, so that a key is set once.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_from: Option<String>,
    /// Overrides the kind's queue, e.g. `media` for heavy tool adapters.
    pub queue: Option<String>,
    pub rate_limit: RateLimitMeta,
    pub timeouts: TimeoutsMeta,
    pub egress: EgressMeta,
    pub retry: RetryMeta,
    /// Defaults for `HEIMDALL_ADAPTER__<NAME>__<KEY>` (02 §7).
    pub config: Map<String, Value>,
}

/// Why a manifest was refused: one line per field, `loc: message`, as pydantic lists them.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid adapter.toml: {}", .0.join("; "))]
pub struct MetaError(pub Vec<String>);

impl AdapterMeta {
    /// `queue_name`: the manifest's queue, else (also when it is empty) the kind's.
    pub fn queue_name(&self) -> &str {
        self.queue.as_deref().filter(|q| !q.is_empty()).unwrap_or(self.kind.default_queue())
    }

    /// Reads `adapter.toml`. An adapter crate calls it on `include_str!("../adapter.toml")`.
    pub fn from_toml(text: &str) -> Result<Self, MetaError> {
        let table: toml::Table =
            text.parse().map_err(|e: toml::de::Error| MetaError(vec![e.message().to_owned()]))?;
        Self::from_table(&table)
    }

    /// Validates the table `tomllib` would hand to pydantic.
    pub fn from_table(table: &toml::Table) -> Result<Self, MetaError> {
        let mut v = Check::default();
        let name = v.required(table, "name", string);
        let version = v.required(table, "version", string);
        let kind = v.required(table, "kind", kind);
        let title = v.required(table, "title", string);
        let inputs = v.optional(table, "inputs", strings).unwrap_or_default();
        let outputs = v.optional(table, "outputs", strings).unwrap_or_default();
        let pivot = v.optional(table, "pivot", string_map).unwrap_or_default();
        let source_key = v.required(table, "source_key", string);
        let enabled_by_default = v.optional(table, "enabled_by_default", boolean).unwrap_or(true);
        let requires = v.optional(table, "requires", strings).unwrap_or_default();
        let config_from = v.optional(table, "config_from", string);
        let queue = v.optional(table, "queue", string);
        let rate_limit = v.section(table, "rate_limit", |v, t| {
            let d = RateLimitMeta::default();
            RateLimitMeta {
                rate: v.optional(t, "rate", float).unwrap_or(d.rate),
                per_seconds: v.optional(t, "per_seconds", float).unwrap_or(d.per_seconds),
                burst: v.optional(t, "burst", int).unwrap_or(d.burst),
                concurrency: v.optional(t, "concurrency", int).unwrap_or(d.concurrency),
            }
        });
        let timeouts = v.section(table, "timeouts", |v, t| TimeoutsMeta {
            run_s: v.optional(t, "run_s", float).unwrap_or(TimeoutsMeta::default().run_s),
        });
        let egress = v.section(table, "egress", |v, t| EgressMeta {
            default_route: v
                .optional(t, "default_route", string)
                .unwrap_or_else(|| EgressMeta::default().default_route),
        });
        let retry = v.section(table, "retry", |v, t| {
            let d = RetryMeta::default();
            RetryMeta {
                max_attempts: v.optional(t, "max_attempts", int).unwrap_or(d.max_attempts),
                on: v.optional(t, "on", strings).unwrap_or(d.on),
            }
        });
        let config = v.optional(table, "config", any_map).unwrap_or_default();
        match (name, version, kind, title, source_key) {
            (Some(name), Some(version), Some(kind), Some(title), Some(source_key)) if v.errors.is_empty() => {
                Ok(Self {
                    name,
                    version,
                    kind,
                    title,
                    inputs,
                    outputs,
                    pivot,
                    source_key,
                    enabled_by_default,
                    requires,
                    config_from,
                    queue,
                    rate_limit: rate_limit.unwrap_or_default(),
                    timeouts: timeouts.unwrap_or_default(),
                    egress: egress.unwrap_or_default(),
                    retry: retry.unwrap_or_default(),
                    config,
                })
            }
            _ => Err(MetaError(v.errors)),
        }
    }
}

// ---------- pydantic's lax reading of tomllib's values ----------

#[derive(Default)]
struct Check {
    prefix: Vec<String>,
    errors: Vec<String>,
}

type Reader<T> = fn(&toml::Value) -> Result<T, String>;

impl Check {
    fn fail(&mut self, key: &str, message: String) {
        let mut loc = self.prefix.clone();
        loc.push(key.to_owned());
        self.errors.push(format!("{}: {message}", loc.join(".")));
    }

    fn required<T>(&mut self, table: &toml::Table, key: &str, read: Reader<T>) -> Option<T> {
        match table.get(key) {
            None => {
                self.fail(key, "Field required".to_owned());
                None
            }
            Some(value) => self.read(key, value, read),
        }
    }

    fn optional<T>(&mut self, table: &toml::Table, key: &str, read: Reader<T>) -> Option<T> {
        table.get(key).and_then(|value| self.read(key, value, read))
    }

    fn read<T>(&mut self, key: &str, value: &toml::Value, read: Reader<T>) -> Option<T> {
        match read(value) {
            Ok(v) => Some(v),
            Err(message) => {
                self.fail(key, message);
                None
            }
        }
    }

    /// A nested model: a table, or its defaults when the key is missing.
    fn section<T>(
        &mut self,
        table: &toml::Table,
        key: &str,
        build: impl FnOnce(&mut Check, &toml::Table) -> T,
    ) -> Option<T> {
        match table.get(key) {
            None => None,
            Some(toml::Value::Table(t)) => {
                self.prefix.push(key.to_owned());
                let before = self.errors.len();
                let built = build(self, t);
                self.prefix.pop();
                (self.errors.len() == before).then_some(built)
            }
            Some(_) => {
                self.fail(key, "Input should be a valid dictionary or instance of the model".to_owned());
                None
            }
        }
    }
}

/// A scalar as pydantic's lax readers see it: the JSON value `tomllib`'s value would be. Dates and
/// times are datetime objects in Python, which no scalar reader here takes; NaN and infinities have
/// no JSON form and are handled by the float reader itself.
fn scalar(value: &toml::Value) -> Option<Value> {
    match value {
        toml::Value::String(s) => Some(Value::String(s.clone())),
        toml::Value::Integer(i) => Some(Value::from(*i)),
        toml::Value::Float(f) => serde_json::Number::from_f64(*f).map(Value::Number),
        toml::Value::Boolean(b) => Some(Value::Bool(*b)),
        _ => None,
    }
}

fn string(value: &toml::Value) -> Result<String, String> {
    match value {
        toml::Value::String(s) => Ok(s.clone()),
        _ => Err("Input should be a valid string".to_owned()),
    }
}

fn kind(value: &toml::Value) -> Result<AdapterKind, String> {
    let err = || "Input should be 'api', 'tool', 'browser', 'collector' or 'ai'".to_owned();
    match value {
        toml::Value::String(s) => AdapterKind::parse(s).ok_or_else(err),
        _ => Err(err()),
    }
}

fn strings(value: &toml::Value) -> Result<Vec<String>, String> {
    match value {
        toml::Value::Array(items) => items.iter().map(string).collect(),
        _ => Err("Input should be a valid list".to_owned()),
    }
}

fn string_map(value: &toml::Value) -> Result<BTreeMap<String, String>, String> {
    match value {
        toml::Value::Table(t) => t.iter().map(|(k, v)| Ok((k.clone(), string(v)?))).collect(),
        _ => Err("Input should be a valid dictionary".to_owned()),
    }
}

fn any_map(value: &toml::Value) -> Result<Map<String, Value>, String> {
    match value {
        toml::Value::Table(t) => t.iter().map(|(k, v)| Ok((k.clone(), to_json(v)?))).collect(),
        _ => Err("Input should be a valid dictionary".to_owned()),
    }
}

/// A `[config]` value. The reference keeps dates, times, NaN and infinities as Python objects and
/// fails later, when the registry hashes the config; here they are refused with the manifest.
fn to_json(value: &toml::Value) -> Result<Value, String> {
    Ok(match value {
        toml::Value::Array(items) => Value::Array(items.iter().map(to_json).collect::<Result<_, _>>()?),
        toml::Value::Table(t) => {
            Value::Object(t.iter().map(|(k, v)| Ok((k.clone(), to_json(v)?))).collect::<Result<_, String>>()?)
        }
        toml::Value::Datetime(_) => {
            return Err("dates and times can't be hashed into the config hash".to_owned());
        }
        other => {
            scalar(other).ok_or_else(|| "NaN and infinity can't be hashed into the config hash".to_owned())?
        }
    })
}

fn float(value: &toml::Value) -> Result<f64, String> {
    match value {
        toml::Value::Float(f) if !f.is_finite() => Ok(*f),
        other => lax::float(&scalar(other).unwrap_or(Value::Null)),
    }
}

fn int(value: &toml::Value) -> Result<i64, String> {
    match value {
        toml::Value::Float(f) if !f.is_finite() => Err("Input should be a finite number".to_owned()),
        other => lax::int(&scalar(other).unwrap_or(Value::Null)),
    }
}

fn boolean(value: &toml::Value) -> Result<bool, String> {
    match value {
        toml::Value::Float(f) if !f.is_finite() => Err("Input should be a valid boolean".to_owned()),
        other => lax::boolean(&scalar(other).unwrap_or(Value::Null)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ECHO: &str = r#"
name = "demo_echo"
version = "1.0.0"
kind = "api"
title = "Echo"
source_key = "demo"
"#;

    #[test]
    fn a_minimal_manifest_gets_the_reference_defaults() {
        let meta = AdapterMeta::from_toml(ECHO).unwrap();
        assert_eq!(meta.queue_name(), "default");
        assert_eq!(meta.timeouts.run_s, 120.0);
        assert_eq!(meta.egress.default_route, "vpn");
        assert_eq!(meta.retry.on, ["RateLimited", "SourceUnavailable", "Timeout"]);
        assert!(meta.enabled_by_default);
        assert_eq!(meta.rate_limit.limit(), RateLimit { rate: 1.0, per_seconds: 1.0, burst: 1 });
    }

    #[test]
    fn lax_numbers_and_a_queue_override() {
        let text = format!(
            "{ECHO}queue = \"media\"\nenabled_by_default = \"no\"\n[rate_limit]\nrate = \"2.5\"\nburst = 3.0\n"
        );
        let meta = AdapterMeta::from_toml(&text).unwrap();
        assert_eq!(meta.queue_name(), "media");
        assert!(!meta.enabled_by_default);
        assert_eq!(meta.rate_limit.rate, 2.5);
        assert_eq!(meta.rate_limit.burst, 3);
    }

    #[test]
    fn refusals_name_the_field() {
        let err = AdapterMeta::from_toml("name = 1\nkind = \"x\"\n[timeouts]\nrun_s = \"soon\"").unwrap_err();
        let text = err.to_string();
        for needle in [
            "name: Input should be a valid string",
            "kind: Input should be",
            "version: Field required",
            "timeouts.run_s",
        ] {
            assert!(text.contains(needle), "{text}");
        }
    }
}
