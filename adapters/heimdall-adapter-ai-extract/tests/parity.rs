//! Parity with the Python reference (08 §8 rule 2): fixtures written by
//! `scripts/rust_parity/ai_extract_fixtures.py`, which runs `ai_extract` on the Python test kit.
//! `AI_EXTRACT_PARITY_DIR` points the tests at a generated set (`--fuzz N --out DIR`).
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::PathBuf;

use heimdall_adapter_ai_extract::parse::{Extraction, Ordered, Plan};
use heimdall_adapter_ai_extract::text::searchable_text;
use heimdall_adapter_ai_extract::{
    ExtractInput, ExtractionResult, adapter, chunks, describe_source, locate, plan, supports,
};
use heimdall_adapter_sdk::context::{Citation, StructuredOutput, result_kind};
use heimdall_adapter_sdk::testing::{FakeContext, FakeLlm};
use heimdall_adapter_sdk::{Adapter, AdapterInput, ErrorClass};
use heimdall_core::evidence::{EvidenceFile, EvidenceRef};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn fixture(name: &str) -> Value {
    let dir = std::env::var("AI_EXTRACT_PARITY_DIR")
        .unwrap_or_else(|_| format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR")));
    serde_json::from_str(&std::fs::read_to_string(format!("{dir}/{name}")).unwrap()).unwrap()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

#[test]
fn ai001_the_schemas_are_pydantics() {
    let schema = fixture("schema.json");
    assert_eq!(ExtractInput::json_schema(), schema["input"]);
    assert_eq!(Extraction::json_schema(), schema["extraction"]);
    assert_eq!(Extraction::NAME, schema["extraction"]["title"]);
    assert_eq!(result_kind::<ExtractionResult>(), schema["result"]["title"]);
}

#[test]
fn inputs_are_judged_as_pydantic_judges_them() {
    for case in fixture("inputs.json").as_array().unwrap() {
        let raw = &case["raw"];
        match ExtractInput::validate(raw) {
            Ok(input) => assert_eq!(input.dump().unwrap(), case["ok"], "{raw}"),
            Err(errors) => {
                let got: Vec<Value> = errors
                    .iter()
                    .map(|e| json!({"loc": serde_json::to_value(&e.loc).unwrap(), "msg": e.msg}))
                    .collect();
                assert_eq!(Value::Array(got), case["errors"], "{raw}");
            }
        }
    }
}

#[test]
fn replies_are_read_as_pydantic_reads_them() {
    let cases = fixture("parse.json");
    for case in cases["replies"].as_array().unwrap() {
        let reply = text(&case["reply"]);
        let got = serde_json::from_str::<Extraction>(reply).ok().map(|e| serde_json::to_value(e).unwrap());
        assert_eq!(got.unwrap_or(Value::Null), case["data"], "{reply}");
    }
}

#[test]
fn chunks_equal_pythons() {
    let cases = fixture("parse.json");
    let cases = cases["chunks"].as_array().unwrap();
    assert!(cases.len() >= 70);
    for case in cases {
        let got =
            chunks(text(&case["text"]), case["size"].as_i64().unwrap(), case["limit"].as_i64().unwrap());
        assert_eq!(json!(got), case["pieces"], "{case}");
    }
}

#[test]
fn ai002_locate_equals_pythons() {
    let cases = fixture("parse.json");
    let cases = cases["locate"].as_array().unwrap();
    assert!(cases.len() >= 280);
    for case in cases {
        let got = locate(text(&case["text"]), text(&case["quote"]));
        assert_eq!(json!(got.map(|(a, b)| [a, b])), case["span"], "{case}");
    }
}

#[test]
fn ai002_supports_equals_pythons() {
    let cases = fixture("parse.json");
    let cases = cases["supports"].as_array().unwrap();
    assert!(cases.len() >= 260);
    for case in cases {
        let got = supports(text(&case["prop"]), text(&case["value"]), text(&case["passage"]));
        assert_eq!(json!(got), case["supports"], "{case}");
    }
}

#[test]
fn the_source_description_equals_pythons() {
    let cases = fixture("parse.json");
    for case in cases["describe_source"].as_array().unwrap() {
        let got = describe_source(
            text(&case["mime"]),
            text(&case["origin"]),
            case["source_url"].as_str(),
            case["original_name"].as_str(),
        );
        assert_eq!(got, text(&case["source"]), "{case}");
    }
}

fn pairs<V>(map: &Ordered<V>, value: impl Fn(&V) -> Value) -> Value {
    Value::Array(map.iter().map(|(k, v)| json!([k, value(v)])).collect())
}

fn cited(map: &Ordered<Ordered<Citation>>) -> Value {
    pairs(map, |by| pairs(by, |c| serde_json::to_value(c).unwrap()))
}

fn plan_json(plan: &Plan) -> Value {
    let entities: Vec<Value> = plan
        .entities
        .iter()
        .map(|p| {
            json!({
                "ref": p.reference,
                "schema": p.schema,
                "props": pairs(&p.props, |v| json!(v)),
                "citations": cited(&p.citations),
                "links": pairs(&p.links, |v| json!(v)),
                "link_citations": cited(&p.link_citations),
            })
        })
        .collect();
    json!({"entities": entities, "dropped": plan.dropped})
}

#[test]
fn ai002_plans_equal_pythons() {
    let cases = fixture("parse.json");
    let cases = cases["plan"].as_array().unwrap();
    assert!(cases.len() >= 120);
    for (i, case) in cases.iter().enumerate() {
        let chunks: Vec<(usize, &str, Extraction)> = case["chunks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                let extraction: Extraction = serde_json::from_value(c["extraction"].clone()).unwrap();
                (usize::try_from(c["offset"].as_u64().unwrap()).unwrap(), text(&c["text"]), extraction)
            })
            .collect();
        let borrowed: Vec<(usize, &str, &Extraction)> = chunks.iter().map(|(o, t, e)| (*o, *t, e)).collect();
        assert_eq!(plan_json(&plan(&borrowed)), case["plan"], "plan {i}");
    }
}

#[test]
fn core007_the_evidence_text_equals_pythons() {
    let cases = fixture("text.json");
    let cases = cases.as_array().unwrap();
    assert!(cases.len() >= 60);
    for case in cases {
        let data = hex::decode(text(&case["hex"])).unwrap();
        let got = searchable_text(text(&case["mime"]), &data);
        assert_eq!(json!(got), case["text"], "{} {:?}", case["mime"], String::from_utf8_lossy(&data));
    }
}

/// Entities without a strong key get a random id (`hd-u-<ulid>`), and so does anything whose id is
/// derived from one (a link to such an entity). Those ids become `random#<n>` in the order they are
/// emitted, wherever they appear. The generator masks Python's the same way.
fn mask_ids(part: &Value) -> Value {
    let mut names: Vec<(String, String)> = Vec::new();
    for emit in part["emits"].as_array().unwrap() {
        let derived = emit["props"].as_array().unwrap().iter().any(|pair| {
            pair[1].as_array().unwrap().iter().any(|v| names.iter().any(|(real, _)| real == text(v)))
        });
        let id = text(&emit["id"]);
        if (derived || id.starts_with("hd-u-")) && !names.iter().any(|(real, _)| real == id) {
            names.push((id.to_owned(), format!("random#{}", names.len())));
        }
    }
    let mut out = serde_json::to_string(part).unwrap();
    for (real, name) in &names {
        out = out.replace(real, name);
    }
    serde_json::from_str(&out).unwrap()
}

fn fake_llm(case: &Value) -> FakeLlm {
    let replies: Vec<String> =
        case["replies"].as_array().unwrap().iter().map(|r| text(r).to_owned()).collect();
    let mut llm = FakeLlm::new(replies);
    let options = &case["llm"];
    llm.model = text(&options["model"]).to_owned();
    llm.provider = text(&options["provider"]).to_owned();
    llm.is_hosted = options["is_hosted"].as_bool().unwrap();
    llm
}

/// The run of one case, on its own task so that an uncaught exception of the reference (a panic
/// here) is read as its text.
async fn run(case: Value, scratch: PathBuf) -> (Value, FakeContext) {
    let mut ctx = FakeContext::new(&adapter()).with_llm(fake_llm(&case));
    if let Value::Object(config) = &case["config"] {
        ctx = ctx.with_config(config.clone());
    }
    if let Value::Object(ev) = &case["evidence"] {
        let data = hex::decode(text(&ev["hex"])).unwrap();
        let path = scratch.join(text(&case["sha"]));
        std::fs::write(&path, &data).unwrap();
        // `add_evidence` with `source_url` and `original_name`, which the Rust kit's doesn't take.
        let added = ctx.add_evidence(&path, text(&ev["mime"]), text(&ev["origin"])).unwrap();
        let item = EvidenceFile {
            reference: EvidenceRef { ..added.reference },
            source_url: ev["source_url"].as_str().map(str::to_owned),
            original_name: ev["original_name"].as_str().map(str::to_owned),
            ..added
        };
        ctx.evidence_items.lock().unwrap().insert(item.reference.sha256.to_string(), item);
    }
    if case["cancelled"] == json!(true) {
        ctx.cancelled.set();
    }
    let input = ExtractInput::validate(&json!({"evidence_sha256": case["sha"]})).unwrap();
    let task = tokio::spawn(async move {
        let outcome = adapter().run(&ctx, input).await;
        (outcome, ctx)
    });
    match task.await {
        Ok((Ok(summary), ctx)) => (json!({"summary": serde_json::to_value(&summary).unwrap()}), ctx),
        Ok((Err(e), ctx)) => {
            let invalid = e.class == ErrorClass::ParseError
                && e.message.starts_with("extract_entities.v")
                && e.message.contains(": output does not match ");
            let outcome = if invalid {
                json!({"invalid_reply": true})
            } else {
                json!({"error": {"class": e.class.as_str(), "message": e.message}})
            };
            (outcome, ctx)
        }
        Err(join) => {
            let panic = join.into_panic();
            let message = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                .unwrap();
            (json!({"exception": message}), FakeContext::new(&adapter()))
        }
    }
}

#[tokio::test]
async fn ai001_ai002_runs_equal_pythons() {
    let runs = fixture("runs.json");
    let runs = runs.as_array().unwrap();
    assert!(runs.len() > 150);
    let scratch = tempfile::tempdir().unwrap();
    for (i, case) in runs.iter().enumerate() {
        let label = format!("run {i}");
        let (outcome, ctx) = run(case.clone(), scratch.path().to_path_buf()).await;
        let mut want = json!({});
        for key in ["summary", "error", "exception"] {
            if !case[key].is_null() {
                want[key] = case[key].clone();
            }
        }
        if case["invalid_reply"] == json!(true) {
            want["invalid_reply"] = json!(true);
        }
        assert_eq!(outcome, want, "{label}");
        if !case["exception"].is_null() {
            // The reference fails on its config before it does anything.
            assert_eq!(case["calls"], json!([]), "{label}");
            assert_eq!(case["progress"], json!([]), "{label}");
            continue;
        }
        let calls: Vec<Value> = ctx
            .llm_calls()
            .into_iter()
            .map(|c| {
                json!({
                    "prompt": c.prompt,
                    "version": c.version,
                    "schema": c.schema_name,
                    "source": c.values["source"],
                    "text": c.values["text"],
                })
            })
            .collect();
        assert_eq!(Value::Array(calls), case["calls"], "{label}");
        let progress: Vec<Value> =
            ctx.progress_calls.lock().unwrap().iter().map(|(pct, msg)| json!([pct, msg])).collect();
        assert_eq!(Value::Array(progress), case["progress"], "{label}");
        let logs: Vec<Value> = ctx
            .log_lines()
            .into_iter()
            .map(|(level, event, fields)| {
                json!([level.as_str(), event, Value::Object(fields.into_iter().collect())])
            })
            .collect();
        let emits: Vec<Value> = ctx
            .emits()
            .into_iter()
            .map(|e| {
                let props: Vec<Value> = e.props.iter().map(|(k, v)| json!([k, v])).collect();
                let citations: Option<BTreeMap<String, BTreeMap<String, Value>>> =
                    e.options.citations.map(|c| {
                        c.into_iter()
                            .map(|(p, by)| {
                                (
                                    p,
                                    by.into_iter()
                                        .map(|(v, c)| (v, serde_json::to_value(c).unwrap()))
                                        .collect(),
                                )
                            })
                            .collect()
                    });
                assert!(e.options.skip_invalid, "{label}");
                assert_eq!(e.options.confidence, None, "{label}");
                json!({
                    "id": e.id,
                    "schema": e.schema,
                    "props": props,
                    "evidence": e.options.evidence.map(|r| r.sha256.to_string()),
                    "ai": e.options.ai,
                    "citations": citations,
                })
            })
            .collect();
        let got = mask_ids(&json!({"emits": emits, "results": ctx.results(), "logs": logs}));
        for key in ["emits", "results", "logs"] {
            assert_eq!(got[key], case[key], "{label} {key}");
        }
        assert_eq!(ctx.results().len(), case["result_kinds"].as_array().unwrap().len(), "{label}");
        assert_eq!(json!(ctx.tokens()), case["tokens"], "{label}");
    }
}
