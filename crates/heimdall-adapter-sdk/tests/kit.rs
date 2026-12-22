//! The SDK's kits and test context, ported from the reference's tests (`tests/unit/test_tool_kit.py`,
//! the browser_kit part of `tests/unit/test_browser.py`) plus the registry and run-context checks the
//! reference covered through its adapters' tests.
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use heimdall_adapter_sdk::browser_kit::{
    self, BrowserPage, LOCK_FILE, SELECTORS_FILE, Selectors, WaitOptions, capture_page, check_lock,
    wait_for_ready, write_lock,
};
use heimdall_adapter_sdk::case_kit::CaseInput;
use heimdall_adapter_sdk::events::EventType;
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::tool_kit::{ToolOptions, run_tool, run_tool_lines, tool_version};
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterMeta, DynAdapter, EmitOptions, ErrorClass, Registry, RunContext,
    RunSummary, is_cancelled,
};
use heimdall_ftm::Props;
use serde_json::{Value, json};

const DEMO_TOML: &str = r#"
name = "demo_echo"
version = "1.0.0"
kind = "api"
title = "Demo echo"
inputs = ["Text"]
outputs = []
source_key = "demo"
enabled_by_default = true
requires = ["HEIMDALL_DEMO_TOKEN"]

[rate_limit]
rate = 10
per_seconds = 1
burst = 10
concurrency = 4

[egress]
default_route = "direct"

[config]
prefix = "echo"
api_key = "default"
"#;

static META: LazyLock<AdapterMeta> = LazyLock::new(|| AdapterMeta::from_toml(DEMO_TOML).unwrap());

struct Demo;

#[async_trait]
impl Adapter for Demo {
    type Input = CaseInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, _ctx: &dyn RunContext, input: CaseInput) -> Result<RunSummary, AdapterError> {
        Ok(RunSummary { message: input.focus, ..RunSummary::default() })
    }
}

fn argv(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| (*a).to_owned()).collect()
}

fn sh(script: &str) -> Vec<String> {
    argv(&["/bin/sh", "-c", script])
}

fn env() -> ToolOptions {
    ToolOptions { env: BTreeMap::from([("PATH".to_owned(), "/usr/bin:/bin".to_owned())]), cwd: None }
}

// ---------- tool kit (04 §6) ----------

/// Regression (2026-10-04, Linux): ffprobe was killed between closing stdout and exiting, and its
/// success read as a failure.
#[tokio::test]
async fn a_tool_that_exits_just_after_closing_stdout_succeeds() {
    let ctx = FakeContext::new(&Demo);
    let run = run_tool(&ctx, &sh("echo done; exec 1>&-; sleep 0.5; exit 0"), &env()).await.unwrap();
    assert_eq!((run.returncode, run.stdout_tail.as_str(), run.cancelled), (0, "done", false));
}

#[tokio::test]
async fn lines_stream_and_exit_codes_pass_through() {
    let ctx = FakeContext::new(&Demo);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    let run = run_tool_lines(&ctx, &sh("echo a; echo b; echo oops >&2; exit 3"), &env(), move |line| {
        sink.lock().unwrap().push(line);
        async { Ok(()) }
    })
    .await
    .unwrap();
    assert_eq!(*seen.lock().unwrap(), ["a", "b"]);
    assert_eq!(run.returncode, 3);
    assert!(run.stderr_tail.contains("oops"));
}

