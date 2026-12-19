//! `inv_username` (M3, INV-001, INV-002, card A17): where else a username has an account. Port of
//! `backend/heimdall/adapters/inv_username/`.
//!
//! Maigret (primary) and Sherlock (secondary) each check the username on hundreds of sites through
//! the run's egress route (04 §6). Their hits are merged by platform (Sherlock's site names mapped to
//! Maigret's through `platforms.json`) and become `UserAccount` entities: one statement set per tool,
//! each citing that tool's report, kept as evidence. Maigret's parsed profile fields (name, bio,
//! location, sign-up date) go on the account, and the links it found become `HdWebResult`s joined to
//! it by an `HdProfileLink`.
//!
//! Recursion (INV-002) is done here rather than by Maigret, which follows every identifier it finds
//! with no limit: each hop runs Maigret on the usernames and IDs the previous hop's profiles named, up
//! to `depth` hops and `max_identifiers` searches per run.

pub mod csv;
pub mod parse;
pub mod url;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use heimdall_adapter_sdk::context::{CaptureData, CaptureOptions, EmitOptions, Health};
use heimdall_adapter_sdk::tool_kit::{self, ToolOptions, ToolRun};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterInput, AdapterMeta, ErrorClass, InputError, RunContext, RunSummary,
    emit_result, pyfloat, pyjson, pystr, tool_env,
};
use heimdall_core::canonical::py_float_repr;
use heimdall_core::evidence::EvidenceRef;
use heimdall_ftm::Props;
use heimdall_geoint_types::lax;
use serde_json::{Map, Value, json};

pub use parse::{
    AccountHit, OrderedMap, PLATFORM_ALIASES, SiteLines, Tool, ToolUrls, check_username, clean_line, hit_key,
    maigret_hits, maigret_input_line, merge, sherlock_hits, site_line, uncaught,
};

/// The manifest, as the reference's `adapter.toml` (a copy of it; the catalogue's parity test
/// checks it against the reference's).
pub const ADAPTER_TOML: &str = include_str!("../adapter.toml");

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(ADAPTER_TOML).expect("inv_username's adapter.toml is valid")
});

/// What the catalogue holds.
pub fn adapter() -> InvUsername {
    InvUsername::default()
}

/// 03 §6: a profile Maigret parsed fields from.
pub const PARSED_CONFIDENCE: f64 = 0.8;
/// 03 §6: an enumeration hit without profile parsing.
pub const UNPARSED_CONFIDENCE: f64 = 0.6;
/// The largest Maigret report read.
pub const MAX_REPORT: usize = 32 * 1024 * 1024;

// ---------- the input ----------

/// The job input (`UsernameInput`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsernameInput {
    /// As [`check_username`] leaves it.
    pub username: String,
    /// 0 to 3 hops of recursion, default 1.
    pub depth: i64,
    /// Also run Sherlock, default true.
    pub sherlock: bool,
}

impl UsernameInput {
    pub fn new(username: &str, depth: i64, sherlock: bool) -> Self {
        Self { username: username.to_owned(), depth, sherlock }
    }
}

fn read_username(value: &Value) -> Result<String, String> {
    let Value::String(text) = value else {
        return Err("Input should be a valid string".to_owned());
    };
    // pydantic counts characters (code points), and checks the length before the validator.
    if text.chars().count() > 101 {
        return Err("String should have at most 101 characters".to_owned());
    }
    check_username(text).map_err(|m| format!("Value error, {m}"))
}

fn read_depth(value: &Value) -> Result<i64, String> {
    // An integer past i64 (up to u64's top) is still an int for pydantic: too big for `le`.
    if let Value::Number(n) = value
        && n.is_u64()
        && n.as_i64().is_none()
    {
        return Err("Input should be less than or equal to 3".to_owned());
    }
    match lax::int(value)? {
        n if n > 3 => Err("Input should be less than or equal to 3".to_owned()),
        n if n < 0 => Err("Input should be greater than or equal to 0".to_owned()),
        n => Ok(n),
    }
}

