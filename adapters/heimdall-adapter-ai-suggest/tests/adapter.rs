//! The Python tests of `ai_suggest/test_adapter.py`, redone (08 §3 AI; AI-004, AI-002): the model
//! only chooses among the runs on offer, and each suggestion carries the job input that starts it.
//!
//! Fixtures (copied from the reference, made 2026-10-12, fictional):
//! - `2026-10-12_harbour_case.findings.json`: the harbour case of ai_summary's fixtures, with two
//!   runs on offer (a capture of the company's website, a reverse image search on a vessel photo).
//! - `2026-10-12_harbour_case.reply.json`: an answer in the shape of suggest_pivots.v1's output,
//!   written by hand: two good choices, one of them twice and one in brackets and lower case, a run
//!   that isn't on offer, and a reference that doesn't exist.
//!
//! The adapter has no source of its own (the model comes through `ctx.llm`), so it has no canary.
#![allow(clippy::unwrap_used)]

use heimdall_adapter_ai_suggest::{PivotSuggestions, adapter};
use heimdall_adapter_sdk::Adapter;
use heimdall_adapter_sdk::case_kit::{CaseInput, briefing};
use heimdall_adapter_sdk::context::CaseFindings;
use heimdall_adapter_sdk::testing::{FakeContext, FakeLlm};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn read(name: &str) -> String {
    std::fs::read_to_string(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn findings() -> CaseFindings {
    serde_json::from_str(&read("2026-10-12_harbour_case.findings.json")).unwrap()
}

fn reply() -> String {
    read("2026-10-12_harbour_case.reply.json")
}

fn result(ctx: &FakeContext) -> PivotSuggestions {
    let results = ctx.results();
    assert_eq!(results.len(), 1);
    serde_json::from_value(results[0].clone()).unwrap()
}

#[test]
fn ai004_case_file_lists_the_runs_on_offer() {
    let f = findings();
    let b = briefing(&f, 60_000, true);
    assert!(b.text.contains("P1 Page capture on Url https://northwind-shipping.example/ (from E2)"));
    assert!(b.text.contains("P2 Reverse image search (Yandex) on Image bbbbbbbbbbbb… (from E1)"));
    let refs: Vec<&str> = b.options.iter().map(|(r, _)| r.as_str()).collect();
    assert_eq!(refs, ["P1", "P2"]);
    // A run whose entity didn't fit isn't offered.
    let small = briefing(&f, 260, true);
    assert_eq!(small.entities, 1);
    let adapters: Vec<&str> = small.options.iter().map(|(_, p)| p.adapter.as_str()).collect();
    assert_eq!(adapters, ["revimg_yandex"]);
}

#[tokio::test]
async fn ai004_ai002_suggestions_name_runs_on_offer_with_their_input() {
    let mut llm = FakeLlm::new([reply()]);
    llm.model = "claude-test".to_owned();
    let ctx = FakeContext::new(&adapter()).with_llm(llm).with_findings(findings());
    let summary = adapter().run(&ctx, CaseInput::default()).await.unwrap();
    assert!(ctx.case_reads.lock().unwrap()[0].pivots);
    let calls = ctx.llm_calls();
    assert_eq!(calls[0].prompt, "suggest_pivots");
    assert_eq!(calls[0].values["max_suggestions"], "8");
    let result = result(&ctx);
    assert_eq!(
        (result.model.as_deref(), result.prompt.as_deref(), result.options),
        (Some("claude-test"), Some("suggest_pivots.v1"), 2)
    );
    let [first, second] = &result.suggestions[..] else { panic!("two suggestions") };
    assert_eq!(
        (
            first.adapter.as_str(),
            Value::Object(first.input.clone()),
            first.entity_id.as_str(),
            first.caption.as_deref()
        ),
        (
            "capture_page",
            json!({"url": "https://northwind-shipping.example/"}),
            "hd-company",
            Some("Northwind Shipping Ltd")
        )
    );
    let refs: Vec<&str> = first.citations.iter().map(|c| c.reference.as_str()).collect();
    assert_eq!(refs, ["F5", "N1"]);
    assert_eq!(
        (second.adapter.as_str(), Value::Object(second.input.clone())),
        ("revimg_yandex", json!({"image_sha256": "b".repeat(64)}))
    );
    let refs: Vec<&str> = second.citations.iter().map(|c| c.reference.as_str()).collect();
    assert_eq!(refs, ["F1"]);
    assert!(result.dropped.contains(&"\"P7\": not a run on offer".to_owned()));
    assert!(result.dropped.contains(&"P2: unknown references F42 left out".to_owned()));
    assert_eq!(summary.message, "2 next steps suggested");
}

#[tokio::test]
async fn ai004_at_most_max_suggestions() {
    let mut config = adapter().meta().config.clone();
    config.insert("max_suggestions".to_owned(), json!(1));
    let ctx = FakeContext::new(&adapter())
        .with_llm(FakeLlm::new([reply()]))
        .with_findings(findings())
        .with_config(config);
    adapter().run(&ctx, CaseInput::default()).await.unwrap();
    let result = result(&ctx);
    let adapters: Vec<&str> = result.suggestions.iter().map(|s| s.adapter.as_str()).collect();
    assert_eq!(adapters, ["capture_page"]);
    assert!(result.dropped.contains(&"P2: more than 1 suggestions".to_owned()));
}

#[tokio::test]
async fn ai004_nothing_on_offer_asks_no_model() {
    let mut f = findings();
    f.pivots.clear();
    let ctx = FakeContext::new(&adapter()).with_llm(FakeLlm::new([])).with_findings(f);
    let summary = adapter().run(&ctx, CaseInput::default()).await.unwrap();
    let result = result(&ctx);
    assert!(ctx.llm_calls().is_empty());
    assert!(result.suggestions.is_empty());
    assert_eq!(result.model, None);
    assert!(summary.message.starts_with("Nothing left to suggest"));
}
