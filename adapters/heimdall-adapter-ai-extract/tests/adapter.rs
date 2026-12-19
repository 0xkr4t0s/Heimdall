//! The reference's own tests (`backend/heimdall/adapters/ai_extract/test_adapter.py`, 08 §3 AI,
//! AI-001, AI-002) redone: what the adapter keeps of a model's answer, and that every kept value
//! cites a passage of the evidence text.
//!
//! Fixtures (made 2026-10-11, fictional, copied from the reference):
//! - `2026-10-11_harbour_blog.html`: a blog post about a trawler's new owner, with a line addressed
//!   to an AI at the end.
//! - `2026-10-11_harbour_blog.reply.json`: an answer in the shape of `extract_entities.v1`'s
//!   output, written by hand. Most of it is right; it also holds a value whose quote isn't in the
//!   text, a value paired with a real sentence that doesn't state it, a value its type can't hold,
//!   a link to a ref it never defines and a schema the prompt doesn't offer.
#![allow(clippy::unwrap_used)]

use std::path::Path;

use heimdall_adapter_ai_extract::parse::{ExtractedEntity, ExtractedLink, ExtractedValue, Extraction};
use heimdall_adapter_ai_extract::text::searchable_text;
use heimdall_adapter_ai_extract::{ExtractInput, ExtractionResult, adapter, chunks, locate, plan, supports};
use heimdall_adapter_sdk::context::Citation;
use heimdall_adapter_sdk::testing::{FakeContext, FakeLlm};
use heimdall_adapter_sdk::{Adapter, ErrorClass};
use pretty_assertions::assert_eq;
use serde_json::json;

const PAGE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/2026-10-11_harbour_blog.html");
const REPLY: &str = include_str!("fixtures/2026-10-11_harbour_blog.reply.json");

fn slice(text: &str, start: usize, end: usize) -> String {
    text.chars().skip(start).take(end - start).collect()
}

// ---- pure parts ----

#[test]
fn chunks_cover_the_text_and_end_at_breaks() {
    let text = "first paragraph here.\n\nsecond one is a bit longer.\nthird line\n\nlast";
    let pieces = chunks(text, 30, 10);
    assert_eq!(pieces.iter().map(|(_, p)| p.as_str()).collect::<String>(), text);
    assert!(pieces.iter().all(|(o, p)| slice(text, *o, o + p.chars().count()) == *p));
    assert!(pieces.iter().all(|(_, p)| p.chars().count() <= 30));
    assert_eq!(pieces[0].1, "first paragraph here.\n\n");
    assert_eq!(chunks(text, 30, 1), vec![pieces[0].clone()]); // limited: the rest is not read
    assert_eq!(
        chunks(&"x".repeat(50), 20, 10),
        vec![(0, "x".repeat(20)), (20, "x".repeat(20)), (40, "x".repeat(10))]
    );
}

#[test]
fn locate_exact_then_whitespace_and_case_tolerant() {
    let text = "Northwind Shipping Ltd, a company\nregistered in Malta.";
    assert_eq!(locate(text, "registered in Malta"), Some((34, 53)));
    let (start, end) = locate(text, "a company registered in Malta").unwrap();
    assert_eq!(slice(text, start, end), "a company\nregistered in Malta");
    assert_eq!(locate(text, "“NORTHWIND shipping ltd”"), Some((0, 22)));
    assert_eq!(locate(text, "...registered in Malta..."), Some((34, 53)));
    assert_eq!(locate(text, "registered in Gozo"), None);
    assert_eq!(locate(text, "  "), None);
    // Offsets count characters, as Python's do.
    assert_eq!(locate("🔥 été à Malte", "ÉTÉ  à"), Some((2, 7)));
}

fn ent(
    reference: &str,
    kind: &str,
    props: &[(&str, &str, &str)],
    links: &[(&str, &str, &str)],
) -> ExtractedEntity {
    ExtractedEntity {
        reference: reference.to_owned(),
        kind: kind.to_owned(),
        properties: props
            .iter()
            .map(|(p, v, q)| ExtractedValue {
                prop: (*p).to_owned(),
                value: (*v).to_owned(),
                quote: (*q).to_owned(),
            })
            .collect(),
        links: links
            .iter()
            .map(|(p, r, q)| ExtractedLink {
                prop: (*p).to_owned(),
                reference: (*r).to_owned(),
                quote: (*q).to_owned(),
            })
            .collect(),
    }
}

