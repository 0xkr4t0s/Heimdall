//! The AI eval (08 §6, AI-007), ported from `backend/tests/ai_eval/test_eval.py`: the corpus is
//! consistent, scoring counts what it should, the gate blocks what it should, and baselines round
//! trip. No model is called: answers come from the scripted provider, built from the corpus's own
//! expectations or written by hand. (The command's baseline handling is checked against the Python
//! command in `heimdall-cli`'s `tests/ai_eval.rs`.)
#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::sync::LazyLock;

use heimdall_adapters::ai_extract::parse::{
    ExtractedEntity, ExtractedLink, ExtractedValue, Extraction, locate,
};
use heimdall_ai::prompts::Prompts;
use heimdall_ai_eval::corpus::{self, Document, ExpectedDoc, relation_ends, validate_line};
use heimdall_ai_eval::run::{self, Report, RunConfig, evaluate};
use heimdall_ai_eval::score::{MAX_DROP, Totals, counts, gate, score_doc, totals};
use heimdall_ai_eval::testing::{ScriptedProvider, Step};
use pretty_assertions::assert_eq;
use serde_json::json;

static DOCS: LazyLock<Vec<Document>> = LazyLock::new(|| corpus::load(&corpus::corpus_dir()).unwrap());

fn no_wait() -> RunConfig {
    RunConfig { interval_s: 0.0, ..RunConfig::default() }
}

fn chars(text: &str, (a, b): (usize, usize)) -> String {
    text.chars().skip(a).take(b - a).collect()
}

/// A perfect answer: every required entity under its first name, quoting it, and every required
/// relation.
fn oracle(doc: &Document) -> Extraction {
    let quote = |name: &str| chars(&doc.text, locate(&doc.text, name).unwrap());
    let ident = |schema: &str| match schema {
        "UserAccount" => "username",
        "HdIpAddress" => "ipAddress",
        "Address" => "full",
        _ => "name",
    };
    let mut ents: Vec<ExtractedEntity> = Vec::new();
    for e in doc.expected.entities.iter().filter(|e| !e.optional) {
        ents.push(ExtractedEntity {
            reference: e.id.clone(),
            kind: e.schemata[0].clone(),
            properties: vec![ExtractedValue {
                prop: ident(&e.schemata[0]).to_owned(),
                value: e.names[0].clone(),
                quote: quote(&e.names[0]),
            }],
            links: Vec::new(),
        });
    }
    let mut out = Vec::new();
    for (i, r) in doc.expected.relations.iter().enumerate().filter(|(_, r)| !r.optional) {
        let from = doc.expected.entities.iter().find(|e| e.id == r.from).unwrap();
        let q = quote(&from.names[0]);
        match &r.prop {
            Some(prop) => {
                let ent = ents.iter_mut().find(|e| e.reference == r.from).unwrap();
                ent.links.push(ExtractedLink { prop: prop.clone(), reference: r.to.clone(), quote: q });
            }
            None => {
                let (a, b) = relation_ends(&r.schemata[0]).unwrap();
                out.push(ExtractedEntity {
                    reference: format!("r{i}"),
                    kind: r.schemata[0].clone(),
                    properties: Vec::new(),
                    links: vec![
                        ExtractedLink { prop: a.to_owned(), reference: r.from.clone(), quote: q.clone() },
                        ExtractedLink { prop: b.to_owned(), reference: r.to.clone(), quote: q },
                    ],
                });
            }
        }
    }
    ents.extend(out);
    Extraction { entities: ents }
}

// ---- the corpus ----