#[tokio::test]
async fn an_error_from_the_line_callback_stops_the_tool() {
    let ctx = FakeContext::new(&Demo);
    let started = Instant::now();
    let err = run_tool_lines(&ctx, &sh("echo a; sleep 60"), &env(), |_line| async {
        Err(AdapterError::parse_error("bad line"))
    })
    .await
    .unwrap_err();
    assert_eq!(err.class, ErrorClass::ParseError);
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn core005_cancellation_kills_the_tool() {
    let ctx = Arc::new(FakeContext::new(&Demo));
    let flag = ctx.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        flag.cancelled.set();
    });
    let started = Instant::now();
    let run = run_tool(ctx.as_ref(), &sh("sleep 60"), &env()).await.unwrap();
    assert!(run.cancelled);
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn tool_version_reads_the_first_line() {
    let version =
        tool_version(&sh("echo 'tool 1.2.3'; echo more"), &env().env, Duration::from_secs(10)).await;
    assert_eq!(version.unwrap(), "tool 1.2.3");
}

#[tokio::test]
async fn tool_version_reports_missing_broken_and_silent_tools() {
    let missing =
        tool_version(&argv(&["/nonexistent/tool"]), &env().env, Duration::from_secs(10)).await.unwrap_err();
    assert_eq!(missing.class, ErrorClass::SourceUnavailable);
    assert!(missing.message.contains("is not installed"), "{missing}");
    let broken = tool_version(&sh("exit 2"), &env().env, Duration::from_secs(10)).await.unwrap_err();
    assert_eq!(broken.class, ErrorClass::SourceUnavailable);
    let silent = tool_version(&sh("sleep 60"), &env().env, Duration::from_millis(300)).await.unwrap_err();
    assert_eq!(silent.class, ErrorClass::Timeout);
}

#[tokio::test]
async fn a_tool_that_cannot_start_is_source_unavailable() {
    let ctx = FakeContext::new(&Demo);
    let err = run_tool(&ctx, &argv(&["/nonexistent/tool"]), &env()).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::SourceUnavailable);
}

// ---------- selectors.yaml and its lock (04 §5.2) ----------

fn selectors_dir(dir: &Path, version: i64, ready: &str) {
    std::fs::write(
        dir.join(SELECTORS_FILE),
        format!(
            "version: {version}\nverified_at: 2026-10-04\nresults:\n  ready: '{ready}'\nchallenge: ['form#captcha']\n"
        ),
    )
    .unwrap();
}

#[test]
fn selector_change_without_version_bump_fails_lint() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    selectors_dir(d, 1, "#results");
    assert!(check_lock(d).unwrap().unwrap().contains("no selectors.lock"));
    write_lock(d).unwrap();
    assert_eq!(check_lock(d).unwrap(), None);
    selectors_dir(d, 1, "#new-results");
    assert!(check_lock(d).unwrap().unwrap().contains("without a version bump"));
    let err = write_lock(d).unwrap_err();
    assert!(err.message.contains("bump"), "{err}");
    selectors_dir(d, 2, "#new-results");
    assert!(check_lock(d).unwrap().unwrap().contains("version bumped"));
    assert_eq!(write_lock(d).unwrap()["version"], json!(2));
    assert_eq!(check_lock(d).unwrap(), None);
}

#[test]
fn the_lock_file_is_written_as_python_writes_it() {
    let tmp = tempfile::tempdir().unwrap();
    selectors_dir(tmp.path(), 3, "#r");
    write_lock(tmp.path()).unwrap();
    let text = std::fs::read_to_string(tmp.path().join(LOCK_FILE)).unwrap();
    let lock: Value = serde_json::from_str(&text).unwrap();
    let sha = lock["sha256"].as_str().unwrap();
    assert_eq!(text, format!("{{\n  \"version\": 3,\n  \"sha256\": \"{sha}\"\n}}\n"));
}

#[test]
fn comment_and_date_changes_need_no_bump() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    selectors_dir(d, 1, "#results");
    write_lock(d).unwrap();
    let text = std::fs::read_to_string(d.join(SELECTORS_FILE)).unwrap().replace("2026-10-04", "2026-11-01");
    std::fs::write(d.join(SELECTORS_FILE), format!("# re-verified\n{text}")).unwrap();
    assert_eq!(check_lock(d).unwrap(), None);
}

