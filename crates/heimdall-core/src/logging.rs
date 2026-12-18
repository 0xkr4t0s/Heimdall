//! JSON logs with secret redaction (02 §7, 06 §7, NFR-006, NFR-008).
//!
//! Every crate logs through `tracing`. This layer writes one JSON object per event with the keys the
//! Python backend wrote: `event` (the message), `level`, `timestamp` (ISO 8601, UTC), then the
//! fields of the spans the event is in (`job_id`, `run_id`, `adapter`, ...) and its own fields. A
//! field whose name looks like a secret is written as [`REDACTED`], whatever it holds.

use std::fmt;
use std::io::{self, Write};
use std::sync::{LazyLock, Mutex};

use regex::Regex;
use serde_json::{Map, Value};
use time::OffsetDateTime;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
use tracing_subscriber::registry::{LookupSpan, Registry};

use crate::secret::REDACTED;

/// Field names that are never logged with their value.
static SECRET_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)pass(word)?|secret|token|api[_-]?key|authorization|cookie|totp|session")
        .unwrap_or_else(|err| unreachable!("the pattern is a constant: {err}"))
});

/// Whether a field of this name is written as [`REDACTED`].
pub fn is_secret_key(key: &str) -> bool {
    SECRET_KEY.is_match(key)
}

/// A copy of `value` that is safe to log: every entry of an object whose key looks like a secret
/// is replaced, at any depth. With `key`, the value itself is replaced when that key looks like one.
pub fn redact(value: &Value, key: Option<&str>) -> Value {
    if key.is_some_and(is_secret_key) {
        return Value::String(REDACTED.to_owned());
    }
    match value {
        Value::Object(map) => {
            Value::Object(map.iter().map(|(k, v)| (k.clone(), redact(v, Some(k)))).collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(|item| redact(item, None)).collect()),
        other => other.clone(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LoggingError {
    #[error("unknown log level; use DEBUG, INFO, WARNING, ERROR or CRITICAL")]
    UnknownLevel,
    #[error("logging is already set up in this process")]
    AlreadySetUp,
}

/// The level for a `HEIMDALL_LOG_LEVEL` name, in any case. The Python names are kept: `WARNING`
/// and `CRITICAL` work, and `CRITICAL` logs errors only.
pub fn parse_level(name: &str) -> Result<Level, LoggingError> {
    match name.trim().to_ascii_uppercase().as_str() {
        "TRACE" | "NOTSET" => Ok(Level::TRACE),
        "DEBUG" => Ok(Level::DEBUG),
        "INFO" => Ok(Level::INFO),
        "WARNING" | "WARN" => Ok(Level::WARN),
        "ERROR" | "CRITICAL" | "FATAL" => Ok(Level::ERROR),
        _ => Err(LoggingError::UnknownLevel),
    }
}

fn level_name(level: &Level) -> &'static str {
    match *level {
        Level::ERROR => "error",
        Level::WARN => "warning",
        Level::INFO => "info",
        Level::DEBUG => "debug",
        Level::TRACE => "trace",
    }
}

/// `2026-10-03T12:00:00.000123Z`
fn timestamp(at: OffsetDateTime) -> String {
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:06}Z",
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second(),
        at.microsecond()
    )
}

/// Sets up logging for the process: JSON lines on stdout, or plain lines when `json` is false.
pub fn init(level: &str, json: bool) -> Result<(), LoggingError> {
    let subscriber = subscriber(parse_level(level)?, json, io::stdout());
    tracing::subscriber::set_global_default(subscriber).map_err(|_| LoggingError::AlreadySetUp)
}

/// The subscriber [`init`] installs, writing to `writer`. Tests and tools that capture their logs
/// use it with `tracing::subscriber::with_default`.
pub fn subscriber<W>(level: Level, json: bool, writer: W) -> impl Subscriber + Send + Sync
where
    W: Write + Send + 'static,
{
    Registry::default().with(LogLayer { level, json, writer: Mutex::new(Box::new(writer)) })
}

struct LogLayer {
    level: Level,
    json: bool,
    writer: Mutex<Box<dyn Write + Send>>,
}

/// The fields of one span, kept with the span.
struct SpanFields(Map<String, Value>);

struct Fields<'a>(&'a mut Map<String, Value>);

