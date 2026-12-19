//! Parity with the Python reference (08 §8 rule 2): fixtures written by
//! `scripts/rust_parity/browser_warmup_fixtures.py`, which runs `browser_warmup` on the Python test
//! kit with a stand-in page and operator. `BROWSER_WARMUP_PARITY_DIR` points the tests at a
//! generated set (`--fuzz N --out DIR`).
#![allow(clippy::unwrap_used)]

mod common;

use std::sync::{Arc, Mutex, OnceLock};

use common::StandInPage;
use heimdall_adapter_browser_warmup::{HANDOFF_TIMEOUT_S, WarmupInput, adapter};
use heimdall_adapter_sdk::browser_kit::BrowserPage;
use heimdall_adapter_sdk::testing::{FakeBrowser, FakeContext};
use heimdall_adapter_sdk::{Adapter, AdapterInput, ErrorClass, InputError, RunContext};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn fixture(name: &str) -> Value {
    let dir = std::env::var("BROWSER_WARMUP_PARITY_DIR")
        .unwrap_or_else(|_| format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR")));
    serde_json::from_str(&std::fs::read_to_string(format!("{dir}/{name}")).unwrap()).unwrap()
}

fn errors(errors: &[InputError]) -> Value {
    serde_json::to_value(errors).unwrap()
}

#[test]
fn core012_the_input_schema_is_pydantics() {
    assert_eq!(WarmupInput::json_schema(), fixture("inputs.json")["schema"]);
}

#[test]
fn core012_inputs_are_accepted_and_refused_as_pydantic_does() {
    let fixture = fixture("inputs.json");
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() > 200);
    for case in cases {
        let raw = &case["raw"];
        match WarmupInput::validate(raw) {
            Ok(input) => {
                assert!(
                    case["errors"].as_array().unwrap().is_empty(),
                    "{raw}: accepted, pydantic refused with {}",
                    case["errors"]
                );
                assert_eq!(input.dump(), Some(case["ok"].clone()), "{raw}");
                assert_eq!(json!(adapter().browser_of(&input)), case["browser_of"], "{raw}");
            }
            Err(found) => assert_eq!(errors(&found), case["errors"], "{raw}"),
        }
    }
}

#[tokio::test]
async fn ui003_runs_equal_pythons() {
    let runs = fixture("runs.json");
    let runs = runs.as_array().unwrap();
    assert!(runs.len() > 50);
    for case in runs {
        let label = format!("{case}");
        let page = match case["goto_fails"].as_array() {
            Some(fail) => StandInPage::failing(
                fail[0].as_str().unwrap().parse::<ErrorClass>().unwrap(),
                fail[1].as_str().unwrap(),
            ),
            None => StandInPage::new(),
        };
        let browser = FakeBrowser {
            page: page.clone(),
            profile: case["profile"].as_str().unwrap().to_owned(),
            browser_version: None,
        };
        let cancel = case["cancel"].as_str().unwrap();
        // The operator sees the page and, in "operator" runs, cancels the run; it reaches the
        // context through a cell filled once the context exists.
        let seen = Arc::new(Mutex::new(Vec::new()));
        let cell: Arc<OnceLock<heimdall_adapter_sdk::Cancelled>> = Arc::new(OnceLock::new());
        let (operator_page, operator_seen, operator_cell) = (page.clone(), seen.clone(), cell.clone());
        let cancels = cancel == "operator";
        let ctx = FakeContext::new(&adapter()).with_browser(browser).with_handoff(move |_reason| {
            operator_seen.lock().unwrap().push(operator_page.url());
            if cancels {
                operator_cell.get().unwrap().set();
            }
            Box::pin(async {})
        });
        cell.set(ctx.cancelled().clone()).ok();
        if cancel == "before" {
            ctx.cancelled().set();
        }
        let input = WarmupInput::validate(&case["input"]).unwrap();
        match adapter().run(&ctx, input).await {
            Ok(summary) => {
                assert_eq!(case["error"], Value::Null, "{label}");
                assert_eq!(serde_json::to_value(&summary).unwrap(), case["summary"], "{label}");
            }
            Err(error) => {
                assert_eq!(case["summary"], Value::Null, "{label}: failed with {error}");
                assert_eq!(
                    json!({"class": error.class.as_str(), "message": error.message}),
                    case["error"],
                    "{label}"
                );
            }
        }
        assert_eq!(json!(page.visited()), case["visited"], "{label}");
        assert_eq!(json!(*seen.lock().unwrap()), case["page_url_at_handoff"], "{label}");
        assert_eq!(json!(ctx.handoffs()), case["handoffs"], "{label}");
        let timeouts = vec![HANDOFF_TIMEOUT_S; ctx.handoffs().len()];
        assert_eq!(json!(timeouts), case["handoff_timeouts"], "{label}");
        assert_eq!(Value::Array(ctx.results()), case["results"], "{label}");
        let progress: Vec<Value> =
            ctx.progress_calls.lock().unwrap().iter().map(|(pct, msg)| json!([pct, msg])).collect();
        assert_eq!(Value::Array(progress), case["progress"], "{label}");
    }
}