#[test]
fn ai007_corpus_covers_the_kinds_of_text_08_names() {
    let names: Vec<&str> = DOCS.iter().map(Document::name).collect();
    assert!(DOCS.len() >= 30);
    for kind in ["news", "profile", "registry", "transcript", "ocr", "generic"] {
        assert!(names.iter().any(|n| n.contains(&format!("_{kind}_"))), "{kind}");
    }
    let suffixes: BTreeSet<&str> = names.iter().map(|n| &n[n.rfind('.').unwrap()..]).collect();
    assert_eq!(suffixes, BTreeSet::from([".html", ".txt", ".vtt"]));
    let schemata: BTreeSet<&str> = DOCS
        .iter()
        .flat_map(|d| d.expected.entities.iter().filter(|e| !e.optional).map(|e| e.schemata[0].as_str()))
        .collect();
    for s in [
        "Person",
        "Company",
        "Organization",
        "PublicBody",
        "UserAccount",
        "HdDomain",
        "HdIpAddress",
        "Vessel",
    ] {
        assert!(schemata.contains(s), "{s}");
    }
    let relations: BTreeSet<&str> = DOCS
        .iter()
        .flat_map(|d| d.expected.relations.iter().filter(|r| !r.optional).map(|r| r.schemata[0].as_str()))
        .collect();
    for s in ["Employment", "Ownership", "Directorship", "Membership", "Family", "UserAccount", "Vessel"] {
        assert!(relations.contains(s), "{s}");
    }
}

#[test]
fn ai007_corpus_check_rejects_bad_expectations() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "Jane Roe works at Acme Widgets.").unwrap();
    let rejects = |line: serde_json::Value, why: &str| {
        std::fs::write(dir.path().join("expected.jsonl"), format!("{line}\n")).unwrap();
        let err = corpus::load(dir.path()).unwrap_err().to_string();
        assert!(err.contains(why), "{err}");
    };
    let jane = json!({"id": "p1", "schema": "Person", "names": ["Jane Roe"]});
    rejects(
        json!({"doc": "a.txt", "entities": [{"id": "p1", "schema": "Person", "names": ["John Doe"]}]}),
        "not in the text",
    );
    rejects(
        json!({"doc": "a.txt", "entities": [{"id": "p1", "schema": "Employment", "names": ["Jane Roe"]}]}),
        "isn't an entity type",
    );
    rejects(
        json!({"doc": "a.txt", "entities": [jane], "relations": [{"schema": "Employment", "from": "p1", "to": "c9"}]}),
        "undefined id c9",
    );
    rejects(
        json!({"doc": "a.txt", "entities": [jane, {"id": "c1", "schema": "Company", "names": ["Acme Widgets"], "optional": true}],
               "relations": [{"schema": "Employment", "from": "p1", "to": "c1"}]}),
        "optional c1",
    );
    rejects(
        json!({"doc": "a.txt", "entities": [jane, {"id": "c1", "schema": "Company", "names": ["Acme Widgets"]}],
               "relations": [{"schema": "Person", "prop": "owner", "from": "p1", "to": "c1"}]}),
        "no link 'owner'",
    );
}

#[tokio::test]
async fn ai007_a_perfect_answer_scores_one_everywhere() {
    let provider =
        ScriptedProvider::new(DOCS.iter().map(|d| Step::Reply(serde_json::to_string(&oracle(d)).unwrap())));
    let report = evaluate(&provider, &DOCS, &no_wait(), None).await.unwrap();
    let bad: Vec<_> = report.docs.iter().filter(|d| !d.missed.is_empty() || !d.spurious.is_empty()).collect();
    assert!(bad.is_empty(), "{bad:?}");
    assert_eq!(report.errors(), 0);
    for name in
        ["entity.precision", "entity.recall", "relation.precision", "relation.recall", "citation.validity"]
    {
        assert_eq!(heimdall_ai_eval::score::get(&report.metrics, name), Some(&1.0), "{name}");
    }
    assert_eq!(report.prompt, "extract_entities.v1");
    assert_eq!(
        (report.provider.as_deref(), report.model.as_deref()),
        (Some("anthropic"), Some("fake-model"))
    );
    assert!(gate(&report.totals(), None, 0).is_empty());
    // The prompt went out as ai_extract sends it: production's source description and the text.
    let prompts = provider.prompts();
    assert_eq!(prompts.len(), DOCS.len());
    assert!(prompts[0].user.contains(&DOCS[0].source()));
    assert!(prompts[0].user.contains(&DOCS[0].text));
}

// ---- scoring ----

const TEXT: &str = "Jane Roe is the director of Acme Widgets Ltd. Her brother, John Roe, owns Acme Widgets Ltd. \
                    She posts on Mastodon as @janeroe. The company sits in Leeds.";