#[test]
fn selectors_lookup_by_path() {
    let sel = Selectors::from_yaml("version: 1\nverified_at: 2026-10-04\nresults: {ready: '#r'}\n").unwrap();
    assert_eq!(sel.at_str("results.ready").unwrap(), "#r");
    let err = sel.at("results.item").unwrap_err();
    assert_eq!(err.class, ErrorClass::NotConfigured);
    assert_eq!(err.message, "selectors.yaml has no 'results.item'");
}

#[test]
fn playwright_only_syntax_is_refused_on_saved_html() {
    let fields = heimdall_adapter_sdk::pyyaml::safe_load("t: {sel: 'a', text: true}").unwrap();
    let err =
        browser_kit::extract_items("<a>x</a>", "text=Results", &fields, "https://example.org/").unwrap_err();
    assert_eq!(err.class, ErrorClass::NotConfigured);
}

// ---------- waiting for results (04 §5.3), on a scripted page ----------

/// A page whose visible selectors the test changes; `solve` turns the challenge page into results.
struct ScriptPage {
    url: String,
    visible: Mutex<HashSet<String>>,
    /// Clicking a consent button shows these.
    after_consent: Vec<String>,
}

impl ScriptPage {
    fn new(url: &str, visible: &[&str], after_consent: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            url: url.to_owned(),
            visible: Mutex::new(visible.iter().map(|s| (*s).to_owned()).collect()),
            after_consent: after_consent.iter().map(|s| (*s).to_owned()).collect(),
        })
    }

    fn solve(&self) {
        let mut visible = self.visible.lock().unwrap();
        visible.clear();
        visible.insert("#results".to_owned());
    }
}

#[async_trait]
impl BrowserPage for ScriptPage {
    fn url(&self) -> String {
        self.url.clone()
    }

    async fn goto(&self, _url: &str) -> Result<(), AdapterError> {
        Ok(())
    }

    async fn is_visible(&self, selector: &str) -> Result<bool, AdapterError> {
        Ok(self.visible.lock().unwrap().contains(selector))
    }

    async fn click(&self, selector: &str) -> Result<(), AdapterError> {
        let mut visible = self.visible.lock().unwrap();
        visible.remove(selector);
        visible.extend(self.after_consent.iter().cloned());
        Ok(())
    }

    async fn screenshot_png(&self) -> Result<Vec<u8>, AdapterError> {
        Ok(b"\x89PNG\r\n\x1a\nnot really".to_vec())
    }

    async fn content(&self) -> Result<String, AdapterError> {
        Ok("<html><body><div id=results><a href='https://example.org/b'>b</a></div></body></html>".to_owned())
    }
}

fn sel() -> Selectors {
    Selectors::from_yaml(
        "version: 1\nverified_at: 2026-10-04\nconsent: ['button:has-text(\"Accept all\")']\n\
         challenge: ['form#captcha', 'text=/unusual traffic/i']\n",
    )
    .unwrap()
}

fn fast() -> WaitOptions {
    WaitOptions { poll: Duration::from_millis(20), ..WaitOptions::default() }
}

#[tokio::test]
async fn results_ready_and_page_captured() {
    let page = ScriptPage::new("http://fixtures/results.html", &["#results"], &[]);
    let ctx = FakeContext::new(&Demo).with_page(page);
    wait_for_ready(&ctx, &sel(), "#results", fast()).await.unwrap();
    let capture = capture_page(&ctx).await.unwrap();
    assert_eq!(capture.screenshot.mime, "image/png");
    assert_eq!(capture.html_ref.mime, "text/html");
    assert_eq!(ctx.blob(capture.html_ref.sha256.as_str()).unwrap(), capture.html.as_bytes());
    assert!(capture.html.contains("https://example.org/b"));
    let sources: HashSet<Option<String>> = ctx.captures().into_iter().map(|c| c.options.source_url).collect();
    assert_eq!(sources, HashSet::from([Some("http://fixtures/results.html".to_owned())]));
    assert!(ctx.handoffs().is_empty());
}