/// A bool field. `lax::boolean` names every number it can't read "unable to interpret input";
/// pydantic says that only for a number it can read as an integer, and "Input should be a valid
/// boolean" for a float with a fraction or beyond an i64 (as `demo_echo` reads it).
fn read_bool(value: &Value) -> Result<bool, String> {
    if let Value::Number(n) = value {
        let integral = if n.is_f64() {
            let f = n.as_f64().unwrap_or(f64::NAN);
            lax::whole_in_i64(f)
        } else {
            n.as_i64().is_some()
        };
        if !integral {
            return Err("Input should be a valid boolean".to_owned());
        }
    }
    lax::boolean(value)
}

impl AdapterInput for UsernameInput {
    fn validate(raw: &Value) -> Result<Self, Vec<InputError>> {
        let Some(object) = raw.as_object() else {
            return Err(vec![InputError::new(
                Vec::new(),
                "Input should be a valid dictionary or instance of UsernameInput",
            )]);
        };
        let mut errors = Vec::new();
        let username = match object.get("username") {
            None => {
                errors.push(InputError::at("username", "Field required"));
                String::new()
            }
            Some(v) => read_username(v).unwrap_or_else(|m| {
                errors.push(InputError::at("username", m));
                String::new()
            }),
        };
        let depth = match object.get("depth") {
            None => 1,
            Some(v) => read_depth(v).unwrap_or_else(|m| {
                errors.push(InputError::at("depth", m));
                1
            }),
        };
        let sherlock = match object.get("sherlock") {
            None => true,
            Some(v) => read_bool(v).unwrap_or_else(|m| {
                errors.push(InputError::at("sherlock", m));
                true
            }),
        };
        if errors.is_empty() { Ok(UsernameInput { username, depth, sherlock }) } else { Err(errors) }
    }

    /// `model_dump(mode="json")`.
    fn dump(&self) -> Option<Value> {
        Some(json!({"username": self.username, "depth": self.depth, "sherlock": self.sherlock}))
    }

    fn json_schema() -> Value {
        json!({
            "properties": {
                "username": {
                    "description": "Searched as given; a leading @ is dropped",
                    "maxLength": 101,
                    "title": "Username",
                    "type": "string",
                },
                "depth": {
                    "default": 1,
                    "description": "Also search usernames and IDs found on the profiles, this many hops (0 = off)",
                    "maximum": 3,
                    "minimum": 0,
                    "title": "Recursion depth",
                    "type": "integer",
                },
                "sherlock": {"default": true, "title": "Also run Sherlock", "type": "boolean"},
            },
            "required": ["username"],
            "title": "UsernameInput",
            "type": "object",
        })
    }
}

// ---------- config, read as the reference reads it ----------

/// `str(value)` of a config value.
pub fn py_str(value: &Value) -> String {
    match value {
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Number(n) => match (n.as_i64(), n.as_u64(), n.as_f64()) {
            (Some(i), _, _) => i.to_string(),
            (_, Some(u), _) => u.to_string(),
            (_, _, Some(f)) => py_float_repr(f),
            _ => n.to_string(),
        },
        Value::String(s) => s.clone(),
        other => pyjson_of(other).py_repr(),
    }
}

/// A JSON config value as Python holds it, for `repr`.
fn pyjson_of(value: &Value) -> pyjson::PyJson {
    use pyjson::PyJson;
    match value {
        Value::Null => PyJson::Null,
        Value::Bool(b) => PyJson::Bool(*b),
        Value::Number(n) => match n.as_f64() {
            Some(f) if n.is_f64() => PyJson::Float(f),
            _ => PyJson::Int(n.to_string()),
        },
        Value::String(s) => PyJson::str(s.clone()),
        Value::Array(items) => PyJson::List(items.iter().map(pyjson_of).collect()),
        Value::Object(map) => {
            PyJson::Dict(map.iter().map(|(k, v)| (pyjson::PyStr::new(k.clone()), pyjson_of(v))).collect())
        }
    }
}