fn the_doc() -> Document {
    let line = json!({
        "doc": "t.txt",
        "entities": [
            {"id": "p1", "schema": "Person", "names": ["Jane Roe"]},
            {"id": "p2", "schema": "Person", "names": ["John Roe"]},
            {"id": "c1", "schema": ["Company", "Organization"], "names": ["Acme Widgets Ltd"]},
            {"id": "a1", "schema": "UserAccount", "names": ["janeroe"]},
            {"id": "ad1", "schema": "Address", "names": ["Leeds"], "optional": true},
        ],
        "relations": [
            {"schema": "Directorship", "from": "p1", "to": "c1"},
            {"schema": "Family", "from": "p1", "to": "p2"},
            {"schema": "Ownership", "from": "p2", "to": "c1"},
            {"schema": "UserAccount", "prop": "owner", "from": "a1", "to": "p1"},
        ],
    });
    let expected: ExpectedDoc = validate_line(&line.to_string()).unwrap();
    Document { expected, text: TEXT.to_owned() }
}

fn ent(
    reference: &str,
    schema: &str,
    props: &[(&str, &str, &str)],
    links: &[(&str, &str)],
) -> ExtractedEntity {
    ExtractedEntity {
        reference: reference.to_owned(),
        kind: schema.to_owned(),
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
            .map(|(p, r)| ExtractedLink {
                prop: (*p).to_owned(),
                reference: (*r).to_owned(),
                quote: "Jane Roe".to_owned(),
            })
            .collect(),
    }
}

fn one(answer: Vec<ExtractedEntity>) -> Vec<(usize, String, Extraction)> {
    vec![(0, TEXT.to_owned(), Extraction { entities: answer })]
}

fn c(table: &heimdall_ai_eval::score::Table, schema: &str) -> (i64, i64, i64) {
    let c = counts(table, schema).copied().unwrap_or_default();
    (c.tp, c.fp, c.fn_)
}

#[test]
fn ai007_scoring_counts_hits_misses_duplicates_and_bad_quotes() {
    let answer = vec![
        ent("e1", "Person", &[("name", "Jane Roe", "Jane Roe is the director")], &[]),
        // Organization is acceptable for c1; "Ltd." with a dot still matches.
        ent("e2", "Organization", &[("name", "Acme Widgets Ltd.", "Acme Widgets Ltd.")], &[]),
        // A second entity for Jane: a false positive.
        ent("e3", "Person", &[("name", "jane roe", "Jane Roe")], &[]),
        // Not in the text: the adapter drops it, and the citation is invalid.
        ent("e4", "Person", &[("name", "Mary Major", "Mary Major is a director")], &[]),
        // Optional: neither a hit nor a false positive.
        ent("e5", "Address", &[("city", "Leeds", "sits in Leeds")], &[]),
        // The account, with the @ the expected username doesn't have.
        ent(
            "e6",
            "UserAccount",
            &[("username", "@janeroe", "as @janeroe"), ("service", "Mastodon", "on Mastodon")],
            &[("owner", "e1")],
        ),
        // The value is not in its (real) quote: invalid, and dropped.
        ent("e7", "Person", &[("name", "John Roe", "Jane Roe is the director")], &[]),
        // Family the other way round still matches; Directorship backwards does not.
        ent("r1", "Family", &[], &[("person", "e3"), ("relative", "e1")]),
        ent("r2", "Directorship", &[], &[("director", "e2"), ("organization", "e1")]),
    ];
    let s = score_doc(&the_doc(), &one(answer));
    assert_eq!(c(&s.entities, "Person"), (1, 1, 1));
    assert_eq!(c(&s.entities, "Organization").0, 1);
    assert_eq!(c(&s.entities, "Organization").1, 0);
    assert!(counts(&s.entities, "Address").is_none());
    assert_eq!(c(&s.entities, "UserAccount"), (1, 0, 0));
    assert!(s.spurious.iter().any(|x| x.contains("second entity for 'Jane Roe'")));
    assert!(s.missed.contains(&"Person 'John Roe'".to_owned()));
    assert_eq!((s.citations_valid, s.citations_total), (11, 13));
    assert_eq!(c(&s.relations, "UserAccount").0, 1);
    assert_eq!(c(&s.relations, "Directorship"), (0, 1, 1));
    assert_eq!(c(&s.relations, "Family"), (0, 1, 1));
    assert_eq!(c(&s.relations, "Ownership").2, 1);
}