#[tokio::test]
async fn consent_is_dismissed() {
    let page =
        ScriptPage::new("http://fixtures/consent.html", &["button:has-text(\"Accept all\")"], &["#results"]);
    let ctx = FakeContext::new(&Demo).with_page(page);
    wait_for_ready(&ctx, &sel(), "#results", fast()).await.unwrap();
    assert!(ctx.log_lines().iter().any(|(_, event, _)| event == "browser.consent_dismissed"));
}

#[tokio::test]
async fn ui003_challenge_hands_off_then_resumes_on_the_solved_page() {
    let page = ScriptPage::new("http://fixtures/challenge.html", &["form#captcha"], &[]);
    let solver = page.clone();
    let ctx = FakeContext::new(&Demo).with_page(page).with_handoff(move |_reason| {
        solver.solve();
        Box::pin(async {})
    });
    wait_for_ready(&ctx, &sel(), "#results", fast()).await.unwrap();
    let handoffs = ctx.handoffs();
    assert_eq!(handoffs.len(), 1);
    assert!(handoffs[0].contains("challenge.html"));
}

#[tokio::test]
async fn unsolved_challenge_raises_after_max_handoffs() {
    let page = ScriptPage::new("http://fixtures/challenge.html", &["form#captcha"], &[]);
    let ctx = FakeContext::new(&Demo).with_page(page).with_handoff(|_reason| Box::pin(async {}));
    let options = WaitOptions { max_handoffs: 2, settle: Duration::from_millis(100), ..fast() };
    let err = wait_for_ready(&ctx, &sel(), "#results", options).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::ChallengeRequired);
    assert_eq!(ctx.handoffs().len(), 2);
}

#[tokio::test]
async fn results_that_never_appear_time_out() {
    let page = ScriptPage::new("http://fixtures/blank.html", &[], &[]);
    let ctx = FakeContext::new(&Demo).with_page(page);
    let options = WaitOptions { timeout: Duration::from_millis(300), ..fast() };
    let err = wait_for_ready(&ctx, &sel(), "#results", options).await.unwrap_err();
    assert_eq!(err.class, ErrorClass::Timeout);
    assert_eq!(err.message, "'#results' did not appear within 0.3s");
}

#[tokio::test]
async fn core005_wait_stops_on_cancellation() {
    let page = ScriptPage::new("http://fixtures/blank.html", &[], &[]);
    let ctx = FakeContext::new(&Demo).with_page(page);
    ctx.cancelled.set();
    let err = wait_for_ready(&ctx, &sel(), "#results", fast()).await.unwrap_err();
    assert!(is_cancelled(&err));
}

/// The operator solves the CAPTCHA and resumes; the page takes a moment to leave the challenge.
#[tokio::test]
async fn ui003_a_challenge_that_clears_after_resume_is_not_handed_off_again() {
    let page = ScriptPage::new("http://fixtures/challenge.html", &["form#captcha"], &[]);
    let solver = page.clone();
    let ctx = FakeContext::new(&Demo).with_page(page).with_handoff(move |_reason| {
        let solver = solver.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            solver.solve();
        });
        Box::pin(async {})
    });
    wait_for_ready(&ctx, &sel(), "#results", fast()).await.unwrap();
    assert_eq!(ctx.handoffs().len(), 1);
}

// ---------- registry and adapter contract (04 §3, 02 §7) ----------

fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
    items.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}