/// `int(value)` of a config value. Where Python raises, the run ends uncaught.
pub fn py_int(value: &Value) -> i128 {
    match value {
        Value::Bool(b) => i128::from(*b),
        Value::Number(n) => match (n.as_i64(), n.as_u64(), n.as_f64()) {
            (Some(i), _, _) => i128::from(i),
            (_, Some(u), _) => i128::from(u),
            (_, _, Some(f)) if f.is_finite() => f.trunc() as i128,
            _ => uncaught("OverflowError", "cannot convert float infinity to integer"),
        },
        Value::String(s) => {
            let text = pystr::strip(s);
            let (negative, digits) = match text.strip_prefix('-') {
                Some(rest) => (true, rest),
                None => (false, text.strip_prefix('+').unwrap_or(text)),
            };
            let clean: String = digits.chars().filter(|c| *c != '_').collect();
            let ok = !clean.is_empty()
                && !digits.starts_with('_')
                && !digits.ends_with('_')
                && !digits.contains("__");
            match pystr::parse_digits(&clean).filter(|_| ok) {
                Some(v) => {
                    let v = i128::from(v);
                    if negative { -v } else { v }
                }
                None => uncaught(
                    "ValueError",
                    &format!("invalid literal for int() with base 10: {}", pystr::repr(s)),
                ),
            }
        }
        Value::Null => uncaught(
            "TypeError",
            "int() argument must be a string, a bytes-like object or a real number, not 'NoneType'",
        ),
        other => uncaught(
            "TypeError",
            &format!(
                "int() argument must be a string, a bytes-like object or a real number, not '{}'",
                pyjson_of(other).type_name()
            ),
        ),
    }
}

/// `float(value)` of a config value. Where Python raises, the run ends uncaught.
pub fn py_float(value: &Value) -> f64 {
    match value {
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => {
            let ascii: String = pystr::strip(s)
                .chars()
                .map(|c| match pystr::digit_value(c) {
                    Some(d) if !c.is_ascii_digit() => char::from_digit(d, 10).unwrap_or(c),
                    _ => c,
                })
                .collect();
            pyfloat::parse(&ascii).unwrap_or_else(|| {
                uncaught("ValueError", &format!("could not convert string to float: {}", pystr::repr(s)))
            })
        }
        other => uncaught(
            "TypeError",
            &format!(
                "float() argument must be a string or a real number, not '{}'",
                pyjson_of(other).type_name()
            ),
        ),
    }
}

/// `_flag(value)`: a bool as it is, anything else by its text.
pub fn flag(value: &Value) -> bool {
    match value {
        Value::Bool(b) => *b,
        other => {
            let text = pystr::strip(&py_str(other)).to_lowercase();
            matches!(text.as_str(), "1" | "true" | "yes" | "on")
        }
    }
}

fn cfg_value(config: &Map<String, Value>, key: &str, default: Value) -> Value {
    config.get(key).cloned().unwrap_or(default)
}

/// `_redact(text, proxy)`: tool output without the proxy URL, which may carry credentials (04 §6).
pub fn redact(text: &str, proxy: Option<&str>) -> String {
    match proxy {
        Some(p) if !p.is_empty() => text.replace(p, "<proxy>"),
        _ => text.to_owned(),
    }
}

/// `text[-n:]` in code points.
fn last_chars(text: &str, n: usize) -> &str {
    let count = text.chars().count();
    if count <= n {
        return text;
    }
    let skip = count - n;
    let start = text.char_indices().nth(skip).map_or(text.len(), |(i, _)| i);
    &text[start..]
}

/// `_searchable(value)`: an identifier the tools can be given.
pub fn searchable(value: &str) -> bool {
    check_username(value).is_ok()
}

/// `_safe(value)`: a file-name part, at most 80 characters.
pub fn safe(value: &str) -> String {
    let out: String = value
        .chars()
        .map(|c| if parse::is_alnum(c) || matches!(c, '.' | '_' | '-') { c } else { '_' })
        .take(80)
        .collect();
    if out.is_empty() { "id".to_owned() } else { out }
}

/// `_raise_for_exit`: a tool that exited non-zero is `SourceUnavailable`, with the tail of its
/// output (proxy redacted).
pub fn raise_for_exit(tool: &str, run: &ToolRun, proxy: Option<&str>) -> Result<(), AdapterError> {
    if run.returncode == 0 {
        return Ok(());
    }
    let err = pystr::strip(&run.stderr_tail);
    let out = if err.is_empty() { pystr::strip(&run.stdout_tail) } else { err };
    let tail = redact(last_chars(out, 500), proxy);
    let shown = if tail.is_empty() { "no output" } else { tail.as_str() };
    Err(AdapterError::source_unavailable(format!("{tool} exited with {}: {shown}", run.returncode)))
}

/// An I/O failure the reference doesn't catch (`OSError`).
fn os_error(what: &str, e: &std::io::Error) -> ! {
    uncaught("OSError", &format!("{what}: {e}"))
}