#[test]
fn ai007_undirected_relations_match_either_way_round() {
    let answer = vec![
        ent("e1", "Person", &[("name", "Jane Roe", "Jane Roe")], &[]),
        ent("e2", "Person", &[("name", "John Roe", "John Roe")], &[]),
        ent("r1", "Family", &[], &[("person", "e2"), ("relative", "e1")]),
        ent("r2", "Family", &[], &[("person", "e1"), ("relative", "e2")]),
    ];
    let s = score_doc(&the_doc(), &one(answer));
    assert_eq!(c(&s.relations, "Family"), (1, 0, 0));
}

#[test]
fn ai007_recall_is_counted_under_the_expected_schema() {
    let answer = vec![ent("e1", "Organization", &[("name", "Acme Widgets Ltd", "Acme Widgets Ltd")], &[])];
    let t = totals(&[score_doc(&the_doc(), &one(answer))]);
    let get = |k: &str| heimdall_ai_eval::score::get(&t.metrics, k).copied();
    assert_eq!(get("entity.Organization.precision"), Some(1.0));
    assert_eq!(get("entity.Company.recall"), Some(1.0));
    assert_eq!(get("entity.Organization.recall"), None);
    assert_eq!(get("entity.Company.precision"), None);
}

#[test]
fn ai007_sources_are_what_ai_extract_sends() {
    let source = |name: &str| DOCS.iter().find(|d| d.name() == name).unwrap().source();
    assert_eq!(source("01_news_port_contract.txt"), "a text document");
    assert_eq!(source("18_ocr_business_card.txt"), "text read from an image (OCR)");
    assert_eq!(source("16_transcript_podcast.vtt"), "a transcript of speech in a video or audio file");
    assert_eq!(
        source("12_page_company_about.html"),
        "the visible text of a captured web page from https://harrowgate-precision.example/about"
    );
}

#[test]
fn ai007_a_stored_baseline_is_for_the_latest_prompt() {
    let path = corpus::corpus_dir().parent().unwrap().join("baseline.json");
    let Some((_, about)) = run::read_baseline(&path).unwrap() else {
        return; // no baseline stored yet
    };
    let latest = Prompts::shipped().load("extract_entities", None).unwrap().id();
    assert_eq!(about["prompt"].as_ref().and_then(|p| p.as_str()), Some(latest.as_str()));
    let fingerprint = corpus::fingerprint(&corpus::corpus_dir()).unwrap();
    assert_eq!(about["corpus"].as_ref().and_then(|p| p.as_str()), Some(fingerprint.as_str()));
}

#[test]
fn ai007_totals_leave_out_what_nothing_was_measured_on() {
    let s = score_doc(&the_doc(), &one(Vec::new()));
    let t = totals(&[s]);
    let get = |k: &str| heimdall_ai_eval::score::get(&t.metrics, k).copied();
    assert_eq!(get("entity.recall"), Some(0.0));
    assert_eq!(get("entity.precision"), None);
    assert_eq!(get("citation.validity"), None);
    assert_eq!(heimdall_ai_eval::score::get(&t.support, "entity.recall"), Some(&4));
}

// ---- the gate ----

fn some_totals(metrics: &[(&str, f64)]) -> Totals {
    Totals {
        metrics: metrics.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect(),
        support: metrics.iter().map(|(k, _)| ((*k).to_owned(), 50)).collect(),
    }
}

#[test]
fn ai007_gate_thresholds() {
    let ok = [("entity.precision", 0.9), ("citation.validity", 0.97)];
    assert!(gate(&some_totals(&ok), None, 0).is_empty());
    assert_eq!(
        gate(&some_totals(&[("entity.precision", 0.84), ("citation.validity", 0.97)]), None, 0),
        ["entity.precision 0.840 is below 0.85"]
    );
    assert_eq!(
        gate(&some_totals(&[("entity.precision", 0.9), ("citation.validity", 0.9)]), None, 0),
        ["citation.validity 0.900 is below 0.95"]
    );
    assert_eq!(gate(&some_totals(&ok), None, 2), ["2 document(s) could not be scored"]);
    assert_eq!(
        gate(&some_totals(&[("citation.validity", 0.99)]), None, 0),
        ["entity.precision: nothing to measure"]
    );
}