#[test]
fn registry_applies_env_overrides_and_requirements() {
    let adapters: Vec<Arc<dyn DynAdapter>> = vec![Arc::new(Demo)];
    let registry =
        Registry::new(adapters.clone(), &pairs(&[("HEIMDALL_ADAPTER__DEMO_ECHO__PREFIX", "hi")])).unwrap();
    let demo = registry.get("demo_echo").unwrap();
    assert_eq!(demo.config["prefix"], json!("hi"));
    assert_eq!(demo.missing_requirements, ["HEIMDALL_DEMO_TOKEN"]);
    assert_eq!(registry.len(), 1);

    let set = Registry::new(adapters.clone(), &pairs(&[("HEIMDALL_DEMO_TOKEN", "x")])).unwrap();
    let demo2 = set.get("demo_echo").unwrap();
    assert!(demo2.missing_requirements.is_empty());
    assert_eq!(demo2.config["prefix"], json!("echo"));
    assert_ne!(demo.config_hash, demo2.config_hash);

    let duplicate = Registry::new(vec![Arc::new(Demo), Arc::new(Demo)], &[]).unwrap_err();
    assert_eq!(duplicate.0, "demo_echo");
}

/// An adapter whose manifest is `DEMO_TOML` under another name, reading `demo_echo`'s variables.
struct Shares(AdapterMeta);

#[async_trait]
impl Adapter for Shares {
    type Input = CaseInput;

    fn meta(&self) -> &AdapterMeta {
        &self.0
    }

    async fn run(&self, _ctx: &dyn RunContext, _input: CaseInput) -> Result<RunSummary, AdapterError> {
        Ok(RunSummary::default())
    }
}

#[test]
fn an_adapter_can_take_anothers_variables_and_its_own_win() {
    let toml = DEMO_TOML
        .replace("name = \"demo_echo\"", "name = \"demo_more\"\nconfig_from = \"demo_echo\"")
        .replace("HEIMDALL_DEMO_TOKEN", "HEIMDALL_ADAPTER__DEMO_ECHO__API_KEY");
    let adapters: Vec<Arc<dyn DynAdapter>> =
        vec![Arc::new(Demo), Arc::new(Shares(AdapterMeta::from_toml(&toml).unwrap()))];
    let with = |vars: &[(&str, &str)]| {
        let registry = Registry::new(adapters.clone(), &pairs(vars)).unwrap();
        let of = |name: &str| registry.get(name).unwrap().clone();
        (of("demo_echo"), of("demo_more"))
    };
    let (_, unset) = with(&[]);
    assert_eq!(unset.config["prefix"], json!("echo"));
    assert_eq!(unset.missing_requirements, ["HEIMDALL_ADAPTER__DEMO_ECHO__API_KEY"]);

    let shared =
        [("HEIMDALL_ADAPTER__DEMO_ECHO__API_KEY", "k"), ("HEIMDALL_ADAPTER__DEMO_ECHO__PREFIX", "hi")];
    let (_, more) = with(&shared);
    assert!(more.missing_requirements.is_empty());
    assert_eq!((&more.config["api_key"], &more.config["prefix"]), (&json!("k"), &json!("hi")));

    // Its own go over them, and stay its own.
    let (demo, more) = with(&[shared[0], shared[1], ("HEIMDALL_ADAPTER__DEMO_MORE__PREFIX", "yo")]);
    assert_eq!((&demo.config["prefix"], &more.config["prefix"]), (&json!("hi"), &json!("yo")));
}

#[test]
fn job_inputs_are_validated_through_the_trait_object() {
    let demo: Arc<dyn DynAdapter> = Arc::new(Demo);
    assert!(demo.validate_input(&json!({"focus": "who"})).is_ok());
    let errors = demo.validate_input(&json!({"focus": 3})).err().unwrap();
    assert_eq!(errors[0].msg, "Input should be a valid string");
    assert_eq!(demo.input_schema()["title"], json!("CaseInput"));
}

#[test]
fn event_types_round_trip() {
    for event in EventType::ALL {
        assert_eq!(EventType::parse(event.as_str()).unwrap(), event);
    }
    assert!(EventType::parse("job.nope").is_err());
}

// ---------- the fake run context ----------