impl Fields<'_> {
    fn put(&mut self, field: &Field, value: Value) {
        // tracing calls an event's text `message`; the log calls it `event`. It is never redacted.
        let (key, value) = match field.name() {
            "message" => ("event", value),
            name if is_secret_key(name) => (name, Value::String(REDACTED.to_owned())),
            name => (name, value),
        };
        self.0.insert(key.to_owned(), value);
    }
}

impl Visit for Fields<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.put(field, Value::String(format!("{value:?}")));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.put(field, Value::String(value.to_owned()));
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.put(field, Value::Bool(value));
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.put(field, Value::from(value));
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.put(field, Value::from(value));
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        self.put(field, Value::from(value));
    }

    fn record_error(&mut self, field: &Field, value: &(dyn std::error::Error + 'static)) {
        // The error and what caused it, on one line.
        let mut text = value.to_string();
        let mut source = value.source();
        while let Some(cause) = source {
            text.push_str(": ");
            text.push_str(&cause.to_string());
            source = cause.source();
        }
        self.put(field, Value::String(text));
    }
}

impl LogLayer {
    fn write(&self, entry: &Map<String, Value>) {
        let line = if self.json { json_line(entry) } else { console_line(entry) };
        // A log line that can't be written must not take the process down.
        if let Ok(mut writer) = self.writer.lock() {
            let _ = writer.write_all(line.as_bytes());
            let _ = writer.flush();
        }
    }
}

fn json_line(entry: &Map<String, Value>) -> String {
    let mut line = serde_json::to_string(entry).unwrap_or_else(|_| "{}".to_owned());
    line.push('\n');
    line
}

fn console_line(entry: &Map<String, Value>) -> String {
    let text = |key: &str| entry.get(key).and_then(Value::as_str).unwrap_or_default();
    let mut line = format!("{} [{:<7}] {}", text("timestamp"), text("level"), text("event"));
    for (key, value) in entry {
        if !matches!(key.as_str(), "timestamp" | "level" | "event") {
            match value {
                Value::String(value) => line.push_str(&format!(" {key}={value}")),
                value => line.push_str(&format!(" {key}={value}")),
            }
        }
    }
    line.push('\n');
    line
}