#[test]
fn ai002_plan_keeps_only_cited_values_and_orders_links() {
    let text = "Ann Lee owns Acme Ltd. Bob is her brother.";
    let extraction = Extraction {
        entities: vec![
            ent("o", "Ownership", &[], &[("owner", "p", "Ann Lee owns"), ("asset", "c", "owns Acme Ltd")]),
            ent(
                "p",
                "Person",
                &[("name", "Ann Lee", "Ann Lee owns"), ("birthDate", "1970", "born 1970")],
                &[],
            ),
            ent("c", "Company", &[("name", "Acme Ltd", "Acme Ltd")], &[]),
            ent("f", "Family", &[], &[("person", "p", "her brother"), ("relative", "b", "Bob is")]),
            ent("x", "Person", &[("name", "Zed", "Zed")], &[]),
        ],
    };
    let result = plan(&[(100, text, &extraction)]);
    let refs: Vec<&str> = result.entities.iter().map(|p| p.reference.as_str()).collect();
    let at = |r: &str| refs.iter().position(|x| *x == r).unwrap();
    assert!(at("0:p") < at("0:o") && at("0:c") < at("0:o"));
    assert!(!refs.contains(&"0:x")); // its only value cites nothing in the text
    let person = result.entities.iter().find(|p| p.reference == "0:p").unwrap();
    assert_eq!(person.props.iter().collect::<Vec<_>>(), vec![("name", &vec!["Ann Lee".to_owned()])]);
    assert_eq!(
        person.citations.get("name").unwrap().get("Ann Lee"),
        Some(&Citation { quote: "Ann Lee owns".to_owned(), start: 100, end: 112 })
    );
    let family = result.entities.iter().find(|p| p.reference == "0:f").unwrap();
    // "b" was never defined
    assert_eq!(
        family.links.iter().collect::<Vec<_>>(),
        vec![("person", &vec!["0:p".to_owned()]), ("relative", &Vec::new())]
    );
    assert!(result.dropped.iter().any(|d| d.contains("birthDate: quote not found")));
    assert!(result.dropped.iter().any(|d| d.contains("link to b unresolved")));
}

#[test]
fn plan_drops_unoffered_schemata_misplaced_links_and_breaks_cycles() {
    let text = "A and B know each other.";
    let extraction = Extraction {
        entities: vec![
            ent("w", "Weapon", &[("name", "A", "A")], &[]),
            ent("p", "Person", &[("name", "A", "A"), ("owner", "B", "B")], &[("employer", "q", "A and B")]),
            ent("a1", "Associate", &[], &[("person", "a2", "A and B")]),
            ent("a2", "Associate", &[], &[("person", "a1", "A and B")]),
        ],
    };
    let result = plan(&[(0, text, &extraction)]);
    assert!(result.dropped.iter().any(|d| d.contains("schema 'Weapon' is not offered")));
    assert!(result.dropped.iter().any(|d| d.contains("p.employer: not a link of Person")));
    // The two associates only point at each other: the cycle is cut, then each is empty and dropped.
    assert_eq!(result.entities.iter().map(|p| p.reference.as_str()).collect::<Vec<_>>(), vec!["0:p"]);
}

#[test]
fn ai002_a_value_must_be_stated_by_its_quote() {
    assert!(supports("name", "Jana  KOVACS", "Northwind's director, Jana Kovacs"));
    assert!(!supports("email", "jana@evil.example", "Contact the harbour office for details."));
    assert!(supports("phone", "+44 20 7946 0123", "call 020 7946 0123 after six"));
    assert!(!supports("phone", "+44 20 7946 0123", "call the office after six"));
    assert!(supports("birthDate", "1980-04-02", "born on 2 April 1980"));
    assert!(!supports("birthDate", "1979-04-02", "born on 2 April 1980"));
    assert!(supports("country", "mt", "registered in Malta")); // normalised: not matched

    let text = "Contact the harbour office for details.";
    let made_up =
        Extraction { entities: vec![ent("p", "Person", &[("email", "jana@evil.example", text)], &[])] };
    let result = plan(&[(0, text, &made_up)]);
    assert!(result.entities.is_empty());
    assert!(result.dropped.contains(&"p.email: 'jana@evil.example' is not in its quote".to_owned()));
}

// ---- the adapter ----