/// One search of a run (`_Search`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Search {
    pub value: String,
    pub id_type: String,
    pub depth: i64,
    /// 0 for the operator's username, then in the order searches are queued.
    pub index: usize,
}

/// `_workdir`: a new directory per tool invocation (numbered by the search's place in the run), so
/// a report is only ever read from the run that wrote it. A leftover from an earlier attempt of the
/// same run is cleared first.
pub async fn workdir(scratch: &Path, tool: Tool, search: &Search) -> PathBuf {
    let path = scratch.join(format!("{}-{:02}", tool.as_str(), search.index));
    if tokio::fs::try_exists(&path).await.unwrap_or(false)
        && let Err(e) = tokio::fs::remove_dir_all(&path).await
    {
        os_error("rmtree", &e);
    }
    if let Err(e) = tokio::fs::create_dir_all(&path).await {
        os_error("mkdir", &e);
    }
    path
}

fn cancelled(results: i64, evidence: i64, tool_versions: &str) -> RunSummary {
    RunSummary {
        message: "cancelled".to_owned(),
        results,
        evidence,
        tool_version: Some(tool_versions.to_owned()),
    }
}

/// What a tool search gave: hits and the kept report; `None` report when it didn't work.
type Found = (Vec<AccountHit>, Option<EvidenceRef>);

// ---------- the adapter ----------

/// The adapter. Tool versions are kept per binary once asked (04 §3 rule 7: once per worker
/// process, as the catalogue holds one instance).
#[derive(Debug, Default)]
pub struct InvUsername {
    versions: Mutex<HashMap<String, String>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn env(ctx: &dyn RunContext) -> Result<BTreeMap<String, String>, AdapterError> {
    let home = ctx.scratch_dir()?;
    Ok(tool_env(ctx.egress(), &home.to_string_lossy(), &BTreeMap::new()))
}

fn capture_opts(mime: &str, original_name: String) -> CaptureOptions {
    CaptureOptions {
        mime: Some(mime.to_owned()),
        origin: Some("api".to_owned()),
        original_name: Some(original_name),
        ..CaptureOptions::default()
    }
}

impl InvUsername {
    /// `_version`: `maigret 0.6.6` / `sherlock 0.16.2`, kept per binary.
    pub async fn version(
        &self,
        config: &Map<String, Value>,
        tool: Tool,
        env: &BTreeMap<String, String>,
    ) -> Result<String, AdapterError> {
        let binary = py_str(&cfg_value(config, &format!("{}_bin", tool.as_str()), json!(tool.as_str())));
        if let Some(v) = lock(&self.versions).get(&binary) {
            return Ok(v.clone());
        }
        let line =
            tool_kit::tool_version(&[binary.clone(), "--version".to_owned()], env, Duration::from_secs(30))
                .await?;
        let words: Vec<&str> = line.split(pystr::is_space).filter(|w| !w.is_empty()).collect();
        let version = match words.last() {
            Some(last) => last.strip_prefix('v').unwrap_or(last).to_owned(),
            None => "unknown".to_owned(),
        };
        let out = format!("{} {version}", tool.as_str());
        lock(&self.versions).insert(binary, out.clone());
        Ok(out)
    }

    /// `_maigret`: hits and the kept report, `([], None)` when the search didn't work, or `None`
    /// when cancelled. The operator's own username failing is an error; a recursion hop failing is
    /// logged and skipped, so it never throws away (and retries) the accounts found before it.
    async fn maigret(
        &self,
        ctx: &dyn RunContext,
        env: &BTreeMap<String, String>,
        search: &Search,
        base: f64,
        span: f64,
    ) -> Result<Option<Found>, AdapterError> {
        match self.maigret_search(ctx, env, search, base, span).await {
            Ok(found) => Ok(found.map(|(hits, r)| (hits, Some(r)))),
            Err(e)
                if search.depth != 0
                    && matches!(
                        e.class,
                        ErrorClass::SourceUnavailable | ErrorClass::ParseError | ErrorClass::Timeout
                    ) =>
            {
                ctx.log().warning(
                    "inv_username.search_failed",
                    &[("identifier", json!(search.value)), ("detail", json!(e.message))],
                );
                Ok(Some((Vec::new(), None)))
            }
            Err(e) => Err(e),
        }
    }