impl<S> Layer<S> for LogLayer
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn enabled(&self, metadata: &Metadata<'_>, _ctx: Context<'_, S>) -> bool {
        metadata.level() <= &self.level
    }

    fn max_level_hint(&self) -> Option<tracing::level_filters::LevelFilter> {
        Some(self.level.into())
    }

    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else { return };
        let mut fields = Map::new();
        attrs.record(&mut Fields(&mut fields));
        span.extensions_mut().insert(SpanFields(fields));
    }

    fn on_record(&self, id: &Id, values: &Record<'_>, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else { return };
        let mut extensions = span.extensions_mut();
        if let Some(SpanFields(fields)) = extensions.get_mut::<SpanFields>() {
            values.record(&mut Fields(fields));
        }
    }

    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        let mut entry = Map::new();
        if let Some(scope) = ctx.event_scope(event) {
            for span in scope.from_root() {
                if let Some(SpanFields(fields)) = span.extensions().get::<SpanFields>() {
                    entry.extend(fields.clone());
                }
            }
        }
        event.record(&mut Fields(&mut entry));
        entry.entry("event").or_insert_with(|| Value::String(String::new()));
        entry.insert("level".to_owned(), Value::String(level_name(event.metadata().level()).to_owned()));
        entry.insert("timestamp".to_owned(), Value::String(timestamp(OffsetDateTime::now_utc())));
        entry.insert("target".to_owned(), Value::String(event.metadata().target().to_owned()));
        self.write(&entry);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::secret::Secret;

    /// A writer the test can read back.
    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);

    impl Write for Captured {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Captured {
        fn text(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }

        fn lines(&self) -> Vec<Value> {
            self.text().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
        }
    }

    fn capture(level: &str, json: bool, body: impl FnOnce()) -> Captured {
        let captured = Captured::default();
        let subscriber = subscriber(parse_level(level).unwrap(), json, captured.clone());
        tracing::subscriber::with_default(subscriber, body);
        captured
    }

    #[test]
    fn nfr008_logging_never_prints_secrets() {
        let captured = capture("INFO", true, || {
            let api_key = Secret::new("hunter2");
            tracing::info!(
                password = "hunter2",
                nested_token = "hunter2",
                api_key = "hunter2",
                Authorization = "Bearer hunter2",
                key_as_secret = ?api_key,
                shown = %api_key,
                user = "ana",
                "login"
            );
        });
        let text = captured.text();
        assert!(!text.contains("hunter2"), "{text}");
        let line = &captured.lines()[0];
        assert_eq!(line["event"], "login");
        assert_eq!(line["user"], "ana");
        assert_eq!(line["password"], REDACTED);
        assert_eq!(line["nested_token"], REDACTED);
        assert_eq!(line["shown"], REDACTED);
    }

    #[test]
    fn nfr006_a_line_carries_event_level_timestamp_and_span_ids() {
        let captured = capture("DEBUG", true, || {
            let job = tracing::info_span!("job", job_id = "01JOB", run_id = tracing::field::Empty);
            let _job = job.enter();
            job.record("run_id", "01RUN");
            let adapter =
                tracing::info_span!("adapter", adapter = "geo_overpass", session_cookie = "hunter2");
            let _adapter = adapter.enter();
            tracing::warn!(attempt = 2, ratio = 0.5, ok = false, "retrying");
        });
        let line = &captured.lines()[0];
        assert_eq!(line["event"], "retrying");
        assert_eq!(line["level"], "warning");
        assert_eq!(line["job_id"], "01JOB");
        assert_eq!(line["run_id"], "01RUN");
        assert_eq!(line["adapter"], "geo_overpass");
        assert_eq!(line["session_cookie"], REDACTED);
        assert_eq!((&line["attempt"], &line["ratio"], &line["ok"]), (&json!(2), &json!(0.5), &json!(false)));
        let timestamp = line["timestamp"].as_str().unwrap();
        assert_eq!(timestamp.len(), "2026-10-03T12:00:00.000123Z".len());
        assert!(timestamp.ends_with('Z'));
        assert!(crate::timeutil::parse_py_isoformat(timestamp).is_some());
    }

    #[test]
    fn the_level_filters_events() {
        let captured = capture("WARNING", true, || {
            tracing::debug!("quiet");
            tracing::info!("quiet");
            tracing::warn!("loud");
            tracing::error!("louder");
        });
        let events: Vec<Value> = captured.lines().into_iter().map(|line| line["event"].clone()).collect();
        assert_eq!(events, [json!("loud"), json!("louder")]);
    }

    #[test]
    fn log_calls_follow_the_configuration_active_when_they_log() {
        fn log() {
            tracing::info!("hello");
        }
        let first = capture("INFO", true, log);
        let second = capture("ERROR", true, log);
        let third = capture("INFO", false, log);
        assert_eq!(first.lines().len(), 1);
        assert_eq!(second.text(), "");
        assert!(third.text().contains("[info   ] hello"), "{}", third.text());
    }

    #[test]
    fn an_error_is_logged_with_its_causes() {
        #[derive(Debug, thiserror::Error)]
        #[error("can't open the store")]
        struct Outer(#[source] io::Error);

        let captured = capture("INFO", true, || {
            let err = Outer(io::Error::other("disk gone"));
            tracing::error!(error = &err as &dyn std::error::Error, "failed");
        });
        assert_eq!(captured.lines()[0]["error"], "can't open the store: disk gone");
    }

    #[test]
    fn level_names_from_the_python_settings_still_work() {
        assert_eq!(parse_level("info"), Ok(Level::INFO));
        assert_eq!(parse_level("WARNING"), Ok(Level::WARN));
        assert_eq!(parse_level("Critical"), Ok(Level::ERROR));
        assert_eq!(parse_level("loud"), Err(LoggingError::UnknownLevel));
    }

    #[test]
    fn redact_replaces_secret_looking_entries_at_any_depth() {
        let value =
            json!({"user": "ana", "password": "x", "nested": {"api_key": "y", "list": [{"token": "z"}, 2]}});
        let safe = redact(&value, None);
        assert_eq!(
            safe,
            json!({"user": "ana", "password": REDACTED, "nested": {"api_key": REDACTED, "list": [{"token": REDACTED}, 2]}})
        );
        assert_eq!(redact(&json!("x"), Some("totp")), json!(REDACTED));
        assert_eq!(redact(&json!("x"), Some("name")), json!("x"));
    }
}