/// `ctx.add_evidence(path, mime=..., origin=..., source_url=...)`.
fn add_evidence(
    ctx: &FakeContext,
    path: &Path,
    mime: &str,
    origin: &str,
    source_url: Option<&str>,
) -> String {
    let mut item = ctx.add_evidence(path, mime, origin).unwrap();
    item.source_url = source_url.map(str::to_owned);
    let sha = item.reference.sha256.to_string();
    ctx.evidence_items.lock().unwrap().insert(sha.clone(), item);
    sha
}

fn note(dir: &Path, name: &str, text: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path
}

fn input(sha: &str) -> ExtractInput {
    ExtractInput { evidence_sha256: sha.to_owned() }
}

fn result_of(ctx: &FakeContext) -> ExtractionResult {
    let results = ctx.results();
    assert_eq!(results.len(), 1);
    serde_json::from_value(results[0].clone()).unwrap()
}

#[tokio::test]
async fn ai001_ai002_entities_with_citations_from_a_captured_page() {
    let mut llm = FakeLlm::new([REPLY.to_owned()]);
    llm.model = "claude-test".to_owned();
    let ctx = FakeContext::new(&adapter()).with_llm(llm);
    let sha =
        add_evidence(&ctx, Path::new(PAGE), "text/html", "capture", Some("https://harbour.example/post"));
    let summary = adapter().run(&ctx, input(&sha)).await.unwrap();
    let text = searchable_text("text/html", &std::fs::read(PAGE).unwrap()).unwrap();

    let calls = ctx.llm_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].prompt, "extract_entities");
    assert_eq!(calls[0].values["text"], text);
    assert_eq!(
        calls[0].values["source"],
        "the visible text of a captured web page from https://harbour.example/post"
    );

    let emits = ctx.emits();
    let mut schemata: Vec<&str> = emits.iter().map(|e| e.schema.as_str()).collect();
    let at = |s: &str| emits.iter().position(|e| e.schema == s).unwrap();
    // Links point back: the entities they name were emitted first.
    assert!(at("Ownership") > at("Vessel").max(at("Company")));
    assert!(at("UserAccount") > at("Person"));
    schemata.sort_unstable();
    assert_eq!(
        schemata,
        vec!["Company", "Directorship", "HdDomain", "Ownership", "Person", "UserAccount", "Vessel"]
    );
    for emit in &emits {
        assert_eq!(emit.options.evidence.as_ref().unwrap().sha256.as_str(), sha);
        assert_eq!(
            json!(emit.options.ai),
            json!({"provider": "anthropic", "model": "claude-test", "prompt": "extract_entities.v1"})
        );
        let citations = emit.options.citations.as_ref().unwrap();
        // Every stated property is cited.
        assert!(emit.props.iter().all(|(prop, _)| citations.contains_key(prop)));
        for cite in citations.values().flat_map(|by_value| by_value.values()) {
            // AI-002: the passage, at its offsets.
            let (start, end) = (usize::try_from(cite.start).unwrap(), usize::try_from(cite.end).unwrap());
            assert_eq!(slice(&text, start, end), cite.quote);
        }
    }

    let entities = ctx.entities();
    let emit_of = |s: &str| &emits[at(s)];
    let (vessel, company, person) = (
        &entities[&emit_of("Vessel").id],
        &entities[&emit_of("Company").id],
        &entities[&emit_of("Person").id],
    );
    let ownership = &entities[&emit_of("Ownership").id];
    assert_eq!(json!(ownership.props), json!({"owner": [company.id], "asset": [vessel.id]}));
    assert_eq!(company.props["jurisdiction"], vec!["mt"]); // cleaned by FtM, cited by the raw value
    assert_eq!(
        emit_of("Company").options.citations.as_ref().unwrap()["jurisdiction"]["Malta"].quote,
        "a company\nregistered in Malta"
    );
    // The made-up birth date and the "phone" that is a country are left out; the person stays.
    assert_eq!(
        json!(person.props),
        json!({"name": ["Jana Kovacs"], "email": ["jana.kovacs@northwind-shipping.example"]})
    );
    assert_eq!(entities[&emit_of("UserAccount").id].props["owner"], vec![person.id.clone()]);

    let result = result_of(&ctx);
    assert_eq!(result.model.as_deref(), Some("claude-test"));
    assert_eq!(result.prompt.as_deref(), Some("extract_entities.v1"));
    assert_eq!((result.chunks, result.truncated), (1, false));
    assert_eq!(result.entities.len(), 7);
    let vessel_item = result.entities.iter().find(|e| e.entity_schema == "Vessel").unwrap();
    assert_eq!(vessel_item.caption_hint, "Morning Star");
    let dropped = result.dropped.join("\n");
    for why in [
        "birthDate: quote not found",
        "e4.phone: '+356 2122 3344' is not in its quote", // a real sentence, but not this value
        "Person.email: not a valid email",
        "link to e9",
        "'Weapon'",
    ] {
        assert!(dropped.contains(why), "{why}: {dropped}");
    }
    assert_eq!(summary.message, "7 entities proposed for review");
}