    async fn maigret_search(
        &self,
        ctx: &dyn RunContext,
        env: &BTreeMap<String, String>,
        search: &Search,
        base: f64,
        span: f64,
    ) -> Result<Option<(Vec<AccountHit>, EvidenceRef)>, AdapterError> {
        let cfg = ctx.config();
        let dir = workdir(&ctx.scratch_dir()?, Tool::Maigret, search).await;
        let line = maigret_input_line(&search.value, &search.id_type) + "\n";
        if let Err(e) = tokio::fs::write(dir.join("ids.txt"), line).await {
            os_error("write", &e);
        }
        let top = py_int(&cfg_value(cfg, "top_sites", json!(500)));
        let mut argv: Vec<String> = vec![
            py_str(&cfg_value(cfg, "maigret_bin", json!("maigret"))),
            "--input-file".into(),
            "ids.txt".into(),
            "--no-recursion".into(),
            "--no-autoupdate".into(),
            "--no-color".into(),
            "--no-progressbar".into(),
            "--print-not-found".into(),
            "--print-errors".into(),
            "--json".into(),
            "simple".into(),
            "--folderoutput".into(),
            "reports".into(),
            "--timeout".into(),
            py_int(&cfg_value(cfg, "request_timeout_s", json!(20))).to_string(),
            "--retries".into(),
            py_int(&cfg_value(cfg, "retries", json!(1))).to_string(),
            "--max-connections".into(),
            py_int(&cfg_value(cfg, "max_connections", json!(50))).to_string(),
        ];
        if top <= 0 {
            argv.push("--all-sites".into());
        } else {
            argv.extend(["--top-sites".into(), top.to_string()]);
        }
        let proxy = ctx.egress().proxy.clone().filter(|p| !p.is_empty());
        if let Some(p) = &proxy {
            argv.extend(["--proxy".into(), p.clone()]);
        }
        let mut lines = SiteLines::default();
        let mut last = base;
        // Maigret's own requests bypass ctx.http (04 §6).
        ctx.rate().acquire().await?;
        let options = ToolOptions { env: env.clone(), cwd: Some(dir.clone()) };
        let run = tool_kit::run_tool_lines(ctx, &argv, &options, |raw| {
            site_line(&clean_line(&raw), &mut lines);
            let mut report = None;
            if lines.total_truthy() && span != 0.0 {
                let total = lines.total.as_ref().map_or(1.0, |t| t.value);
                let pct = base + span * 0.5 * (lines.checked as f64 / total).min(1.0);
                if pct - last >= 1.0 {
                    last = pct;
                    let shown = lines.total.as_ref().map_or_else(String::new, |t| t.digits.clone());
                    report = Some((
                        pct,
                        format!("Maigret: {} of {shown} sites for {}", lines.checked, search.value),
                    ));
                }
            }
            async move {
                if let Some((pct, msg)) = report {
                    ctx.progress(pct, &msg).await?;
                }
                Ok(())
            }
        })
        .await?;
        if run.cancelled {
            return Ok(None);
        }
        raise_for_exit("Maigret", &run, proxy.as_deref())?;
        // Maigret's own name for it.
        let report_path = dir.join("reports").join(format!("report_{}_simple.json", search.value));
        if !tokio::fs::metadata(&report_path).await.is_ok_and(|m| m.is_file()) {
            return Err(AdapterError::parse_error("Maigret wrote no JSON report"));
        }
        let raw = match tokio::fs::read(&report_path).await {
            Ok(raw) => raw,
            Err(e) => os_error("read", &e),
        };
        if raw.len() > MAX_REPORT {
            return Err(AdapterError::parse_error("Maigret's report is larger than 32 MB"));
        }
        let report = match pyjson::loads(&raw) {
            Ok(v) => v,
            Err(e) if e.is_value_error() => {
                return Err(AdapterError::parse_error(format!("Maigret's report is not JSON: {e}")));
            }
            Err(e) => uncaught(e.exception(), &e.to_string()),
        };
        let Some(pairs) = report.as_dict() else {
            return Err(AdapterError::parse_error("Maigret's report is not a JSON object"));
        };
        let hits = maigret_hits(pairs, &search.value, &search.id_type, search.depth);
        if hits.is_empty() && lines.total_truthy() && lines.checked == 0 {
            // No site line parsed (the output format changed?): "no accounts" can't be trusted.
            let shown = lines.total.as_ref().map_or_else(String::new, |t| t.digits.clone());
            return Err(AdapterError::source_unavailable(format!(
                "Maigret: none of its output named a site checked ({shown} sites)"
            )));
        }
        if hits.is_empty() && lines.error_ratio() > py_float(&cfg_value(cfg, "max_error_ratio", json!(0.8))) {
            let samples: Vec<String> =
                lines.error_samples.iter().take(3).map(|s| redact(s, proxy.as_deref())).collect();
            let detail = format!(
                "{} of {} site checks failed, e.g. {}",
                lines.errors,
                lines.checked,
                samples.join("; ")
            );
            return Err(AdapterError::source_unavailable(format!("Maigret: {detail}")));
        }
        let name = format!("maigret_{}.json", safe(&search.value));
        let reference = ctx.capture(CaptureData::Bytes(raw), capture_opts("application/json", name)).await?;
        Ok(Some((hits, reference)))
    }