#[tokio::test]
async fn emitted_entities_merge_by_id() {
    let ctx = FakeContext::new(&Demo);
    let mut props = Props::new();
    props.set("name", vec!["Alice Example".to_owned()]);
    let first = ctx.emit_entity("Person", &props, EmitOptions::default()).await.unwrap();
    props.set("email", vec!["alice@example.org".to_owned()]);
    let second = ctx.emit_entity("Person", &props, EmitOptions::default()).await.unwrap();
    let entities = ctx.entities();
    assert_eq!(entities.len(), usize::from(first.id != second.id) + 1);
    assert_eq!(ctx.emits().len(), 2);
}

// ---------- the web test kit ----------

#[tokio::test]
async fn scripted_server_answers_routes_directly_and_as_a_proxy() {
    use heimdall_adapter_sdk::testing::{Reply, ScriptedServer, loopback_client, proxy_client};
    let server = ScriptedServer::routes([
        ("/a?q=1".to_owned(), Reply::ok("direct").header("X-Test", "yes")),
        ("http://example.org/b".to_owned(), Reply::status(201).body(b"proxied".to_vec())),
        ("http://example.org/gone".to_owned(), Reply::drop_connection()),
        ("http://example.org/empty".to_owned(), Reply::status(204).body(b"ignored".to_vec())),
    ])
    .await
    .unwrap();
    let direct = loopback_client(false).get(format!("{}/a?q=1", server.url())).send().await.unwrap();
    assert_eq!(direct.status().as_u16(), 200);
    assert_eq!(direct.headers()["x-test"], "yes");
    assert_eq!(direct.text().await.unwrap(), "direct");
    let proxy = proxy_client(&server.url(), false);
    let proxied = proxy.post("http://example.org/b").body("form=1").send().await.unwrap();
    assert_eq!((proxied.status().as_u16(), proxied.text().await.unwrap()), (201, "proxied".to_owned()));
    assert!(proxy.get("http://example.org/gone").send().await.is_err());
    let empty = proxy.get("http://example.org/empty").send().await.unwrap();
    assert_eq!((empty.status().as_u16(), empty.bytes().await.unwrap().len()), (204, 0));
    assert_eq!(proxy.get("http://example.org/other").send().await.unwrap().status().as_u16(), 404);
    let seen = server.requests();
    assert_eq!(
        server.targets(),
        [
            "/a?q=1",
            "http://example.org/b",
            "http://example.org/gone",
            "http://example.org/empty",
            "http://example.org/other"
        ]
    );
    assert_eq!(seen[0].query_pairs(), [("q".to_owned(), "1".to_owned())]);
    assert_eq!((seen[1].method.as_str(), seen[1].body.as_slice()), ("POST", b"form=1".as_slice()));
    assert_eq!(seen[1].header("Host"), Some("example.org"));
}

#[tokio::test]
async fn scripted_server_handler_delays_and_ctx_http_reaches_it() {
    use heimdall_adapter_sdk::testing::{Reply, ScriptedServer};
    let server = ScriptedServer::start(|request| match request.target.as_str() {
        "/slow" => Reply::ok("late").delay(Duration::from_millis(300)),
        "/redirect" => Reply::status(302).header("Location", "/a"),
        _ => Reply::ok(request.target.clone()),
    })
    .await
    .unwrap();
    let ctx = FakeContext::new(&Demo).with_loopback_http();
    let http = ctx.http().unwrap();
    let started = Instant::now();
    let slow = http.get(&format!("{}/slow", server.url())).send().await.unwrap();
    assert!(started.elapsed() >= Duration::from_millis(300));
    assert_eq!(slow.text().await.unwrap(), "late");
    let followed = http.get(&format!("{}/redirect", server.url())).send().await.unwrap();
    assert_eq!(followed.text().await.unwrap(), "/a");
    let kept = http.get(&format!("{}/redirect", server.url())).follow_redirects(false).send().await.unwrap();
    assert_eq!(kept.status().as_u16(), 302);
    assert_eq!(ctx.tokens(), 3);
}