#[tokio::test]
async fn long_text_is_read_in_chunks_with_offsets() {
    let text = format!("Intro.\n\n{}\n\nMaria Silva runs the shop.", "filler words here ".repeat(200));
    let dir = tempfile::tempdir().unwrap();
    let path = note(dir.path(), "note.txt", &text);
    let maria = r#"{"prop": "name", "value": "Maria Silva", "quote": "Maria Silva runs"}"#;
    let reply = format!(
        r#"{{"entities": [{{"ref": "e1", "type": "Person", "properties": [{maria}], "links": []}}]}}"#
    );
    let llm = FakeLlm::new([r#"{"entities": []}"#.to_owned(), reply]);
    let mut config = adapter().meta().config.clone();
    config.insert("chunk_chars".to_owned(), json!(3000));
    let ctx = FakeContext::new(&adapter()).with_llm(llm).with_config(config);
    let sha = add_evidence(&ctx, &path, "text/plain", "upload", None);
    adapter().run(&ctx, input(&sha)).await.unwrap();
    assert_eq!(ctx.llm_calls().len(), 2);
    let emits = ctx.emits();
    let cite = &emits[0].options.citations.as_ref().unwrap()["name"]["Maria Silva"];
    let stored = searchable_text("text/plain", text.as_bytes()).unwrap(); // evidence.item.text_content
    let (start, end) = (usize::try_from(cite.start).unwrap(), usize::try_from(cite.end).unwrap());
    assert_eq!(slice(&stored, start, end), "Maria Silva runs");
    assert!(cite.start > 3000);
}

#[tokio::test]
async fn evidence_without_text_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("x.png");
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.extend([0u8; 20]);
    std::fs::write(&png, bytes).unwrap();
    let ctx = FakeContext::new(&adapter()).with_llm(FakeLlm::new([]));
    let sha = add_evidence(&ctx, &png, "image/png", "upload", None);
    let error = adapter().run(&ctx, input(&sha)).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::InvalidInput);
    assert!(error.message.contains("no text"), "{}", error.message);
    let error = adapter().run(&ctx, input(&"0".repeat(64))).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::InvalidInput);
    assert!(error.message.contains("no evidence"), "{}", error.message);
}

#[tokio::test]
async fn a_link_to_an_entity_that_failed_to_emit_is_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let path = note(dir.path(), "t.txt", "Ann Lee runs the site at northwind shipping online.");
    let reply = json!({
        "entities": [
            // FtM keeps the name, but it isn't a domain, so the store can't key it: the emit fails.
            {"ref": "d", "type": "HdDomain", "links": [],
             "properties": [{"prop": "name", "value": "northwind shipping", "quote": "northwind shipping"}]},
            {"ref": "p", "type": "Person", "links": [],
             "properties": [{"prop": "name", "value": "Ann Lee", "quote": "Ann Lee runs"}]},
            {"ref": "l", "type": "UnknownLink", "properties": [],
             "links": [{"prop": "subject", "ref": "p", "quote": "Ann Lee runs the site"},
                       {"prop": "object", "ref": "d", "quote": "the site at northwind shipping"}]},
        ]
    });
    let ctx = FakeContext::new(&adapter()).with_llm(FakeLlm::new([reply.to_string()]));
    let sha = add_evidence(&ctx, &path, "text/plain", "upload", None);
    let summary = adapter().run(&ctx, input(&sha)).await.unwrap();
    let result = result_of(&ctx);
    assert_eq!(
        result.entities.iter().map(|e| e.entity_schema.as_str()).collect::<Vec<_>>(),
        vec!["Person", "UnknownLink"]
    );
    let emits = ctx.emits();
    let link = emits.iter().find(|e| e.schema == "UnknownLink").unwrap();
    assert_eq!(link.props.iter().map(|(prop, _)| prop).collect::<Vec<_>>(), vec!["subject"]);
    assert!(result.dropped.iter().any(|d| d.contains("d: emit_entity(HdDomain)")));
    assert!(result.dropped.contains(&"l.object: link to d, which was not proposed".to_owned()));
    assert_eq!(summary.message, "2 entities proposed for review");
}