    /// `_sherlock`: Sherlock's hits for a username. It is the secondary tool, so a failure is logged
    /// and the run goes on with Maigret's hits; `None` when cancelled.
    async fn sherlock(
        &self,
        ctx: &dyn RunContext,
        env: &BTreeMap<String, String>,
        search: &Search,
    ) -> Result<Option<Found>, AdapterError> {
        let cfg = ctx.config();
        let dir = workdir(&ctx.scratch_dir()?, Tool::Sherlock, search).await;
        let mut argv: Vec<String> = vec![
            py_str(&cfg_value(cfg, "sherlock_bin", json!("sherlock"))),
            // The site list bundled with the pinned version, not a download.
            "--local".into(),
            "--no-color".into(),
            "--print-all".into(),
            "--csv".into(),
            "--folderoutput".into(),
            "reports".into(),
            "--timeout".into(),
            py_int(&cfg_value(cfg, "request_timeout_s", json!(20))).to_string(),
        ];
        if flag(&cfg_value(cfg, "nsfw", json!(false))) {
            argv.push("--nsfw".into());
        }
        let proxy = ctx.egress().proxy.clone().filter(|p| !p.is_empty());
        if let Some(p) = &proxy {
            argv.extend(["--proxy".into(), p.clone()]);
        }
        argv.extend(["--".into(), search.value.clone()]);
        ctx.rate().acquire().await?;
        let options = ToolOptions { env: env.clone(), cwd: Some(dir.clone()) };
        let run = tool_kit::run_tool(ctx, &argv, &options).await?;
        if run.cancelled {
            return Ok(None);
        }
        let report = dir.join("reports").join(format!("{}.csv", search.value));
        if run.returncode != 0 || !tokio::fs::metadata(&report).await.is_ok_and(|m| m.is_file()) {
            let err = last_chars(&run.stderr_tail, 500);
            let tail = if err.is_empty() { last_chars(&run.stdout_tail, 500) } else { err };
            ctx.log().warning(
                "inv_username.sherlock_failed",
                &[("returncode", json!(run.returncode)), ("detail", json!(redact(tail, proxy.as_deref())))],
            );
            return Ok(Some((Vec::new(), None)));
        }
        let raw = match tokio::fs::read(&report).await {
            Ok(raw) => raw,
            Err(e) => os_error("read", &e),
        };
        let (hits, counts) = sherlock_hits(&String::from_utf8_lossy(&raw), &search.value, search.depth);
        if hits.is_empty() && counts.error_ratio() > py_float(&cfg_value(cfg, "max_error_ratio", json!(0.8)))
        {
            ctx.log().warning(
                "inv_username.sherlock_failed",
                &[("detail", json!(format!("{} of {} site checks failed", counts.errors, counts.checked)))],
            );
            return Ok(Some((Vec::new(), None)));
        }
        let name = format!("sherlock_{}.csv", safe(&search.value));
        let reference = ctx.capture(CaptureData::Bytes(raw), capture_opts("text/csv", name)).await?;
        Ok(Some((hits, Some(reference))))
    }