#[test]
fn ai007_gate_blocks_a_drop_against_the_baseline() {
    let base =
        some_totals(&[("entity.precision", 0.95), ("entity.recall", 0.80), ("citation.validity", 0.99)]);
    let same = some_totals(&[
        ("entity.precision", 0.95),
        ("entity.recall", 0.80 - MAX_DROP),
        ("citation.validity", 0.99),
    ]);
    assert!(gate(&same, Some(&base), 0).is_empty());
    let worse =
        some_totals(&[("entity.precision", 0.95), ("entity.recall", 0.70), ("citation.validity", 0.99)]);
    assert_eq!(
        gate(&worse, Some(&base), 0),
        ["entity.recall dropped 0.100 from the baseline (0.800 -> 0.700)"]
    );
    let gone = some_totals(&[("entity.precision", 0.95), ("citation.validity", 0.99)]);
    assert_eq!(gate(&gone, Some(&base), 0), ["entity.recall: in the baseline (0.800) but not measured now"]);
}

#[test]
fn ai007_gate_ignores_per_schema_drops_with_little_behind_them() {
    let with = |value: f64, n: i64| {
        let mut t = some_totals(&[("entity.precision", 0.9), ("citation.validity", 0.97)]);
        t.metrics.push(("entity.Vessel.recall".to_owned(), value));
        t.support.push(("entity.Vessel.recall".to_owned(), n));
        t
    };
    assert!(gate(&with(0.5, 2), Some(&with(1.0, 2)), 0).is_empty());
    assert_eq!(
        gate(&with(0.5, 10), Some(&with(1.0, 10)), 0),
        ["entity.Vessel.recall dropped 0.500 from the baseline (1.000 -> 0.500)"]
    );
}

// ---- running ----

#[tokio::test(start_paused = true)]
async fn ai007_a_failed_document_counts_as_missed_and_fails_the_gate() {
    let two = &DOCS[..2];
    // The first call is rate limited and retried; the second document's answer is not valid output,
    // which isn't retried.
    let provider = ScriptedProvider::new([
        Step::Error("RateLimited".into(), "slow down".into()),
        Step::Reply(serde_json::to_string(&oracle(&two[0])).unwrap()),
        Step::Error("ParseError".into(), "no structured output".into()),
    ]);
    let report = evaluate(&provider, two, &no_wait(), None).await.unwrap();
    assert_eq!(report.errors(), 1);
    assert_eq!(report.docs[0].error, None);
    assert!(report.docs[0].missed.is_empty());
    assert_eq!(report.docs[1].error.as_deref(), Some("ParseError: no structured output"));
    assert!(!report.docs[1].missed.is_empty());
    assert!(heimdall_ai_eval::score::get(&report.metrics, "entity.recall").unwrap() < &1.0);
    assert!(
        gate(&report.totals(), None, report.errors())
            .contains(&"1 document(s) could not be scored".to_owned())
    );
}

#[test]
fn ai007_baseline_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let r = Report {
        prompt: "extract_entities.v1".into(),
        provider: Some("anthropic".into()),
        model: Some("m".into()),
        ran_at: "2026-10-12T00:00:00+00:00".into(),
        documents: 1,
        metrics: vec![("entity.precision".into(), 0.9)],
        support: vec![("entity.precision".into(), 10)],
        corpus: None,
        docs: Vec::new(),
    };
    let path = dir.path().join("b.json");
    run::write_baseline(&r, &path).unwrap();
    let written: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(written.get("docs").is_none());
    let (stored, _) = run::read_baseline(&path).unwrap().unwrap();
    assert_eq!(stored, r.totals());
    assert!(run::read_baseline(&dir.path().join("none.json")).unwrap().is_none());
}