    async fn sweep(&self, ctx: &dyn RunContext, input: &UsernameInput) -> Result<RunSummary, AdapterError> {
        let cfg = ctx.config().clone();
        let env = env(ctx)?;
        let mut versions = vec![self.version(&cfg, Tool::Maigret, &env).await?];
        let mut use_sherlock = input.sherlock;
        if use_sherlock {
            match self.version(&cfg, Tool::Sherlock, &env).await {
                Ok(v) => versions.push(v),
                // The secondary tool; Maigret goes on alone.
                Err(e) if matches!(e.class, ErrorClass::SourceUnavailable | ErrorClass::Timeout) => {
                    ctx.log().warning("inv_username.sherlock_failed", &[("detail", json!(e.message))]);
                    use_sherlock = false;
                }
                Err(e) => return Err(e),
            }
        }
        let tool_versions = versions.join(", ");

        let limit = py_int(&cfg_value(&cfg, "max_identifiers", json!(15))).max(1);
        let mut queue: VecDeque<Search> = VecDeque::from([Search {
            value: input.username.clone(),
            id_type: "username".to_owned(),
            depth: 0,
            index: 0,
        }]);
        let mut searched: HashSet<(String, String)> =
            HashSet::from([("username".to_owned(), parse::lower(&input.username))]);
        let mut accounts: HashSet<(String, String)> = HashSet::new();
        let mut failed: Vec<String> = Vec::new();
        let (mut done, mut results, mut evidence) = (0_usize, 0_i64, 0_i64);
        while let Some(search) = queue.front().cloned() {
            if ctx.cancelled().is_set() {
                return Ok(cancelled(results, evidence, &tool_versions));
            }
            queue.pop_front();
            let total = done + 1 + queue.len();
            let label = if search.id_type == "username" {
                search.value.clone()
            } else {
                format!("{} {}", search.id_type, search.value)
            };
            let base = 100.0 * done as f64 / total as f64;

            ctx.progress(base, &format!("Maigret: searching {label}")).await?;
            let Some((mut hits, maigret_ref)) =
                self.maigret(ctx, &env, &search, base, 100.0 / total as f64).await?
            else {
                return Ok(cancelled(results, evidence, &tool_versions));
            };
            let Some(maigret_ref) = maigret_ref else {
                // The search didn't work (route down, every site failing).
                failed.push(label);
                done += 1;
                continue;
            };

            evidence += 1;
            let mut refs: Vec<(Tool, EvidenceRef)> = vec![(Tool::Maigret, maigret_ref)];
            if use_sherlock && search.id_type == "username" {
                ctx.progress(base + 50.0 / total as f64, &format!("Sherlock: searching {label}")).await?;
                let Some((sherlock_found, sherlock_ref)) = self.sherlock(ctx, &env, &search).await? else {
                    return Ok(cancelled(results, evidence, &tool_versions));
                };
                if let Some(r) = sherlock_ref {
                    hits.extend(sherlock_found);
                    refs.push((Tool::Sherlock, r));
                    evidence += 1;
                }
            }

            for mut hit in merge(&hits) {
                let key = hit_key(&hit);
                if accounts.contains(&key) {
                    // Found again through another identifier.
                    continue;
                }
                accounts.insert(key);
                let reference = |tool: Tool| {
                    refs.iter()
                        .find(|(t, _)| *t == tool)
                        .map(|(_, r)| r.clone())
                        .unwrap_or_else(|| uncaught("KeyError", &format!("'{}'", tool.as_str())))
                };
                hit.evidence = OrderedMap(
                    hit.found_by
                        .iter()
                        .map(|t| (t.as_str().to_owned(), reference(*t).sha256.as_str().to_owned()))
                        .collect(),
                );
                hit.entity_id = Some(emit(ctx, &hit, &reference).await?);
                emit_result(ctx, &hit).await?;
                results += 1;
                if search.depth < input.depth {
                    for (value, id_type) in hit.discovered.iter() {
                        if searched.len() as i128 >= limit {
                            break;
                        }
                        let mark = (id_type.to_owned(), parse::lower(value));
                        if searched.contains(&mark) || !searchable(value) {
                            continue;
                        }
                        searched.insert(mark);
                        queue.push_back(Search {
                            value: value.to_owned(),
                            id_type: id_type.to_owned(),
                            depth: search.depth + 1,
                            index: searched.len() - 1,
                        });
                    }
                }
            }
            done += 1;
        }

        ctx.progress(100.0, &format!("{results} accounts")).await?;
        let mut message = format!("{results} accounts for {}", input.username);
        if done > 1 {
            message += &format!(" ({done} identifiers searched)");
        }
        if !failed.is_empty() {
            message += &format!("; searches that failed: {}", failed.join(", "));
        }
        Ok(RunSummary { message, results, evidence, tool_version: Some(tool_versions) })
    }
}

/// `_emit`: the account as each tool reported it, each tool's statements citing its own report;
/// links Maigret parsed become web results joined to the account (03 §5).
async fn emit(
    ctx: &dyn RunContext,
    hit: &AccountHit,
    reference: &(dyn Fn(Tool) -> EvidenceRef + Sync),
) -> Result<String, AdapterError> {
    let skip = |messages: Vec<String>| {
        for m in messages {
            ctx.log().info(
                "inv_username.value_skipped",
                &[("platform", json!(hit.platform)), ("detail", json!(m))],
            );
        }
    };
    let opt = |v: &Option<String>| v.clone().into_iter().collect::<Vec<String>>();
    let mut account_id = String::new();
    for tool in &hit.found_by {
        let parsed = *tool == Tool::Maigret && !hit.fields.is_empty();
        let mut props = Props::new();
        props.set("username", [hit.username.clone()]);
        props.set("service", [hit.platform.clone()]);
        props.set("sourceUrl", [hit.profile_urls.get(*tool).unwrap_or(&hit.profile_url).to_owned()]);
        if *tool == Tool::Maigret {
            props.set("name", opt(&hit.name));
            props.set("description", opt(&hit.bio));
            props.set("address", opt(&hit.location));
            props.set("createdAt", opt(&hit.created_at));
            props.set("email", hit.fields.get("email").filter(|v| !v.is_empty()).map(str::to_owned));
            props.set("country", hit.fields.get("country").filter(|v| !v.is_empty()).map(str::to_owned));
        }
        let emitted = ctx
            .emit_entity(
                "UserAccount",
                &props,
                EmitOptions {
                    evidence: Some(reference(*tool)),
                    confidence: Some(if parsed { PARSED_CONFIDENCE } else { UNPARSED_CONFIDENCE }),
                    skip_invalid: true,
                    ..EmitOptions::default()
                },
            )
            .await?;
        skip(emitted.skipped);
        account_id = emitted.id;
    }
    if hit.found_by.contains(&Tool::Maigret) {
        let maigret_ref = reference(Tool::Maigret);
        for link in &hit.links {
            if let Some(e) = url::urlsplit_error(link) {
                uncaught("ValueError", &e);
            }
            let key = heimdall_ftm::normalize::canonical_url(link);
            let mut props = Props::new();
            props.set("canonicalUrl", [key]);
            props.set("url", [link.clone()]);
            props.set("domain", url::domain_of(link));
            let page = ctx
                .emit_entity(
                    "HdWebResult",
                    &props,
                    EmitOptions {
                        evidence: Some(maigret_ref.clone()),
                        confidence: Some(PARSED_CONFIDENCE),
                        skip_invalid: true,
                        ..EmitOptions::default()
                    },
                )
                .await?;
            skip(page.skipped);
            let mut props = Props::new();
            props.set("account", [account_id.clone()]);
            props.set("page", [page.id]);
            ctx.emit_entity(
                "HdProfileLink",
                &props,
                EmitOptions {
                    evidence: Some(maigret_ref.clone()),
                    confidence: Some(PARSED_CONFIDENCE),
                    ..EmitOptions::default()
                },
            )
            .await?;
        }
    }
    Ok(account_id)
}

#[async_trait]
impl Adapter for InvUsername {
    type Input = UsernameInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: UsernameInput) -> Result<RunSummary, AdapterError> {
        self.sweep(ctx, &input).await
    }

    async fn healthcheck(&self, ctx: &dyn RunContext) -> Health {
        let env = match env(ctx) {
            Ok(env) => env,
            Err(e) => return Health { ok: false, detail: Some(e.message) },
        };
        let mut found = Vec::new();
        for tool in Tool::ALL {
            match self.version(ctx.config(), tool, &env).await {
                Ok(v) => found.push(v),
                Err(e) => return Health { ok: false, detail: Some(e.message) },
            }
        }
        Health { ok: true, detail: Some(found.join(", ")) }
    }
}
